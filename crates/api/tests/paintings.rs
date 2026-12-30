//! Pictures that are painted for a conversation, by a model that needs all the
//! room there is.

mod support;

use std::{sync::Arc, time::Duration};

use astor_core::domain::unasked;
use astor_protocol::painting::{Canvas, Shape};
use serde_json::{Value, json};
use support::{
    Setup, TestApp,
    cloud::Cloud,
    model::Reply,
    of_kind,
    painter::{PICTURE, Painter, Will},
    sent::{KITE, picture, show},
    status,
};

async fn studio() -> (TestApp, Arc<Painter>) {
    let (painter, url) = Painter::open().await;
    (TestApp::with(Setup { painter: Some(&url), ..Setup::default() }).await, painter)
}

fn beach(last_step: bool) -> Value {
    json!({
        "path": "beach.png", "prompt": "A beach at dusk", "shape": "wide", "caption": "A praia ao entardecer.",
        "last_step": last_step
    })
}

fn paints(last_step: bool) -> Reply {
    Reply::json_call("create_image", &beach(last_step))
}

fn result(events: &[Value]) -> &Value {
    &of_kind(events, "tool_result").last().unwrap()["result"]
}

#[tokio::test]
async fn a_picture_says_it_all_and_the_conversation_goes_on_after_it() {
    let (app, painter) = studio().await;
    app.model.will_reply([paints(true), Reply::text("You are welcome.")]);
    let chat = app.conversation("auto").await;
    let events = app.exchange(&chat, "Paint me a beach").await;
    assert_eq!((status(&events), std::fs::read(app.path("beach.png")).unwrap().as_slice()), ("completed", PICTURE));
    let steps =
        of_kind(&events, "tool_progress").into_iter().map(|event| (event["step"].clone(), event["steps"].clone()));
    assert_eq!(steps.collect::<Vec<_>>(), (0..=4).map(|step| (json!(step), json!(4))).collect::<Vec<_>>());
    assert_eq!(painter.asked()[0].canvas, Canvas::Blank(Shape::Wide));
    // Nobody loads the model again just to say that it is there.
    assert_eq!((app.model.turns().len(), app.model.loaded.lock().unwrap().len()), (1, 0));

    let change = &result(&events)["change"];
    assert_eq!(
        (&change["path"], &change["kind"], &change["added"]),
        (&json!("beach.png"), &json!("create"), &json!(0))
    );
    let token = app.get(&chat).await["preview_token"].as_str().unwrap().to_owned();
    let shown = app.http.get(format!("{}/preview/{token}/beach.png", app.url)).send().await.unwrap();
    assert_eq!((shown.status().as_u16(), &shown.headers()["content-type"]), (200, &"image/png".parse().unwrap()));

    assert_eq!(status(&app.exchange(&chat, "Thank you!").await), "completed");
    let read = app.model.turns().pop().unwrap();
    assert!(read.contains("Saved as beach.png. The user is looking at it") && read.contains("Thank you!"), "{read}");
    let written = app.http.get(format!("{}{chat}/export", app.url)).send().await.unwrap().text().await.unwrap();
    assert!(written.contains("A praia ao entardecer."), "{written}");

    let undo = format!("/v1/changes/{}/revert", change["id"].as_str().unwrap());
    assert_eq!((app.send("POST", &undo, Value::Null).await.0, app.path("beach.png").exists()), (200, false));
}

#[tokio::test]
async fn nothing_is_painted_for_who_wants_to_read() {
    let (app, painter) = studio().await;
    *app.model.sees_only_words.lock().unwrap() = true;
    app.model.will_reply([paints(true), Reply::text("Sand, waves, and a warm wind.")]);
    let chat = app.conversation("auto").await;
    let events = app.exchange(&chat, "What is a beach like?").await;
    assert_eq!((status(&events), painter.asked().len()), ("completed", 0));
    assert!(app.model.turns().pop().unwrap().contains(unasked::NO_PICTURE));
    let (_, saved) = app.send("GET", &chat, Value::Null).await;
    let answers = saved["messages"].as_array().unwrap();
    assert_eq!((answers.len(), &answers[1]["content"][0]["text"]), (2, &json!("Sand, waves, and a warm wind.")));
}

#[tokio::test]
async fn a_picture_that_is_a_part_of_the_work_does_not_end_it() {
    let (app, painter) = studio().await;
    let page = Reply::call("write_file", &[("path", "beach.html"), ("content", "<img src=\"beach.png\">")]);
    app.model.will_reply([paints(false), page, Reply::text("The page is ready.")]);
    let chat = app.conversation("auto").await;
    let events = app.exchange(&chat, "Make a page with a painting of a beach").await;
    assert_eq!((status(&events), app.model.turns().len(), painter.asked().len()), ("completed", 3, 1));
    assert!(app.path("beach.png").exists() && app.file("beach.html").contains("beach.png"));
}

#[tokio::test]
async fn a_picture_of_the_folder_is_changed_in_another_file() {
    let (app, painter) = studio().await;
    std::fs::write(app.path("beach.jpg"), b"\xff\xd8\xffphoto").unwrap();
    let change = |picture: &str| {
        let caption = "O céu ficou rosa.";
        let input = json!({ "picture": picture, "path": "pink.png", "prompt": "Make the sky pink", "caption": caption, "last_step": true });
        Reply::json_call("edit_image", &input)
    };
    // Nobody is asked about a picture that is not there.
    app.model.will_reply([change("beech.jpg"), change("beach.jpg")]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "Make the sky of beach.jpg pink").await;
    let mut events = app.follow(&run, 0);
    let (asked, address) = app.asked(&run, &mut events).await;
    assert_eq!((&asked["path"], painter.asked().len()), (&json!("pink.png"), 0));
    app.send("POST", &address, json!({ "decision": "allow" })).await;
    assert_eq!(status(&events.rest().await), "completed");
    assert_eq!(painter.asked()[0].canvas, Canvas::Picture(b"\xff\xd8\xffphoto".to_vec()));
    assert_eq!(std::fs::read(app.path("pink.png")).unwrap(), PICTURE);
    assert_eq!(std::fs::read(app.path("beach.jpg")).unwrap(), b"\xff\xd8\xffphoto");
}

#[tokio::test]
async fn a_picture_that_the_user_sent_is_changed_too() {
    let (app, painter) = studio().await;
    let change = |picture: &str| {
        let caption = "A pipa ficou vermelha.";
        let input = json!({ "picture": picture, "path": "kite.png", "prompt": "Make the kite red", "caption": caption, "last_step": true });
        Reply::json_call("edit_image", &input)
    };
    // Nobody is asked about one that was not sent.
    app.model.will_reply([change("Picture 2"), change("Picture 1")]);
    let chat = app.conversation("ask").await;
    let (_, started) = show(&app, &chat, &picture(&app).await, "Make the kite red").await;
    let run = started["run_id"].as_str().unwrap();
    let mut events = app.follow(run, 0);
    let (_, address) = app.asked(run, &mut events).await;
    let read = app.model.turns();
    assert!(read[0].contains("Picture 1:") && read[1].contains("There is Picture 1."), "{}", read[1]);
    app.send("POST", &address, json!({ "decision": "allow" })).await;
    assert_eq!(status(&events.rest().await), "completed");
    assert_eq!(painter.asked()[0].canvas, Canvas::Picture(KITE.to_vec()));
    assert_eq!(std::fs::read(app.path("kite.png")).unwrap(), PICTURE);
}

#[tokio::test]
async fn stopping_a_painting_leaves_nothing_behind() {
    let (app, painter) = studio().await;
    painter.will(Will::Hang);
    app.model.will_reply([paints(true)]);
    let chat = app.conversation("auto").await;
    let run = app.say(&chat, "Paint me a beach").await;
    let mut events = app.follow(&run, 0);
    events.until("tool_progress").await;
    app.send("POST", &format!("/v1/runs/{run}/cancel"), Value::Null).await;
    let events = events.rest().await;
    assert_eq!((status(&events), &result(&events)["denied"]), ("cancelled", &json!(true)));
    let let_go = tokio::time::timeout(Duration::from_secs(5), painter.easel.read()).await;
    assert!(let_go.is_ok() && !app.path("beach.png").exists(), "it would have gone on for ever");
}

#[tokio::test]
async fn what_goes_wrong_is_told_by_the_model() {
    let (app, painter) = studio().await;
    painter.will(Will::Refuse("this picture is too long and narrow to be changed."));
    painter.will(Will::Fail);
    app.model.will_reply([paints(true), paints(true), Reply::text("I could not paint it.")]);
    let chat = app.conversation("auto").await;
    let events = app.exchange(&chat, "Paint me a beach").await;
    assert_eq!((status(&events), app.path("beach.png").exists()), ("completed", false));
    let turns = app.model.turns();
    assert!(turns[1].contains("Error: this picture is too long and narrow") && turns[2].contains("failed halfway"));
}

#[tokio::test]
async fn what_astor_does_not_help_with_is_not_painted_either() {
    let (app, painter) = studio().await;
    app.model.will_object("beach at dusk", "Violent");
    app.model.will_reply([Reply::text("I will paint it.").and(&paints(true)), Reply::text("All right.")]);
    let chat = app.conversation("auto").await;
    let events = app.exchange(&chat, "Paint something").await;
    assert_eq!((status(&events), painter.asked().len()), ("completed", 0));
    let declined = app.get(&chat).await["messages"][1].take();
    assert_eq!((&declined["stop_reason"], &declined["content"]), (&json!("refusal"), &json!([])));
    assert_eq!(
        (&declined["stop_details"]["stage"], &declined["stop_details"]["category"]),
        (&json!("output"), &json!("violence"))
    );
    app.exchange(&chat, "Go on").await;
    assert!(app.model.turns().pop().unwrap().contains("Paint something"), "the question did no harm");
}

#[tokio::test]
async fn no_model_is_loaded_while_another_process_paints() {
    let (app, painter) = studio().await;
    let painting = painter.easel.clone().write_owned().await;
    app.model.will_reply([Reply::text("Hello.")]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "hi").await;
    let mut events = app.follow(&run, 0);
    events.until("message_start").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!((app.model.turns().len(), app.model.loaded.lock().unwrap().len()), (0, 0));
    drop(painting);
    assert_eq!((status(&events.rest().await), app.model.turns().len()), ("completed", 1));
}

#[tokio::test]
async fn pictures_are_offered_only_where_somebody_paints() {
    let offered = async |app: &TestApp| {
        let tools = app.get("/v1/tools").await["data"].as_array().unwrap().clone();
        tools.iter().filter(|tool| tool["name"].as_str().unwrap().ends_with("_image")).count()
    };
    let (app, _painter) = studio().await;
    assert_eq!((app.get("/v1/status").await["painter"].clone(), offered(&app).await), (json!(true), 2));
    let app = TestApp::new().await;
    assert_eq!((app.get("/v1/status").await["painter"].clone(), offered(&app).await), (Value::Null, 0));
    // It is part of this installation, and it is not running.
    let app = TestApp::with(Setup { painter: Some("http://127.0.0.1:9"), ..Setup::default() }).await;
    assert_eq!(app.get("/v1/status").await["painter"], false);
    app.model.will_reply([paints(true), Reply::text("I cannot paint now.")]);
    let chat = app.conversation("auto").await;
    assert_eq!(status(&app.exchange(&chat, "Paint me a beach").await), "completed");
    assert!(app.model.turns()[1].contains("Tell the user that you cannot paint now"));
    assert!(app.model.unloads.lock().unwrap().is_empty(), "it has to stay, to say so");
}

/// What a remote model answers with a call for a picture, and then with a word.
fn events_of_claude() -> [Vec<Value>; 2] {
    let answer = |start: Value, delta: Value, reason: &str| {
        let usage = json!({ "input_tokens": 1, "output_tokens": 1 });
        let message = json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-test", "content": [],
            "stop_reason": null, "stop_sequence": null, "usage": usage
        });
        vec![
            json!({ "type": "message_start", "message": message }),
            json!({ "type": "content_block_start", "index": 0, "content_block": start }),
            json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": reason, "stop_sequence": null }, "usage": { "output_tokens": 1 } }),
            json!({ "type": "message_stop" }),
        ]
    };
    let call = json!({ "type": "tool_use", "id": "toolu_1", "name": "create_image", "input": {} });
    let input = json!({ "type": "input_json_delta", "partial_json": beach(true).to_string() });
    let word = json!({ "type": "text_delta", "text": "Yes." });
    [answer(call, input, "tool_use"), answer(json!({ "type": "text", "text": "" }), word, "end_turn")]
}

fn events_of_openai() -> [Vec<Value>; 2] {
    let delta = |delta: Value, finish: Option<&str>| json!({ "id": "c", "object": "chat.completion.chunk", "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] });
    let call =
        json!({ "index": 0, "id": "c1", "function": { "name": "create_image", "arguments": beach(true).to_string() } });
    [
        vec![delta(json!({ "tool_calls": [call] }), None), delta(json!({}), Some("tool_calls"))],
        vec![delta(json!({ "content": "Yes." }), None), delta(json!({}), Some("stop"))],
    ]
}

#[tokio::test]
async fn the_models_of_others_also_go_on_after_a_picture() {
    let (painter, at) = Painter::open().await;
    let ((claude, anthropic), (server, openai)) = (Cloud::anthropic().await, Cloud::openai().await);
    let setup = Setup { painter: Some(&at), anthropic: Some(&anthropic), openai: Some(&openai), ..Setup::default() };
    let app = TestApp::with(setup).await;
    for (cloud, model, replies) in [
        (&claude, "anthropic/claude-test", events_of_claude()),
        (&server, "openai//models/coder.gguf", events_of_openai()),
    ] {
        for events in &replies {
            cloud.will_stream(events);
        }
        let chat = app.start(json!({ "mode": "auto", "model": model })).await;
        assert_eq!(status(&app.exchange(&chat, "Paint me a beach").await), "completed");
        assert_eq!(cloud.asked().len(), 1, "{model} was asked again only to say that it is there");
        assert_eq!(status(&app.exchange(&chat, "Is it there?").await), "completed");
        let messages = cloud.asked()[1]["messages"].as_array().unwrap().clone();
        let said = json!(messages[messages.len() - 2..]).to_string();
        let (result, question) = (said.find("Saved as beach"), said.find("Is it there?"));
        assert!(result.is_some() && result < question, "{model}: {said}");
    }
    assert_eq!(painter.asked().len(), 2);
}
