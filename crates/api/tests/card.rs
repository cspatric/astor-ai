//! The graphics card, which a model and a voice both want.

mod support;

use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::{RawQuery, State},
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};
use support::{
    Setup, TestApp,
    model::{EYES, EYES_CLOSED, Reply},
    sent::{picture, shown},
    serve, status,
};

/// The speech service, with a card of 6 GB.
#[derive(Default)]
struct Speech {
    /// Whether the voice is on the card.
    is_in: Mutex<bool>,
    asked: Mutex<Vec<&'static str>>,
}

impl Speech {
    async fn start() -> (Arc<Self>, String) {
        let speech = Arc::new(Self::default());
        let routes = Router::new()
            .route("/health", get(async || StatusCode::OK))
            .route("/card", get(card))
            .route("/place", post(place))
            .route("/speech", post(speak))
            .with_state(speech.clone());
        (speech, serve(routes).await)
    }

    /// What it was asked for since the last time.
    fn asked(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

async fn card(State(speech): State<Arc<Speech>>) -> Json<Value> {
    let voice = *speech.is_in.lock().unwrap();
    Json(json!({ "name": "A card", "total": 6_000_000_000_u64, "free": 500_000_000, "load": 7, "voice": voice }))
}

async fn place(State(speech): State<Arc<Speech>>, RawQuery(chosen): RawQuery) -> StatusCode {
    assert_eq!(chosen.as_deref(), Some("voices=&linger=60"));
    speech.asked.lock().unwrap().push("a place");
    *speech.is_in.lock().unwrap() = true;
    StatusCode::NO_CONTENT
}

async fn speak(State(speech): State<Arc<Speech>>) -> &'static str {
    speech.asked.lock().unwrap().push("to speak");
    "sound"
}

async fn start() -> (TestApp, Arc<Speech>, String) {
    let (speech, address) = Speech::start().await;
    let app = TestApp::with(Setup { sees: true, speech: Some(&address), ..Setup::default() }).await;
    let chat = app.start(json!({ "model": EYES, "mode": "ask" })).await;
    (app, speech, chat)
}

/// Says something, and waits for the answer.
async fn talk(app: &TestApp, chat: &str, spoken: bool) {
    app.model.will_reply([Reply::text("Hi.")]);
    let content = json!([{ "type": "text", "text": "hello" }]);
    let run = app.run(&format!("{chat}/messages"), json!({ "content": content, "spoken": spoken })).await;
    let events = app.follow(&run, 0).rest().await;
    assert_eq!(status(&events), "completed", "{events:?}");
}

#[tokio::test]
async fn the_voice_gets_its_place_before_a_model_that_is_too_large() {
    let (app, speech, _) = start().await;
    let chat = app.conversation("ask").await;
    talk(&app, &chat, false).await;
    assert_eq!((app.model.placed().len(), speech.asked()), (0, vec!["a place"]));
    talk(&app, &chat, false).await;
    assert_eq!(speech.asked(), [""; 0], "with the model in, nobody asks again");
}

#[tokio::test]
async fn a_model_that_just_fits_has_the_card_for_itself() {
    let (app, speech, chat) = start().await;
    talk(&app, &chat, false).await;
    // Every layer, and the last one, which makes words of what comes out of them.
    assert_eq!(app.model.placed(), [(EYES_CLOSED.to_owned(), json!(33))]);
    assert_eq!(speech.asked(), [""; 0]);
    talk(&app, &chat, false).await;
    assert_eq!(app.model.placed().len(), 1, "it is left where it is");
}

#[tokio::test]
async fn a_model_that_does_not_fit_after_all_makes_room_for_the_voice() {
    let (app, speech, chat) = start().await;
    *app.model.is_tight.lock().unwrap() = true;
    talk(&app, &chat, false).await;
    assert_eq!((app.model.placed().len(), speech.asked()), (1, vec!["a place"]));

    app.model.loaded.lock().unwrap().clear();
    *speech.is_in.lock().unwrap() = false;
    talk(&app, &chat, false).await;
    assert_eq!(app.model.placed().len(), 1, "it is not tried again right away");
}

#[tokio::test]
async fn a_spoken_conversation_keeps_a_place_for_the_voice() {
    let (app, speech, chat) = start().await;
    talk(&app, &chat, true).await;
    assert_eq!((app.model.placed().len(), speech.asked()), (0, vec!["a place"]));
}

#[tokio::test]
async fn a_model_gives_the_card_back_when_somebody_starts_to_talk() {
    let (app, speech, chat) = start().await;
    talk(&app, &chat, false).await;
    talk(&app, &chat, true).await;
    assert_eq!((app.model.placed().len(), speech.asked()), (1, vec!["a place"]));
}

#[tokio::test]
async fn a_model_leaves_when_its_answer_is_read_aloud() {
    let (app, speech, chat) = start().await;
    talk(&app, &chat, false).await;
    let line = json!({ "input": "Hi." });
    assert_eq!(app.send("POST", "/v1/audio/speech", line.clone()).await.0, 200);
    assert_eq!((app.model.loaded.lock().unwrap().len(), speech.asked()), (0, vec!["to speak"]));

    // This time the voice is in first, and there is room for both.
    talk(&app, &chat, true).await;
    assert_eq!(app.send("POST", "/v1/audio/speech", line).await.0, 200);
    assert_eq!(app.model.loaded.lock().unwrap().as_slice(), [EYES_CLOSED]);
}

#[tokio::test]
async fn a_model_only_opens_its_eyes_when_there_is_something_to_see() {
    let (app, _, chat) = start().await;
    let loaded = || app.model.loaded.lock().unwrap().clone();
    talk(&app, &chat, false).await;
    assert_eq!(loaded(), [EYES_CLOSED]);
    assert_eq!(*app.model.named.lock().unwrap(), [(EYES_CLOSED.to_owned(), "02d4.gguf".to_owned())]);
    let models = app.get("/v1/models").await;
    let ids: Vec<_> = models["data"].as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["coder:latest", EYES], "nobody has to know");

    let kite = picture(&app).await;
    assert_eq!(status(&shown(&app, &chat, &kite, "what is this?").await), "completed");
    assert_eq!(loaded(), [EYES]);
    assert_eq!(app.model.placed().len(), 1, "they would find no place on the card beside all the rest");
    // What was said without pictures does not make it leave and come back.
    let other = app.start(json!({ "model": EYES })).await;
    talk(&app, &other, false).await;
    assert_eq!(loaded(), [EYES]);

    assert_eq!(app.send("POST", "/v1/models/unload", json!({ "model": EYES })).await.0, 204);
    assert_eq!(loaded(), Vec::<String>::new());
    talk(&app, &other, false).await;
    assert_eq!(app.send("POST", "/v1/models/unload", json!({ "model": EYES })).await.0, 204);
    assert!(loaded().is_empty(), "by either of its names");
}

#[tokio::test]
async fn a_name_that_astor_gave_goes_away_with_the_model() {
    let (app, _, chat) = start().await;
    *app.model.named.lock().unwrap() = vec![(EYES_CLOSED.to_owned(), "an older file.gguf".to_owned())];
    talk(&app, &chat, false).await;
    assert_eq!(app.model.named.lock().unwrap()[0].1, "02d4.gguf", "the model is not what it was");
    app.model.removed.lock().unwrap().push(EYES);
    assert_eq!(app.get("/v1/models").await["data"].as_array().unwrap().len(), 1);
    assert!(app.model.named.lock().unwrap().is_empty(), "or its file would still take room on the disk");
}

#[tokio::test]
async fn what_is_left_of_this_computer_can_be_seen() {
    let (app, _, chat) = start().await;
    talk(&app, &chat, false).await;
    let left = app.get("/v1/system/resources").await;
    assert_eq!(left["memory"], json!({ "total": 64_000_000_000_u64, "available": 48_000_000_000_u64 }));
    assert_eq!((&left["card"]["name"], &left["card"]["load"]), (&json!("A card"), &json!(7)));
    assert_eq!((&left["loaded"][0]["name"], left["loaded"].as_array().unwrap().len()), (&json!(EYES), 1));

    let alone = TestApp::new().await;
    assert_eq!(alone.get("/v1/system/resources").await["card"], Value::Null);
}
