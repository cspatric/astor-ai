//! Conversations that leave the choice of the model to Astor.

mod support;

use serde_json::{Value, json};
use support::{
    Setup, TestApp, eventually,
    model::{EYES, EYES_CLOSED, Reply},
    of_kind, status,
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
    assert_eq!(*app.model.unloads.lock().unwrap(), [EYES_CLOSED], "the small one that sorts them can stay");
    let thanks = app.exchange(&chat, "Tell me a joke while you are at it").await;
    assert_eq!(author(&thanks), CODER, "it is there, and knows what this is about");
}

#[tokio::test]
async fn whoever_is_about_to_be_asked_gets_ready_while_the_message_is_written() {
    const ASKED: &str = "Make a website for a bakery";
    let (app, chat) = start().await;
    // Its beginning could be about anything.
    for (written, model) in [("Make", EYES_CLOSED), (ASKED, CODER)] {
        let content = json!([{ "type": "text", "text": written }]);
        assert_eq!(app.send("POST", &format!("{chat}/warm-up"), json!({ "content": content })).await.0, 202);
        eventually(async || (*app.model.loaded.lock().unwrap() == [model]).then_some(())).await;
    }
    eventually(async || (app.model.turns().len() == 2).then_some(())).await;
    let events = app.exchange(&chat, ASKED).await;
    assert_eq!((author(&events), &of_kind(&events, "status")[0]["phase"]), (CODER, &json!("reading_prompt")));
    let loaded: Vec<_> = app.model.starts().into_iter().map(|(model, _)| model).collect();
    assert_eq!(loaded, [EYES_CLOSED, CODER], "each of them once");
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
async fn the_user_may_say_which_kind_of_work_it_is_and_not_who_does_it() {
    let (app, chat) = start().await;
    let models = app.get("/v1/models").await;
    let roles =
        |id: &str| models["data"].as_array().unwrap().iter().find(|one| one["id"] == id).unwrap()["roles"].clone();
    assert_eq!((roles(CODER), roles(EYES)), (json!(["code", "security"]), json!(["thinking", "sight", "talk"])));

    assert_eq!(app.send("PATCH", &chat, json!({ "model": "coder" })).await.0, 200);
    assert_eq!(chosen(&app.exchange(&chat, "Tell me a joke").await), [(CODER, &Value::Null)]);
    assert_eq!(app.send("PATCH", &chat, json!({ "model": "thinking" })).await.0, 200);
    app.model.will_reply([Reply::thought("It has to be short.").and(&Reply::text("Knock, knock."))]);
    let events = app.exchange(&chat, "Tell me a joke").await;
    assert_eq!((status(&events), chosen(&events)), ("completed", vec![(EYES, &Value::Null)]));
    assert!(app.model.turns().pop().unwrap().ends_with("<think>\n"), "it has time to think");
    let answer = &app.get(&chat).await["messages"][3]["content"];
    assert_eq!((&answer[0]["type"], &answer[1]["text"]), (&json!("thinking"), &json!("Knock, knock.")));

    // It is about the work, so somebody else may do it.
    app.model.too_large.lock().unwrap().push(EYES.into());
    let events = app.exchange(&chat, "Another one").await;
    let why = json!({ "model": EYES, "reason": "memory" });
    assert_eq!((status(&events), chosen(&events).pop().unwrap()), ("completed", (CODER, &why)));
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
    assert_eq!(model(json!({ "default_model": "thinking" })).await, "thinking");
    assert_eq!(model(json!({ "default_model": null })).await, "auto");
}
