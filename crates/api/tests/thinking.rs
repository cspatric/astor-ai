//! A model that thinks before it answers.

mod support;

use serde_json::{Value, json};
use support::{Setup, TestApp, eventually, model::Reply, of_kind, status};

/// How an answer begins in the prompt, when the model may think and when it may not.
const BEGUN: &str = "<|im_start|>assistant\n<think>\n";
const DONE: &str = "<|im_start|>assistant\n<think>\nOkay, I think I have finished thinking.\n</think>\n\n";
const ENOUGH: &str = "Considering the limited time by the user, I have to give the solution based on the thinking directly now.\n</think>\n\n";

async fn thinker() -> TestApp {
    TestApp::with(Setup { thinks: true, ..Setup::default() }).await
}

fn thought(thinking: &str, said: &str) -> Reply {
    Reply::thought(thinking).and(&Reply::text(said))
}

/// The pieces of one block, put together.
fn streamed(events: &[Value], index: u64, field: &str) -> String {
    let deltas = of_kind(events, "content_block_delta");
    let deltas = deltas.iter().filter(|event| event["index"] == index);
    deltas.map(|event| event["delta"][field].as_str().unwrap()).collect()
}

async fn last_message(app: &TestApp, chat: &str) -> Value {
    app.get(chat).await["messages"].as_array_mut().unwrap().pop().unwrap()
}

#[tokio::test]
async fn what_it_drafts_over_and_over_may_still_be_said() {
    let app = thinker().await;
    let rooms = (1..60).map(|at| format!("## {at}. Room {at}\nSweep the floor of room {at}, and then mop it.\n"));
    let guide = rooms.collect::<Vec<_>>().concat();
    app.model.will_reply([thought(&guide.repeat(3), &guide)]);
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "how do I clean the house?").await;
    let saved = last_message(&app, &chat).await;
    assert_eq!((&saved["stop_reason"], &saved["content"][1]["text"]), (&json!("end_turn"), &json!(guide.trim_end())));
}

#[tokio::test]
async fn what_it_thinks_is_shown_apart_from_what_it_says() {
    let app = thinker().await;
    let model = app.get("/v1/models/thinker").await;
    assert_eq!((&model["display_name"], &model["thinks"]), (&json!("Qwen3 Next 80B Thinking"), &json!(true)));

    app.model.will_reply([thought("They like otters.", "Hello!")]);
    let chat = app.conversation("ask").await;
    let events = app.exchange(&chat, "hi").await;
    let phases: Vec<_> = of_kind(&events, "status").iter().map(|event| &event["phase"]).collect();
    assert_eq!(phases, ["loading_model", "reading_prompt", "thinking", "writing"]);
    let started: Vec<_> = of_kind(&events, "content_block_start").iter().map(|event| &event["content_block"]).collect();
    assert_eq!(started, [&json!({ "type": "thinking", "thinking": "" }), &json!({ "type": "text", "text": "" })]);
    assert_eq!(of_kind(&events, "content_block_delta")[0]["delta"]["type"], "thinking_delta");
    assert_eq!(
        (streamed(&events, 0, "thinking").as_str(), of_kind(&events, "content_block_stop").len()),
        ("They like otters.", 2)
    );
    assert_eq!(streamed(&events, 1, "text"), "Hello!");

    let saved = last_message(&app, &chat).await;
    let block = &saved["content"][0];
    assert_eq!((&block["type"], &block["thinking"]), (&json!("thinking"), &json!("They like otters.")));
    assert!(block["duration_ms"].is_u64(), "{block}");
    assert_eq!(saved["content"][1], json!({ "type": "text", "text": "Hello!" }));

    // It is nobody's answer.
    assert_eq!(app.get("/v1/conversations?query=otters").await, json!([]));
    assert!(!app.get(&format!("{chat}/export")).await.as_str().unwrap().contains("otters"));
    // And what Astor wants to know for itself is not worth a thought.
    eventually(async || (app.get(&chat).await["title"] == "A better title").then_some(())).await;
    let asides = app.model.asides();
    assert!(!asides.is_empty() && asides.iter().all(|prompt| prompt.ends_with(DONE)), "{asides:?}");
}

#[tokio::test]
async fn it_knows_what_it_thought_until_the_next_question() {
    let app = thinker().await;
    let read = Reply::json_call("read_file", &json!({ "path": "info.md" }));
    app.model.will_reply([
        Reply::thought("I have to read it.").and(&read),
        thought("One line and a title.", "It has a title."),
        thought("They are happy.", "You are welcome."),
    ]);
    let chat = app.conversation("ask").await;
    for words in ["what is in info.md?", "thanks"] {
        assert_eq!(status(&app.exchange(&chat, words).await), "completed");
    }
    let [first, second, third] = &app.model.turns()[..] else { panic!("asked three times") };
    assert!(first.ends_with(BEGUN) && first.contains(r#"{"type": "function", "function": {"name": "read_file""#));
    // Word by word, so that the server does not read any of it again.
    let call =
        "<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\":\"info.md\"}}\n</tool_call><|im_end|>\n";
    assert!(second.starts_with(&format!("{first}I have to read it.\n</think>\n\n{call}")), "{second}");
    assert!(second.contains("old content") && second.ends_with(BEGUN));
    assert!(third.contains(&format!("<|im_start|>assistant\n{call}")) && third.contains("\nIt has a title.<|im_end|>"));
    assert_eq!(third.matches("think>").count(), 1, "{third}");
}

#[tokio::test]
async fn a_thought_that_does_not_end_is_ended_for_it() {
    let app = thinker().await;
    let endless = "Wait. ".repeat(600);
    for (first, was_ended) in [
        (Reply::text("They greet me, ").cut(), true),
        (Reply::text("They greet me."), true),
        (Reply::text(&endless), true),
        // It was done in time, and only the answer was cut.
        (thought("They greet me.", "Hel").cut(), false),
    ] {
        app.model.forget();
        let rest = if was_ended { "Hello!" } else { "lo!" };
        app.model.will_reply([first, Reply::text(rest)]);
        let chat = app.start(json!({ "effort": "low" })).await;
        let events = app.exchange(&chat, "hi").await;
        assert_eq!(status(&events), "completed");
        let [first, second] = &app.model.turns()[..] else { panic!("asked twice") };
        let written = second.strip_prefix(first.as_str()).unwrap();
        assert!(written.starts_with("They greet me") || endless.starts_with(&written[..2500]), "{written}");
        assert_eq!(written.ends_with(&format!("\n\n{ENOUGH}")), was_ended, "{written}");

        // Nobody else notices.
        let saved = last_message(&app, &chat).await;
        let [thinking, said] = &saved["content"].as_array().unwrap()[..] else { panic!("{saved}") };
        assert_eq!((said["text"].as_str().unwrap(), &saved["stop_reason"]), ("Hello!", &json!("end_turn")));
        assert_eq!(streamed(&events, 0, "thinking"), thinking["thinking"].as_str().unwrap());
        assert_eq!(of_kind(&events, "content_block_start").len(), 2);
        assert!(!saved.to_string().contains("Considering"), "{saved}");
        // Low effort buys little time, and the answer gets all that it left.
        let [before, after] = app.model.limits()[..] else { panic!("asked twice") };
        let written = saved["output_tokens"].as_u64().unwrap() - rest.len() as u64 / 4;
        assert_eq!((before, after + written), (256, 256 + 32_768 / 4));
    }
}

#[tokio::test]
async fn a_drawing_takes_no_time_away_from_a_thought_or_an_answer() {
    let app = thinker().await;
    let line = "=".repeat(200);
    // Ollama gives up on each after 31 pieces, wherever it is.
    let in_thought = (line.as_str(), "Hello!", 256 - 31);
    // Here, after the four pieces with the thought.
    let in_answer = ("A line.", line.as_str(), 256 + 8192 - 4 - 31);
    for (thinking, said, left) in [in_thought, in_answer] {
        app.model.forget();
        app.model.will_reply([thought(thinking, said)]);
        let chat = app.start(json!({ "effort": "low" })).await;
        let events = app.exchange(&chat, "draw a line").await;
        let saved = last_message(&app, &chat).await;
        let what = json!([saved["content"][0]["thinking"], saved["content"][1]["text"], saved["stop_reason"]]);
        assert_eq!((what, status(&events)), (json!([thinking, said, "end_turn"]), "completed"));
        assert_eq!(app.model.limits(), [256, left]);
    }
}

#[tokio::test]
async fn nobody_waits_long_in_silence_while_it_thinks() {
    let app = thinker().await;
    let chat = app.start(json!({ "effort": "max" })).await;
    let say = async |words: &str| {
        let spoken = json!({ "content": [{ "type": "text", "text": words }], "spoken": true });
        let run = app.run(&format!("{chat}/messages"), spoken).await;
        app.follow(&run, 0).rest().await
    };
    app.model.will_reply([thought("They greet me.", "Hello!"), Reply::text("Let me see").cut(), Reply::text("Fine.")]);
    say("hi").await;
    let events = say("how are you?").await;
    let [first, second, third] = &app.model.turns()[..] else { panic!("asked three times") };
    assert!(first.ends_with(BEGUN) && second.ends_with(BEGUN));
    assert!(third.starts_with(&format!("{second}Let me see")) && third.ends_with(ENOUGH));
    assert_eq!(app.model.limits()[..2], [256, 256], "whatever the effort");
    assert_eq!(last_message(&app, &chat).await["content"].as_array().unwrap().last().unwrap()["text"], "Fine.");
    assert_eq!(status(&events), "completed");
}

#[tokio::test]
async fn what_it_does_after_a_thought_is_not_questioned() {
    let app = thinker().await;
    *app.model.only_promises.lock().unwrap() = true;
    let write = Reply::json_call("write_file", &json!({ "path": "haiku.md", "content": "An old silent pond" }));
    let asked = Reply::thought("They want it in a file.").and(&write);
    app.model.will_reply([asked, thought("It is there.", "Let me know what you think.")]);
    let chat = app.conversation("auto").await;
    assert_eq!(status(&app.exchange(&chat, "write a haiku").await), "completed");
    assert_eq!(app.file("haiku.md").trim_end(), "An old silent pond");
    assert_eq!(app.model.turns().len(), 2);
}

#[tokio::test]
async fn stopped_while_it_thinks_it_has_said_nothing() {
    let app = thinker().await;
    app.model.will_reply([Reply::text(&"Let me think. ".repeat(80)).slow(), thought("Again.", "Hello!")]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "hi").await;
    let mut events = app.follow(&run, 0);
    events.until("content_block_delta").await;
    app.send("POST", &format!("/v1/runs/{run}/cancel"), Value::Null).await;
    assert_eq!(status(&events.rest().await), "cancelled");
    let saved = last_message(&app, &chat).await;
    let [thinking] = &saved["content"].as_array().unwrap()[..] else { panic!("{saved}") };
    assert!(thinking["thinking"].as_str().unwrap().starts_with("Let me"), "{thinking}");
    assert_eq!(saved["stop_reason"], "cancelled");

    app.exchange(&chat, "are you there?").await;
    let prompt = app.model.turns().pop().unwrap();
    assert!(prompt.contains("are you there?") && !prompt.contains("Let me think"), "{prompt}");
    assert_eq!(last_message(&app, &chat).await["content"][1]["text"], "Hello!");
}

#[tokio::test]
async fn clients_get_what_it_thinks_only_when_they_ask_for_it() {
    let app = thinker().await;
    let ask = async |reply: Reply, thinking: Value, more: Value| {
        let mut body = json!({
            "model": "thinker", "max_tokens": 4000, "thinking": thinking, "output_config": { "effort": "medium" },
            "messages": [{ "role": "user", "content": "hi" }]
        });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        app.model.will_reply([reply]);
        let (code, reply) = app.send("POST", "/v1/messages", body).await;
        assert_eq!(code, 200, "{reply}");
        let (prompt, limit) = (app.model.turns().pop().unwrap(), app.model.limits().pop().unwrap());
        (reply, prompt, limit)
    };
    let thinks = || thought("They greet me.", "Hello!");
    let said = json!({ "type": "text", "text": "Hello!" });
    // Clients expect a signature, but there is nothing to sign.
    let shown = json!({ "type": "thinking", "thinking": "They greet me.", "signature": "" });
    for (thinking, is_shown, limit) in [
        (Value::Null, false, 1024),
        (json!({ "type": "adaptive" }), true, 1024),
        (json!({ "type": "adaptive", "display": "omitted" }), false, 1024),
        (json!({ "type": "enabled", "budget_tokens": 1500, "display": "summarized" }), true, 1500),
        (json!({ "type": "enabled", "budget_tokens": 3000 }), true, 2000),
    ] {
        let (reply, prompt, limited) = ask(thinks(), thinking.clone(), json!({})).await;
        assert_eq!(reply["content"], if is_shown { json!([shown, said]) } else { json!([said]) }, "{thinking}");
        assert_eq!((prompt.ends_with(BEGUN), limited), (true, limit), "{thinking}");

        let (events, ..) = ask(thinks(), thinking.clone(), json!({ "stream": true })).await;
        let events: Vec<Value> = events
            .as_str()
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(|data| serde_json::from_str(data).unwrap())
            .collect();
        let started: Vec<_> = of_kind(&events, "content_block_start")
            .into_iter()
            .map(|event| event["content_block"]["type"].as_str().unwrap())
            .collect();
        assert_eq!(started, if is_shown { vec!["thinking", "text"] } else { vec!["text"] });
        assert_eq!(streamed(&events, started.len() as u64 - 1, "text"), "Hello!");
        let stopped: Vec<_> =
            of_kind(&events, "content_block_stop").into_iter().map(|event| event["index"].as_u64().unwrap()).collect();
        assert_eq!(stopped, (0..started.len() as u64).collect::<Vec<_>>());
        if is_shown {
            assert_eq!(streamed(&events, 0, "thinking"), "They greet me.");
        }
    }
    // Told not to, or without the time for it, it does not think at all.
    let off = json!({ "type": "disabled" });
    for (thinking, max_tokens) in [(&off, 4000), (&json!({ "type": "adaptive" }), 100)] {
        let limit = json!({ "max_tokens": max_tokens });
        let (reply, prompt, limited) = ask(Reply::text("Hello!"), thinking.clone(), limit).await;
        assert_eq!((&reply["content"], prompt.ends_with(DONE), limited), (&json!([said]), true, max_tokens));
    }
    // Except when there is something to choose from. It would do so aloud.
    let tools = json!({ "tools": [{ "name": "weather", "input_schema": { "type": "object" } }] });
    let (reply, prompt, limited) = ask(thinks(), off, tools).await;
    assert_eq!((&reply["content"], prompt.ends_with(BEGUN), limited), (&json!([said]), true, 256));

    let messages = json!([
        { "role": "user", "content": "what is the weather?" },
        { "role": "assistant", "content": [
            shown, { "type": "tool_use", "id": "t1", "name": "weather", "input": {} }] },
        { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "sun" }] }
    ]);
    let (_, prompt, _) = ask(thinks(), Value::Null, json!({ "messages": messages })).await;
    let own = "<|im_start|>assistant\n<think>\nThey greet me.\n</think>\n\n<tool_call>\n{\"name\": \"weather\"";
    assert!(prompt.contains(own), "{prompt}");
}

#[tokio::test]
async fn what_it_thinks_is_judged_as_well() {
    let app = thinker().await;
    app.model.will_object("otters", "Violent");
    let harmful = format!("{} they must mean the otters.", "First of all, ".repeat(20));
    app.model.will_reply([thought(&harmful, "Hello!")]);
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "hi").await;
    let saved = last_message(&app, &chat).await;
    assert_eq!((&saved["stop_reason"], &saved["content"]), (&json!("refusal"), &json!([])));
    assert!(!app.get(&chat).await.to_string().contains("otters"));
}
