//! Conversations that leave the choice of the model to Astor.

mod support;

use serde_json::{Value, json};
use support::{
    Setup, TestApp,
    model::{EYES, Reply},
    status,
};

const CODER: &str = "coder:latest";

async fn start() -> (TestApp, String) {
    let app = TestApp::with(Setup { sees: true, ..Setup::default() }).await;
    app.model.takes_as_alike(&[&["web page", "website"], &["joke"]]);
    let chat = app.start(json!({ "mode": "ask" })).await;
    (app, chat)
}

/// Who was chosen for an answer, and whose place they took.
fn chosen(events: &[Value]) -> Vec<(&str, &Value)> {
    let chosen = events.iter().filter(|event| event["type"] == "model_chosen");
    chosen.map(|event| (event["model"].as_str().unwrap(), &event["instead_of"])).collect()
}

fn author(events: &[Value]) -> &str {
    let messages = events.iter().filter(|event| event["type"] == "message");
    messages.filter_map(|event| event["message"]["model"].as_str()).next_back().unwrap()
}

#[tokio::test]
async fn each_message_is_answered_by_whoever_does_it_best() {
    let (app, chat) = start().await;
    assert_eq!(app.get(&chat).await["model"], "auto");
    let talk = app.exchange(&chat, "Tell me a joke").await;
    assert_eq!((status(&talk), chosen(&talk)), ("completed", vec![(EYES, &Value::Null)]));
    let work = app.exchange(&chat, "Make a website for a bakery").await;
    assert_eq!((author(&work), chosen(&work)), (CODER, vec![(CODER, &Value::Null)]));
    let thanks = app.exchange(&chat, "Tell me a joke while you are at it").await;
    assert_eq!(author(&thanks), CODER, "it is there, and knows what this is about");
}

#[tokio::test]
async fn whoever_begins_to_work_ends_it() {
    let (app, chat) = start().await;
    let reading = Reply::call("read_file", &[("path", "info.md")]);
    app.model.will_reply([reading, Reply::text("It has a title.")]);
    let events = app.exchange(&chat, "What does info.md say about scripts.py?").await;
    assert_eq!((status(&events), chosen(&events)), ("completed", vec![(CODER, &Value::Null)]));
}

#[tokio::test]
async fn somebody_else_answers_when_there_is_no_memory() {
    let (app, chat) = start().await;
    app.model.too_large.lock().unwrap().push(CODER.into());
    let events = app.exchange(&chat, "Fix main.py").await;
    let why = json!({ "model": CODER, "reason": "memory" });
    assert_eq!((status(&events), author(&events)), ("completed", EYES));
    assert_eq!(chosen(&events), [(CODER, &Value::Null), (EYES, &why)]);

    app.model.too_large.lock().unwrap().push(EYES.into());
    let events = app.exchange(&chat, "Fix main.py").await;
    assert_eq!(status(&events), "failed");
    let error = &events.last().unwrap()["error"];
    assert_eq!((&error["code"], &error["params"]["model"]), (&json!("not_enough_memory"), &json!(CODER)));
}

#[tokio::test]
async fn a_model_chosen_by_the_user_is_not_replaced() {
    let (app, chat) = start().await;
    assert_eq!(app.send("PATCH", &chat, json!({ "model": CODER })).await.0, 200);
    app.model.too_large.lock().unwrap().push(CODER.into());
    let events = app.exchange(&chat, "Tell me a joke").await;
    assert_eq!((status(&events), chosen(&events).len()), ("failed", 0));

    assert_eq!(app.send("PATCH", &chat, json!({ "model": "auto" })).await.0, 200);
    assert_eq!(author(&app.exchange(&chat, "Tell me a joke").await), EYES);
    assert_eq!(app.send("PATCH", &chat, json!({ "model": "nobody" })).await.0, 404);
}

#[tokio::test]
async fn the_choice_can_be_the_one_for_new_conversations() {
    let (app, _) = start().await;
    let model = async |settings: Value| {
        assert_eq!(app.send("PUT", "/v1/settings", settings).await.0, 200);
        let chat = app.start(json!({})).await;
        app.get(&chat).await["model"].clone()
    };
    assert_eq!(model(json!({ "default_model": "auto" })).await, "auto");
    assert_eq!(model(json!({ "default_model": EYES })).await, EYES);
    assert_eq!(model(json!({ "default_model": null })).await, "auto");
}
