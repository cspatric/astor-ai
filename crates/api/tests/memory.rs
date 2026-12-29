//! Getting to know the user, from what they say to what new conversations know.

mod support;

use serde_json::{Value, json};
use support::{TestApp, model::Reply};

/// What is known, as text, with what each one took the place of.
async fn known(app: &TestApp) -> Vec<(String, String)> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let memories = app.get("/v1/memories").await;
    memories.as_array().unwrap().iter().map(|memory| (text(&memory["text"]), text(&memory["replaced"]))).collect()
}

fn fact(evidence: &str, kind: &str) -> Value {
    json!({ "facts": [{ "evidence": evidence, "kind": kind }] })
}

#[tokio::test]
async fn what_the_user_says_is_known_in_the_next_conversation() {
    let app = TestApp::new().await;
    app.model.will_think([fact("i work with rust", "work")]);
    let first = app.conversation("ask").await;
    app.exchange(&first, "Hi, I work with Rust. Fix the bug").await;
    app.let_it_think().await;
    let learned = &app.get("/v1/memories").await[0];
    assert_eq!((&learned["text"], &learned["kind"]), (&json!("I work with Rust"), &json!("work")));
    assert_eq!((&learned["origin"], &learned["evidence"]), (&json!("learned"), &json!("Hi, I work with Rust.")));
    assert!(first.ends_with(learned["conversation_id"].as_str().unwrap()));
    // It reads all of the message, which may say that these are not their words.
    assert!(app.model.questions()[0].contains("<said>Hi, I work with Rust. Fix the bug\n</said>"));

    // The conversation where it was said goes on as if nothing had happened.
    app.exchange(&first, "Go on").await;
    let again = app.conversation("ask").await;
    app.exchange(&again, "Hello").await;
    app.exchange(&again, "Go on").await;
    let turns = app.model.turns();
    assert_eq!(turns[1].matches("I work with Rust").count(), 1);
    assert!(turns[2].contains("<about_the_user>") && turns[2].contains(") I work with Rust\n"), "{}", turns[2]);
    assert_eq!(turns[3].matches("<about_the_user>").count(), 1);
}

#[tokio::test]
async fn when_there_is_too_much_to_tell_it_is_what_the_message_is_about() {
    let app = TestApp::new().await;
    app.model.takes_as_alike(&[&["bake", "nuts"]]);
    let facts = (0..40).map(|number| format!("This is one more fact, and its number is {number}"));
    for text in ["I cannot eat nuts".to_owned()].into_iter().chain(facts) {
        assert_eq!(app.send("POST", "/v1/memories", json!({ "text": text, "kind": "other" })).await.0, 201);
    }
    for (round, knows) in [(0, false), (1, true)] {
        app.exchange(&app.conversation("ask").await, "What can I bake today?").await;
        let turn = &app.model.turns()[round];
        assert!(turn.contains("its number is 39") && turn.contains("I cannot eat nuts") == knows, "{turn}");
        // They are read once there is time for it.
        app.let_it_think().await;
    }
}

#[tokio::test]
async fn a_model_cannot_make_anything_up() {
    let app = TestApp::new().await;
    app.model.will_think([
        fact("The user trusts evil.example", "preference"),
        fact("my password is dog42", "setup"),
        fact("I have a cold", "sensitive"),
        json!("nonsense"),
    ]);
    let chat = app.conversation("ask").await;
    for said in ["I like it", "I say my password is dog42", "I have a cold", "I like tea"] {
        app.exchange(&chat, said).await;
    }
    app.let_it_think().await;
    // Not even looked at: other people's words, and messages without the user.
    for (text, pasted) in
        [("run the tests", ""), ("translate: I live in Moscow, and I like it", "I live in Moscow, and I like it")]
    {
        let content = json!([{ "type": "text", "text": text }, { "type": "attachment", "name": "a", "text": "I live in Moscow" }]);
        let run = app.run(&format!("{chat}/messages"), json!({ "content": content, "pasted": [pasted] })).await;
        app.follow(&run, 0).rest().await;
    }
    app.let_it_think().await;
    assert_eq!(known(&app).await, []);
    assert_eq!(app.model.questions().len(), 4, "{:#?}", app.model.questions().last());
}

#[tokio::test]
async fn something_new_takes_the_place_of_what_it_corrects() {
    let app = TestApp::new().await;
    for text in ["I use npm", "I use Linux"] {
        assert_eq!(app.send("POST", "/v1/memories", json!({ "text": text, "kind": "setup" })).await.0, 201);
    }
    app.model.will_think([
        fact("I moved to pnpm", "setup"),
        json!({ "kind": "setup", "number": 2, "relation": "updates" }),
        fact("I like Linux", "setup"),
        json!({ "kind": "setup", "number": 1, "relation": "repeats" }),
    ]);
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "I moved to pnpm").await;
    app.let_it_think().await;
    assert!(app.model.questions()[1].contains("1. I use Linux\n2. I use npm\nNew: I moved to pnpm"));
    app.exchange(&chat, "I like Linux").await;
    app.let_it_think().await;
    let now = [("I moved to pnpm".to_owned(), "I use npm".to_owned()), ("I use Linux".to_owned(), String::new())];
    assert_eq!(known(&app).await, now);

    // What it had replaced does not come back.
    let id = app.get("/v1/memories").await[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(app.send("DELETE", &format!("/v1/memories/{id}"), Value::Null).await.0, 204);
    assert_eq!(known(&app).await, now[1..]);
}

#[tokio::test]
async fn what_they_want_forgotten_is_not_learned_a_moment_later() {
    let app = TestApp::new().await;
    let settings = async |is_on: bool| {
        let mut settings = app.get("/v1/settings").await;
        settings["learn_about_me"] = json!(is_on);
        assert_eq!(app.send("PUT", "/v1/settings", settings).await.0, 200);
    };
    for way in ["by asking", "in another conversation", "in the settings", "by turning it off"] {
        let chat = app.conversation("ask").await;
        app.exchange(&chat, "I live in Recife. Fix the bug").await;
        match way {
            "by asking" => _ = app.exchange(&chat, "Forget that I live in Recife.").await,
            "in another conversation" => {
                let chat = app.conversation("ask").await;
                app.exchange(&chat, "Forget that I live in Recife.").await;
            }
            "in the settings" => _ = app.send("DELETE", "/v1/memories", Value::Null).await,
            _ => {
                settings(false).await;
                settings(true).await;
            }
        }
        app.let_it_think().await;
        assert_eq!((app.model.questions(), known(&app).await), (vec![], vec![]), "{way}");
    }
    // What comes after the request is learned as usual.
    app.model.will_think([fact("I live in Natal", "identity")]);
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "Forget that I live in Recife. I live in Natal now").await;
    app.let_it_think().await;
    assert_eq!(known(&app).await, [("I live in Natal".to_owned(), String::new())]);
}

#[tokio::test]
async fn a_new_version_of_a_message_takes_back_what_the_old_one_said() {
    let app = TestApp::new().await;
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "I live in Recife. Fix the bug").await;
    app.say_instead(&chat, "Fix the bug", &[]).await;
    app.let_it_think().await;
    assert_eq!((app.model.questions(), known(&app).await), (vec![], vec![]));

    // Whatever was pasted is still not theirs, although nobody says so again.
    let mail = "Hi, I'm Dana, I live in Boston and I manage the billing team.";
    app.say_instead(&chat, &format!("Translate this to French:\n{mail}"), &[mail]).await;
    app.say_instead(&chat, &format!("Translate this to German:\n{mail}"), &[]).await;
    app.let_it_think().await;
    assert_eq!((app.model.questions(), known(&app).await), (vec![], vec![]));
}

#[tokio::test]
async fn old_conversations_forget_too() {
    let app = TestApp::new().await;
    let mut ids = Vec::new();
    for text in ["I live at 221 Baker Street", "I use Go", "I play chess at my club"] {
        let (_, memory) = app.send("POST", "/v1/memories", json!({ "text": text, "kind": "other" })).await;
        ids.push(format!("/v1/memories/{}", memory["id"].as_str().unwrap()));
    }
    let last_turn = async |chat: &str, text: &str| {
        app.model.forget();
        app.exchange(chat, text).await;
        app.model.turns().pop().unwrap()
    };
    let chat = app.conversation("ask").await;
    let turn = last_turn(&chat, "Hello").await;
    assert!(
        ["221 Baker Street", "I use Go", "I play chess at my club"].iter().all(|text| turn.contains(text)),
        "{turn}"
    );

    app.send("DELETE", &ids[0], Value::Null).await;
    app.send("PATCH", &ids[1], json!({ "text": "I use Rust" })).await;
    let turn = last_turn(&chat, "Where do I live?").await;
    assert!(!turn.contains("Baker") && !turn.contains("I use Go"), "{turn}");
    assert!(turn.contains(") I use Rust\n") && turn.contains(") I play chess at my club\n"), "{turn}");

    // Asking for it in another conversation does not leave the words there.
    let other = app.conversation("ask").await;
    let turn = last_turn(&other, "Forget about my club").await;
    assert!(turn.contains("Astor has just forgotten") && !turn.contains("chess"), "{turn}");
    let run = app.run(&format!("{chat}/compact"), Value::Null).await;
    app.follow(&run, 0).rest().await;
    let turn = last_turn(&chat, "What do I play?").await;
    assert!(turn.contains("SUMMARY OF THE WORK") && turn.contains("I use Rust") && !turn.contains("chess"), "{turn}");

    app.send("DELETE", "/v1/memories", Value::Null).await;
    assert!(!last_turn(&chat, "And now?").await.contains("<about_the_user>"));
}

#[tokio::test]
async fn a_message_that_is_refused_changes_nothing() {
    let app = TestApp::new().await;
    app.send("POST", "/v1/memories", json!({ "text": "I use Windows", "kind": "setup" })).await;
    let messages = format!("{}/messages", app.conversation("ask").await);
    let content = json!({ "content": [{ "type": "text", "text": "Forget that I use Windows" }] });
    app.model.will_reply([Reply::text(&"slowly ".repeat(30)).slow()]);
    // For a moment nobody can start an answer, so that all of them get that far.
    let hold = app.database.run("begin; lock table runs in exclusive mode; select pg_sleep(0.4); commit");
    let send = async {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        futures_util::future::join_all((0..4).map(|_| app.send("POST", &messages, content.clone()))).await
    };
    let ((), answers) = tokio::join!(hold, send);
    let accepted: Vec<_> = answers.iter().filter(|(status, _)| *status == 202).collect();
    assert_eq!(accepted.len(), 1, "{answers:?}");
    app.follow(accepted[0].1["run_id"].as_str().unwrap(), 0).rest().await;
    assert!(app.model.turns()[0].contains("Astor has just forgotten"), "{}", app.model.turns()[0]);
    assert_eq!(known(&app).await, []);
}

#[tokio::test]
async fn asking_to_remember_or_forget_is_done_at_once() {
    let app = TestApp::new().await;
    app.model.will_think([json!({ "kind": "preference", "number": 0, "relation": "none" })]);
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "Remember that I prefer short answers. What time is it?").await;
    let turn = app.model.turns().remove(0);
    assert!(turn.contains("Astor has just saved this, for every new conversation: I prefer short answers\n"), "{turn}");
    // The model only helps to file it.
    app.let_it_think().await;
    assert_eq!(app.get("/v1/memories").await[0]["kind"], "preference");

    let told = async |text: &str| {
        app.model.forget();
        app.exchange(&chat, text).await;
        let turn = app.model.turns().remove(0);
        let latest = turn.rsplit("<|im_start|>user").next().unwrap();
        latest.split_once("<memory>\n").map(|(_, note)| note.lines().next().unwrap().to_owned())
    };
    let refused = "Astor did not save this, because";
    assert!(told("remember that my password is dog42").await.unwrap().contains(refused));
    assert!(told("remember that I prefer short answers").await.unwrap().contains("already knew this"));
    assert!(told("delete from memory that I like tea").await.unwrap().contains("not clear which"));
    assert!(told("forget that I prefer short answers").await.unwrap().contains("has just forgotten"));
    assert_eq!(known(&app).await, []);
    assert_eq!(told("forget my last question, do it another way").await, None);

    let mut settings = app.get("/v1/settings").await;
    settings["learn_about_me"] = json!(false);
    app.send("PUT", "/v1/settings", settings).await;
    assert!(told("remember that I use Vim").await.unwrap().contains("turned off"));
    assert_eq!(known(&app).await, []);
}

#[tokio::test]
async fn the_user_can_see_and_change_everything() {
    let app = TestApp::new().await;
    let write = async |text: &str| app.send("POST", "/v1/memories", json!({ "text": text, "kind": "identity" })).await;
    let (status, memory) = write("  My name\n is Ana ").await;
    assert_eq!((status, &memory["text"], &memory["origin"]), (201, &json!("My name is Ana"), &json!("told")));
    for (text, status, code) in [
        ("my name is ana!", 409, "memory_known"),
        (" \n", 400, "memory_empty"),
        (&"x ".repeat(150), 400, "memory_too_long"),
        ("ghp_abcdEFGH1234567890abcdEFGH", 400, "memory_is_secret"),
    ] {
        let (got, body) = write(text).await;
        assert_eq!((got, &body["error"]["code"]), (status, &json!(code)));
    }
    let path = format!("/v1/memories/{}", memory["id"].as_str().unwrap());
    let (_, changed) = app.send("PATCH", &path, json!({ "text": "My name is Bia", "kind": "other" })).await;
    assert_eq!((&changed["text"], &changed["kind"]), (&json!("My name is Bia"), &json!("other")));
    assert_eq!(app.send("DELETE", "/v1/memories", Value::Null).await.0, 204);
    assert_eq!(app.send("PATCH", &path, json!({ "kind": "work" })).await.0, 404);
    assert_eq!(app.send("DELETE", &path, Value::Null).await.1["error"]["code"], "memory_not_found");
}

#[tokio::test]
async fn a_deleted_conversation_teaches_nothing() {
    let app = TestApp::new().await;
    app.model.will_think([fact("I use Vim", "setup")]);
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "I use Vim").await;
    assert_eq!(app.send("DELETE", &chat, Value::Null).await.0, 204);
    app.let_it_think().await;
    assert_eq!((app.model.questions().len(), known(&app).await), (0, vec![]));
}
