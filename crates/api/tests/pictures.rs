//! Pictures that the user sends along with a message.

mod support;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde_json::{Value, json};
use support::{
    Setup, TestApp,
    cloud::Cloud,
    model::{EYES, Reply, SEEN},
    of_kind, status,
};

/// As much of a picture as Astor looks at.
const KITE: &[u8] = b"\x89PNG\r\n\x1a\na kite";

async fn upload(app: &TestApp, field: &str, name: &str, data: &[u8]) -> (u16, Value) {
    let head = format!("--part\r\ncontent-disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\n\r\n");
    let body = [head.as_bytes(), data, b"\r\n--part--"].concat();
    let sent = app.http.post(format!("{}/v1/files", app.url));
    let sent = sent.header("content-type", "multipart/form-data; boundary=part").body(body).send().await.unwrap();
    (sent.status().as_u16(), sent.json().await.unwrap())
}

async fn picture(app: &TestApp) -> Value {
    let (code, file) = upload(app, "file", "kite.png", KITE).await;
    assert_eq!(code, 201, "{file}");
    file["id"].clone()
}

/// Shows a picture and says something about it, or nothing at all.
async fn show(app: &TestApp, chat: &str, file: &Value, words: &str) -> (u16, Value) {
    let source = json!({ "type": "file", "file_id": file });
    let content = json!([{ "type": "image", "source": source }, { "type": "text", "text": words }]);
    app.send("POST", &format!("{chat}/messages"), json!({ "content": content })).await
}

async fn shown(app: &TestApp, chat: &str, file: &Value, words: &str) -> Vec<Value> {
    let (code, started) = show(app, chat, file, words).await;
    assert_eq!(code, 202, "{started}");
    app.follow(started["run_id"].as_str().unwrap(), 0).rest().await
}

fn phases(events: &[Value]) -> Vec<&str> {
    of_kind(events, "status").iter().map(|event| event["phase"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_file_is_sent_once_and_then_goes_by_its_id() {
    let app = TestApp::new().await;
    let (code, file) = upload(&app, "file", "kite.png", KITE).await;
    assert_eq!((code, &file["type"], &file["mime_type"]), (201, &json!("file"), &json!("image/png")));
    assert_eq!((&file["filename"], &file["size_bytes"]), (&json!("kite.png"), &json!(KITE.len())));
    let address = format!("/v1/files/{}", file["id"].as_str().unwrap());
    assert_eq!(app.get(&address).await, file);

    let content = app.http.get(format!("{}{address}/content", app.url)).send().await.unwrap();
    let headers = ["content-type", "x-content-type-options", "cache-control"].map(|name| &content.headers()[name]);
    assert_eq!(headers, ["image/png", "nosniff", "private, max-age=31536000, immutable"]);
    assert_eq!(content.bytes().await.unwrap(), KITE);

    for (field, data, problem) in [("file", &b"<svg/>"[..], "not_a_picture"), ("other", KITE, "file_missing")] {
        let (code, refused) = upload(&app, field, "kite.png", data).await;
        assert_eq!((code, &refused["error"]["code"]), (400, &json!(problem)));
    }
    assert_eq!(app.send("GET", "/v1/files/01890000-0000-7000-8000-000000000000", Value::Null).await.0, 404);
}

#[tokio::test]
async fn who_sees_gets_the_picture_and_who_does_not_is_told_what_is_in_it() {
    let app = TestApp::with(Setup { sees: true, ..Setup::default() }).await;
    assert_eq!(app.get("/v1/models/eyes").await["sees"], true);
    let kite = picture(&app).await;
    let there = json!([BASE64_STANDARD.encode(KITE)]);

    app.model.will_reply([Reply::text("A kite."), Reply::text("In red, yes."), Reply::text("You are welcome.")]);
    let chat = app.start(json!({ "mode": "ask", "model": EYES })).await;
    let events = shown(&app, &chat, &kite, "what is this?").await;
    assert_eq!((status(&events), phases(&events).contains(&"looking")), ("completed", false));
    assert_eq!(app.model.shown()[0], (EYES.to_owned(), there.clone()));
    let prompt = app.model.turns().pop().unwrap();
    assert!(prompt.contains("[img-0]") && prompt.contains("what is this?") && !prompt.contains(SEEN), "{prompt}");
    let saved = app.get(&chat).await["messages"][0]["content"][0].take();
    assert_eq!(saved, json!({ "type": "image", "source": { "type": "file", "file_id": kite } }), "and not all of it");

    // The coder cannot see it. The other one looks for it, once.
    app.send("PATCH", &chat, json!({ "model": "coder:latest" })).await;
    for (words, looks) in [("in which color?", true), ("thanks", false)] {
        let events = app.exchange(&chat, words).await;
        assert_eq!((status(&events), phases(&events).contains(&"looking")), ("completed", looks), "{words}");
        let prompt = app.model.turns().pop().unwrap();
        assert!(prompt.contains(SEEN) && !prompt.contains("[img-"), "{prompt}");
    }
    assert!(app.model.shown().iter().all(|(who, what)| (who.as_str(), what) == (EYES, &there)));
}

#[tokio::test]
async fn a_picture_that_nobody_here_can_see_is_not_made_up() {
    let app = TestApp::new().await;
    let chat = app.conversation("ask").await;
    let events = shown(&app, &chat, &picture(&app).await, "").await;
    assert_eq!((status(&events), app.model.shown().len()), ("completed", 0));
    assert!(app.model.turns()[0].contains("You cannot see it"), "a picture is a message, even without a word");
}

#[tokio::test]
async fn a_picture_belongs_to_the_conversation_that_it_was_sent_to() {
    let app = TestApp::new().await;
    let kite = picture(&app).await;
    let (one, another) = (app.conversation("ask").await, app.conversation("ask").await);
    shown(&app, &one, &kite, "look").await;
    let (code, refused) = show(&app, &another, &kite, "look").await;
    assert_eq!((code, &refused["error"]["code"]), (404, &json!("file_not_found")));
    assert_eq!(app.get(&another).await["messages"], json!([]), "nothing of it was kept");
    assert_eq!(app.send("DELETE", &one, Value::Null).await.0, 204);
    let address = format!("/v1/files/{}/content", kite.as_str().unwrap());
    assert_eq!(app.send("GET", &address, Value::Null).await.0, 404);
}

#[tokio::test]
async fn claude_sees_for_itself() {
    let (claude, url) = Cloud::anthropic().await;
    let app = TestApp::with(Setup { anthropic: Some(&url), sees: true, ..Setup::default() }).await;
    assert_eq!(app.get("/v1/models/anthropic/claude-test").await["sees"], true);
    claude.will_say("A kite.");
    let chat = app.start(json!({ "mode": "ask", "model": "anthropic/claude-test" })).await;
    assert_eq!(status(&shown(&app, &chat, &picture(&app).await, "what is this?").await), "completed");
    let data = BASE64_STANDARD.encode(KITE);
    let source = json!({ "type": "base64", "media_type": "image/png", "data": data });
    let content = claude.asked()[0]["messages"][0]["content"].take();
    assert!(content.as_array().unwrap().contains(&json!({ "type": "image", "source": source })), "{content}");
    assert_eq!(app.model.shown().len(), 0);
}

#[tokio::test]
async fn other_programs_can_send_pictures_too() {
    let app = TestApp::with(Setup { sees: true, ..Setup::default() }).await;
    let source = json!({ "type": "base64", "media_type": "image/png", "data": BASE64_STANDARD.encode(KITE) });
    let content = json!([{ "type": "image", "source": source }, { "type": "text", "text": "what is this?" }]);
    let ask = |model: &str| {
        let messages = json!([{ "role": "user", "content": content }]);
        json!({ "model": model, "max_tokens": 50, "messages": messages })
    };
    app.model.will_reply([Reply::text("A kite.")]);
    let (code, answer) = app.send("POST", "/v1/messages", ask(EYES)).await;
    assert_eq!((code, &answer["content"][0]["text"]), (200, &json!("A kite.")));
    assert_eq!(app.model.shown().len(), 1);
    let (code, refused) = app.send("POST", "/v1/messages", ask("coder")).await;
    assert_eq!((code, &refused["error"]["type"]), (400, &json!("invalid_request_error")));
}
