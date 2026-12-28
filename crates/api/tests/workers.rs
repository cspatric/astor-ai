//! Several processes on one database, and what happens when some of them die.

mod support;

use serde_json::{Value, json};
use support::{Setup, TestApp, eventually, model::Reply, of_kind, problem, status};

async fn without_worker() -> TestApp {
    TestApp::with(Setup { worker: false, ..Setup::default() }).await
}

#[tokio::test]
async fn messages_wait_for_somebody_to_answer_them() {
    let app = without_worker().await;
    assert_eq!(app.get("/v1/status").await["worker"], false);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "anybody there?").await;
    assert_eq!(app.get(&chat).await["last_status"], "queued");

    let _worker = app.start_worker().await;
    assert_eq!(app.get("/v1/status").await["worker"], true);
    assert_eq!(status(&app.follow(&run, 0).rest().await), "completed");
}

#[tokio::test]
async fn stopping_a_message_that_nobody_took_ends_it_right_there() {
    let app = without_worker().await;
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "never mind").await;
    app.send("POST", &format!("/v1/runs/{run}/cancel"), Value::Null).await;
    assert_eq!(status(&app.follow(&run, 0).rest().await), "cancelled");

    let _worker = app.start_worker().await;
    assert_eq!(status(&app.exchange(&chat, "this one counts").await), "completed");
    assert_eq!(app.model.turns().len(), 1);
}

#[tokio::test]
async fn an_answer_survives_the_death_of_its_worker() {
    let app = without_worker().await;
    let first = app.start_worker().await;
    let write = Reply::call("write_file", &[("path", "info.md"), ("content", "flower")]);
    app.model.will_reply([write, Reply::text(&"half an answer ".repeat(100)).slow()]);
    let chat = app.conversation("auto").await;
    let run = app.say(&chat, "replace it").await;
    let mut events = app.follow(&run, 0);
    events.until("tool_result").await;
    events.until("content_block_delta").await;
    first.kill();

    app.model.will_reply([Reply::text("The whole answer.")]);
    let _second = app.start_worker().await;
    let events = events.rest().await;
    assert_eq!(status(&events), "completed", "the page never had to connect again");
    assert!(of_kind(&events, "tool_result").is_empty(), "what was done is not done again");
    let turns = app.model.turns();
    assert_eq!((turns.len(), &turns[1]), (3, &turns[2]));
    let saved = app.get(&chat).await;
    let messages = saved["messages"].as_array().unwrap();
    assert_eq!((messages.len(), &messages[3]["content"][0]["text"]), (4, &json!("The whole answer.")));
}

#[tokio::test]
async fn a_command_is_never_run_twice() {
    let app = without_worker().await;
    let first = app.start_worker().await;
    app.model.will_reply([Reply::call("run_command", &[("command", "echo once | tee -a log.txt; sleep 30")])]);
    let chat = app.conversation("auto").await;
    let run = app.say(&chat, "run it").await;
    let mut events = app.follow(&run, 0);
    events.until("tool_output").await;
    first.kill();

    app.model.will_reply([Reply::text("I will look at the log.")]);
    let _second = app.start_worker().await;
    assert_eq!(status(&events.rest().await), "completed");
    assert_eq!(app.file("log.txt"), "once\n");
    assert!(app.model.turns()[1].contains("so it may have been done, in whole or in part"));
}

#[tokio::test]
async fn a_permission_given_while_nobody_works_still_counts() {
    let app = without_worker().await;
    let first = app.start_worker().await;
    app.model.will_reply([Reply::call("write_file", &[("path", "info.md"), ("content", "flower")])]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "replace it").await;
    let mut events = app.follow(&run, 0);
    let (_, answer) = app.asked(&run, &mut events).await;
    first.kill();
    assert_eq!(app.send("POST", &answer, json!({ "decision": "allow" })).await.0, 204);
    assert!(app.file("info.md").contains("old content"));

    let _second = app.start_worker().await;
    assert_eq!(status(&events.rest().await), "completed");
    assert_eq!(app.file("info.md"), "flower\n");
}

#[tokio::test]
async fn a_worker_told_to_stop_says_what_it_leaves_unfinished() {
    let app = without_worker().await;
    let first = app.start_worker().await;
    app.model.will_reply([Reply::text(&"half an answer ".repeat(200)).slow()]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "talk a lot").await;
    let mut events = app.follow(&run, 0);
    events.until("content_block_delta").await;
    first.stop().await;
    assert_eq!(status(&events.rest().await), "interrupted");
    let saved = app.get(&chat).await;
    assert!(saved["messages"][1]["content"][0]["text"].as_str().unwrap().starts_with("half"));
    assert_eq!(saved["last_status"], "interrupted");

    let _second = app.start_worker().await;
    assert_eq!(status(&app.exchange(&chat, "go on").await), "completed");
}

#[tokio::test]
async fn a_worker_told_to_stop_hands_its_work_over() {
    let app = without_worker().await;
    let first = app.start_worker().await;
    let write = Reply::call("write_file", &[("path", "info.md"), ("content", "flower")]);
    app.model.will_reply([write.and(&Reply::call("delete_file", &[("path", "info.md")]))]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "replace it, and then delete it").await;
    let mut events = app.follow(&run, 0);
    let (_, answer) = app.asked(&run, &mut events).await;
    assert_eq!(app.send("POST", &answer, json!({ "decision": "allow" })).await.0, 204);
    let (_, answer) = app.asked(&run, &mut events).await;

    let second = app.start_worker().await;
    first.stop().await;
    app.model.will_reply([Reply::text(&"half an answer ".repeat(200)).slow()]);
    assert_eq!(app.send("POST", &answer, json!({ "decision": "allow" })).await.0, 204);
    events.until("content_block_delta").await;
    assert!(!app.path("info.md").exists());

    app.model.will_reply([Reply::text("The whole answer.")]);
    let _third = app.start_worker().await;
    second.stop().await;
    assert_eq!(status(&events.rest().await), "completed", "nobody noticed");
    let messages = app.get(&chat).await["messages"].take();
    let messages = messages.as_array().unwrap();
    assert_eq!(messages.len(), 4, "neither half an answer nor half of the results were kept");
    assert_eq!(messages[2]["content"].as_array().unwrap().len(), 2);
    assert_eq!(messages[3]["content"][0]["text"], "The whole answer.");
}

#[tokio::test]
async fn a_stop_asked_while_nobody_works_is_respected() {
    let app = without_worker().await;
    let first = app.start_worker().await;
    app.model.will_reply([Reply::call("write_file", &[("path", "info.md"), ("content", "flower")])]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "replace it").await;
    let mut events = app.follow(&run, 0);
    let (_, answer) = app.asked(&run, &mut events).await;
    first.kill();
    assert_eq!(app.send("POST", &answer, json!({ "decision": "allow" })).await.0, 204);
    assert_eq!(app.send("POST", &format!("/v1/runs/{run}/cancel"), Value::Null).await.0, 202);

    let _second = app.start_worker().await;
    assert_eq!(status(&events.rest().await), "cancelled");
    assert!(app.file("info.md").contains("old content"));
}

#[tokio::test]
async fn nobody_goes_on_with_what_was_left_long_ago() {
    for was_started in [true, false] {
        let app = without_worker().await;
        let chat = app.conversation("auto").await;
        let run = app.say(&chat, "talk a lot").await;
        if was_started {
            app.model.will_reply([Reply::text(&"half an answer ".repeat(200)).slow()]);
            let first = app.start_worker().await;
            app.follow(&run, 0).until("content_block_delta").await;
            first.kill();
        }
        app.left_alone(11).await;

        let _second = app.start_worker().await;
        assert_eq!(status(&app.follow(&run, 0).rest().await), "interrupted");
        assert_eq!(app.model.turns().len(), usize::from(was_started));
    }
}

#[tokio::test]
async fn half_an_answer_is_never_taken_for_a_whole_one() {
    let app = TestApp::new().await;
    app.model.will_reply([Reply::text(&"half an answer ".repeat(200)).slow()]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "talk a lot").await;
    app.follow(&run, 0).until("content_block_delta").await;

    app.model.will_reply([Reply::text("The whole answer.")]);
    app.database.run("alter table run_events add constraint broken check (false) not valid").await;
    let failed = "select count(*) from jobs where kind = 'run' and status = 'ready' and failures = 1";
    eventually(async || (app.database.count(failed).await == 1).then_some(())).await;
    app.database.run("alter table run_events drop constraint broken; update jobs set available_at = now()").await;

    assert_eq!(status(&app.follow(&run, 0).rest().await), "completed");
    let messages = app.get(&chat).await["messages"].take();
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert_eq!(messages[1]["content"][0]["text"], "The whole answer.");
}

#[tokio::test]
async fn a_run_that_keeps_failing_ends_and_frees_its_conversation() {
    let app = without_worker().await;
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "hi").await;
    app.database.run("update jobs set failures = max_failures").await;
    let _worker = app.start_worker().await;
    let events = app.follow(&run, 0).rest().await;
    assert_eq!((status(&events), problem(&events)), ("failed", "internal"));
    assert_eq!(app.model.turns().len(), 0);
    let dead = "select count(*) from jobs where status = 'dead'";
    eventually(async || (app.database.count(dead).await == 1).then_some(())).await;
    assert_eq!(status(&app.exchange(&chat, "again").await), "completed");
}

#[tokio::test]
async fn any_replica_can_follow_and_answer() {
    let mut app = without_worker().await;
    let _workers = (app.start_worker().await, app.start_worker().await);
    app.model.will_reply([Reply::call("write_file", &[("path", "info.md"), ("content", "flower")])]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "replace it").await;
    let here = app.follow(&run, 0);

    app.url = app.replica().await;
    let mut there = app.follow(&run, 0);
    let (_, answer) = app.asked(&run, &mut there).await;
    assert_eq!(app.send("POST", &answer, json!({ "decision": "allow" })).await.0, 204);
    let (here, there) = tokio::join!(here.rest(), there.rest());
    assert_eq!((status(&here), status(&there)), ("completed", "completed"));
    assert_eq!(here[here.len() - there.len()..], there[..]);
    assert_eq!(app.file("info.md"), "flower\n");
}

#[tokio::test]
async fn many_conversations_share_the_workers() {
    let app = without_worker().await;
    let _workers = (app.start_worker().await, app.start_worker().await, app.start_worker().await);
    let mut runs = Vec::new();
    for n in 0..12 {
        let chat = app.conversation("ask").await;
        runs.push(app.say(&chat, &format!("question {n}")).await);
    }
    for run in runs {
        assert_eq!(status(&app.follow(&run, 0).rest().await), "completed");
    }
    let turns = app.model.turns();
    assert_eq!(turns.len(), 12);
    for n in 0..12 {
        assert_eq!(turns.iter().filter(|turn| turn.contains(&format!("question {n}<"))).count(), 1);
    }
}
