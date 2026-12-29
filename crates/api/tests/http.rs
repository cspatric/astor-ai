//! The API as other programs see it.

mod support;

use serde_json::{Value, json};
use support::{Setup, TestApp, eventually, model::Reply, status};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};

#[tokio::test]
async fn other_websites_cannot_use_the_api() {
    let app = TestApp::new().await;
    let request = app.http.post(format!("{}/v1/conversations", app.url)).json(&json!({}));
    let hostile = request.try_clone().unwrap().header("origin", "https://evil.example").send().await.unwrap();
    assert_eq!(hostile.status(), 403);
    let ours = request.header("origin", &app.url).send().await.unwrap();
    assert_eq!(ours.status(), 201);
    for path in ["/v1/settings", "/v1/events"] {
        let rebound = app.http.get(format!("{}{path}", app.url)).header("host", "evil.example").send().await.unwrap();
        assert_eq!(rebound.status(), 403, "{path}");
    }
}

#[tokio::test]
async fn conversations_can_be_listed_searched_changed_and_deleted() {
    let app = TestApp::new().await;
    app.model.will_reply([Reply::text("The façade is naïve")]);
    let first = app.conversation("ask").await;
    app.exchange(&first, "Explain 100% of the crème brûlée").await;
    let second = app.conversation("ask").await;

    let found = async |query: &str| {
        let list = app.get(&format!("/v1/conversations{query}")).await;
        let path = |c: &Value| format!("/v1/conversations/{}", c["id"].as_str().unwrap());
        list.as_array().unwrap().iter().map(path).collect::<Vec<_>>()
    };
    assert_eq!(found("").await, [second.clone(), first.clone()]);
    for query in ["facade", "100%25", "CRÈME", "brulee"] {
        assert_eq!(found(&format!("?query={query}")).await, std::slice::from_ref(&first), "{query}");
    }
    assert_eq!(found("?query=missing").await, [""; 0]);

    let changed = app.send("PATCH", &first, json!({ "title": "  My title ", "pinned": true, "mode": "auto" })).await.1;
    assert_eq!(
        [&changed["title"], &changed["pinned"], &changed["mode"]],
        [&json!("My title"), &json!(true), &json!("auto")]
    );
    assert_eq!(found("").await[0], first, "what is pinned comes first");
    for wrong in [json!({ "title": " " }), json!({ "workspace": "/etc" }), json!({ "mode": "anything" })] {
        assert_eq!(app.send("PATCH", &first, wrong).await.0, 400);
    }

    let markdown = app.get(&format!("{first}/export")).await;
    let expected = "## User\n\nExplain 100% of the crème brûlée\n\n## Astor\n\nThe façade";
    assert!(markdown.as_str().unwrap().contains(expected), "{markdown}");
    assert_eq!(app.send("DELETE", &first, Value::Null).await.0, 204);
    assert_eq!(app.send("GET", &first, Value::Null).await.0, 404);
}

#[tokio::test]
async fn deleting_a_conversation_stops_its_answer() {
    let app = TestApp::new().await;
    app.model.will_reply([Reply::text(&"words ".repeat(400)).slow()]);
    let chat = app.conversation("ask").await;
    let run = app.say(&chat, "talk a lot").await;
    app.follow(&run, 0).until("content_block_delta").await;
    assert_eq!(app.send("DELETE", &chat, Value::Null).await.0, 204);
    let started = std::time::Instant::now();
    let next = app.conversation("ask").await;
    assert_eq!(status(&app.exchange(&next, "hi").await), "completed");
    assert!(started.elapsed().as_secs() < 5, "the model was still busy with the other one");
}

#[tokio::test]
async fn settings_reach_the_model() {
    let app = TestApp::new().await;
    let settings = json!({ "user_name": "Ana", "custom_instructions": "Use tabs.", "default_mode": "accept_edits" });
    assert_eq!(app.send("PUT", "/v1/settings", settings).await.0, 200);
    let chat = app.start(json!({})).await;
    assert_eq!(app.get(&chat).await["mode"], "accept_edits");
    app.exchange(&chat, "hi").await;
    assert!(app.model.turns()[0].contains("take priority:\nUse tabs."));
}

#[tokio::test]
async fn the_context_window_can_be_changed() {
    let app = TestApp::new().await;
    let sizes = async || {
        let models = app.get("/v1/models").await;
        ["context_window", "default_context_window", "max_context_window"]
            .map(|key| models["data"][0][key].as_u64().unwrap())
    };
    assert_eq!(sizes().await, [32_768, 32_768, 262_144]);
    for (chosen, used) in [(8192, 8192), (1_000_000, 262_144)] {
        let settings = json!({ "context_windows": { "coder:latest": chosen }, "default_effort": "low" });
        assert_eq!(app.send("PUT", "/v1/settings", settings).await.0, 200);
        assert_eq!(sizes().await[0], used);
        let chat = app.start(json!({})).await;
        assert_eq!(app.get(&chat).await["effort"], "low");
        app.exchange(&chat, "hi").await;
        assert_eq!(*app.model.context.lock().unwrap(), used);
    }
    let small = json!({ "context_windows": { "coder:latest": 100 } });
    for wrong in [small, json!({ "summarize_at": 99 }), json!({ "default_effort": "x" })] {
        assert_eq!(app.send("PUT", "/v1/settings", wrong).await.0, 400);
    }
}

#[tokio::test]
async fn attachments_and_oversized_messages() {
    let app = TestApp::new().await;
    let chat = app.conversation("ask").await;
    let messages = format!("{chat}/messages");
    let attached = json!({ "type": "attachment", "name": "a.py", "text": "x = 1" });
    let run = app.run(&messages, json!({ "content": [attached, { "type": "text", "text": "look" }] })).await;
    app.follow(&run, 0).rest().await;
    assert!(app.model.turns()[0].contains("<attachment name=\"a.py\">\nx = 1\n</attachment>\n\nlook"));
    let send = async |text: &str| {
        let (code, body) = app.send("POST", &messages, json!({ "content": [{ "type": "text", "text": text }] })).await;
        (code, body["error"]["code"].as_str().unwrap().to_owned())
    };
    assert_eq!(send(&"word ".repeat(30_000)).await, (413, "message_too_long".to_owned()));
    assert_eq!(send("  ").await, (400, "message_empty".to_owned()));
}

#[tokio::test]
async fn previews_need_the_token_and_run_isolated() {
    let app = TestApp::new().await;
    std::fs::create_dir(app.path("site")).unwrap();
    std::fs::write(app.path("site/index.html"), "<h1>hi</h1>").unwrap();
    let chat = app.conversation("ask").await;
    let token = app.get(&chat).await["preview_token"].as_str().unwrap().to_owned();
    let url = format!("{}/preview/{token}/site/index.html", app.url);
    let page = app.http.get(&url).send().await.unwrap();
    assert_eq!(page.headers()["content-type"], "text/html; charset=utf-8");
    assert!(page.headers()["content-security-policy"].to_str().unwrap().starts_with("sandbox allow-scripts"));
    assert_eq!(page.text().await.unwrap(), "<h1>hi</h1>");
    let guess = url.replace(&token, "00000000-0000-4000-8000-000000000000");
    assert_eq!(app.http.get(guess).send().await.unwrap().status(), 404);

    // A page that gives its address away does not give the folder away with it.
    std::fs::write(app.path(".env"), "SECRET=1").unwrap();
    std::fs::create_dir(app.path("site/.git")).unwrap();
    std::fs::write(app.path("site/.git/config"), "[core]").unwrap();
    for hidden in [".env", "site/.git/config", "site/%2e%2e/.env"] {
        let hidden = url.replace("site/index.html", hidden);
        assert_eq!(app.http.get(&hidden).send().await.unwrap().status(), 404, "{hidden}");
    }
    for (name, value) in [("sec-fetch-dest", "empty"), ("host", "evil.example")] {
        let refused = app.http.get(&url).header(name, value).send().await.unwrap();
        assert_eq!(refused.status(), 403, "{name}");
    }
}

#[tokio::test]
async fn a_page_beside_its_conversation_has_company() {
    let app = TestApp::new().await;
    std::fs::write(app.path("index.html"), "<!doctype html><h1>hi</h1>").unwrap();
    std::fs::write(app.path("style.css"), "h1 { color: teal }").unwrap();
    let chat = app.conversation("ask").await;
    let token = app.get(&chat).await["preview_token"].as_str().unwrap().to_owned();
    let get = async |path: &str| app.http.get(format!("{}/preview/{path}", app.url)).send().await.unwrap();
    let page = get(&format!("{token}/index.html?beside=true")).await.text().await.unwrap();
    assert!(page.starts_with("<!doctype html><script>") && page.ends_with("</script><h1>hi</h1>"), "{page}");
    assert_eq!(get(&format!("{token}/style.css?beside=true")).await.text().await.unwrap(), "h1 { color: teal }");

    // What is not in a file yet goes to a page as isolated as the others.
    let stage = get("stage").await;
    assert!(stage.headers()["content-security-policy"].to_str().unwrap().starts_with("sandbox allow-scripts"));
    assert!(stage.text().await.unwrap().contains("document.write"));
}

#[tokio::test]
async fn a_file_can_be_read_beside_its_conversation() {
    let app = TestApp::new().await;
    std::fs::write(app.path("notes.md"), "# Coração").unwrap();
    std::fs::write(app.path("photo.png"), b"\x89PNG\0\0").unwrap();
    std::fs::write(app.path("long.txt"), "é".repeat(300_000)).unwrap();
    let chat = app.conversation("ask").await;
    let read = async |path: &str| app.get(&format!("{chat}/file?path={path}")).await;
    let notes = json!({ "path": "notes.md", "text": "# Coração", "truncated": false, "binary": false });
    assert_eq!(read("notes.md").await, notes);
    assert_eq!(read("photo.png").await["binary"], true);
    let long = read("long.txt").await;
    assert_eq!((long["truncated"].as_bool(), long["text"].as_str().unwrap().len()), (Some(true), 512 * 1024));
    for (path, refusal) in [("gone.txt", 404), ("../outside.txt", 400)] {
        let (code, _) = app.send("GET", &format!("{chat}/file?path={path}"), json!(null)).await;
        assert_eq!(code, refusal, "{path}");
    }
}

#[tokio::test]
async fn speaks_the_messages_api() {
    let app = TestApp::with(Setup { worker: false, ..Setup::default() }).await;
    let tool = json!({ "name": "weather", "description": "d", "input_schema": {
        "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] } });
    let body = json!({
        "model": "coder", "max_tokens": 100, "system": [{ "type": "text", "text": "Sys" }], "tools": [tool],
        "messages": [
            { "role": "user", "content": "how is it outside?" },
            { "role": "assistant",
              "content": [{ "type": "tool_use", "id": "t1", "name": "weather", "input": { "city": "Oslo" } }] },
            { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": [{ "type": "text", "text": "sun" }] }] }
        ]
    });
    app.model.will_reply([Reply::call("weather", &[("city", "Rome")])]);
    let (code, reply) = app.send("POST", "/v1/messages", body.clone()).await;
    assert_eq!(code, 200, "{reply}");
    assert_eq!([&reply["type"], &reply["role"], &reply["stop_reason"]], ["message", "assistant", "tool_use"]);
    assert_eq!(reply["content"][0]["input"], json!({ "city": "Rome" }));
    let prompt = app.model.turns().pop().unwrap();
    assert!(prompt.contains("system\nSys\n\n# Tools") && prompt.contains("<tool_response>\nsun\n</tool_response>"));

    app.model.will_reply([Reply::text("It is sunny.")]);
    let mut streaming = body;
    streaming["stream"] = json!(true);
    let raw = app.send("POST", "/v1/messages", streaming).await.1;
    let kinds: Vec<_> = raw.as_str().unwrap().lines().filter_map(|line| line.strip_prefix("event: ")).collect();
    assert_eq!(kinds.first(), Some(&"message_start"));
    assert_eq!(kinds[kinds.len() - 3..], ["content_block_stop", "message_delta", "message_stop"]);
    assert!(raw.as_str().unwrap().contains(r#""stop_reason":"end_turn""#));

    let ask = |model: &str, content: Value| json!({ "model": model, "max_tokens": 1, "messages": [{ "role": "user", "content": content }] });
    assert_eq!(app.send("POST", "/v1/messages", ask("coder", json!([{ "type": "image" }]))).await.0, 400);
    assert_eq!(app.send("POST", "/v1/messages", ask("nothing", json!("a"))).await.0, 404);
}

#[tokio::test]
async fn a_long_answer_does_not_hold_the_shutdown() {
    for stream in [true, false] {
        let app = TestApp::with(Setup { worker: false, ..Setup::default() }).await;
        app.model.will_reply([Reply::text(&"words ".repeat(900)).slow()]);
        let messages = json!([{ "role": "user", "content": "talk a lot" }]);
        let body = json!({ "model": "coder", "max_tokens": 9000, "stream": stream, "messages": messages });
        let started = std::time::Instant::now();
        let (answer, ()) = tokio::join!(app.send("POST", "/v1/messages", body), async {
            eventually(async || (!app.model.turns().is_empty()).then_some(())).await;
            app.closing.cancel();
        });
        // Half of an answer must not look like all of it.
        assert_eq!(answer.0, if stream { 200 } else { 502 });
        assert!(answer.1.to_string().contains("answer_incomplete"), "{}", answer.1);
        assert!(started.elapsed().as_secs() < 5, "it wrote to the end");
    }
}

#[tokio::test]
async fn folders_and_files_can_be_looked_up() {
    let app = TestApp::new().await;
    std::fs::create_dir(app.path("project")).unwrap();
    std::fs::write(app.path("project/Cargo.toml"), "").unwrap();
    let folder = &app.get("/v1/workspaces").await["folders"][0];
    assert_eq!((&folder["name"], &folder["is_project"]), (&json!("project"), &json!(true)));
    assert_eq!(app.get("/v1/workspaces/files?workspace=project&query=car").await, json!(["Cargo.toml"]));
}

#[tokio::test]
async fn status_health_and_metrics_are_reported() {
    let app = TestApp::new().await;
    let status = app.get("/v1/status").await;
    for part in ["ollama", "runner", "database", "worker"] {
        assert_eq!(status[part], true, "{part}");
    }
    assert_eq!(status["speech"], false);
    for path in ["/health/live", "/health/ready"] {
        // Whoever checks the health of a container calls it by any name.
        let answer = app.http.get(format!("{}{path}", app.url)).header("host", "api:8780").send().await.unwrap();
        assert_eq!(answer.status(), 200, "{path}");
    }
    let metrics = app.get("/metrics").await;
    assert!(metrics.as_str().unwrap().contains("\nastor_jobs{state=\"dead\"} 0\n"), "{metrics}");
}

#[tokio::test]
async fn pages_hear_about_what_changes_elsewhere() {
    let app = TestApp::new().await;
    let mut feed = app.events("/v1/events");
    feed.open().await;
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "hi").await;
    let id = chat.rsplit('/').next().unwrap();
    assert_eq!(feed.until("conversation").await["id"], id);
    eventually(async || (app.get(&chat).await["title"] == "A better title").then_some(())).await;
}

#[tokio::test]
async fn mistakes_have_one_shape_and_every_answer_an_id() {
    let app = TestApp::new().await;
    let chat = app.conversation("ask").await;
    for (method, path, body, code) in [
        ("GET", "/v1/nothing", Value::Null, 404),
        ("PUT", "/v1/conversations", Value::Null, 405),
        ("GET", "/v1/conversations/not-an-id", Value::Null, 400),
        ("POST", &format!("{chat}/messages"), json!({ "content": "text" }), 400),
        ("GET", "/v1/conversations/00000000-0000-4000-8000-000000000000", Value::Null, 404),
    ] {
        let (status, answer) = app.send(method, path, body).await;
        assert_eq!((status, &answer["type"]), (code, &json!("error")), "{method} {path}: {answer}");
        for part in ["type", "code", "message"] {
            assert!(answer["error"][part].is_string(), "{method} {path}: {answer}");
        }
    }
    let answer = app.http.get(format!("{}/v1/status", app.url)).send().await.unwrap();
    assert!(answer.headers()["request-id"].to_str().unwrap().starts_with("req_"));
    let nothing = app.http.get(format!("{}/v1/nothing", app.url)).header("request-id", "mine").send().await.unwrap();
    assert_eq!(nothing.headers()["request-id"], "mine");
    assert_eq!(nothing.json::<Value>().await.unwrap()["request_id"], "mine");
}

#[tokio::test]
async fn mistakes_are_told_apart() {
    const NOBODY: &str = "00000000-0000-4000-8000-000000000000";
    let app = TestApp::new().await;
    let (chat, other) = (app.conversation("ask").await, app.conversation("ask").await);
    let over = app.say(&other, "hi").await;
    app.follow(&over, 0).rest().await;
    let message = app.get(&other).await["messages"][0]["id"].take();
    app.model.will_reply([Reply::call("write_file", &[("path", "new.md"), ("content", "x")])]);
    let run = app.say(&chat, "write it").await;
    let (_, answer) = app.asked(&run, &mut app.follow(&run, 0)).await;

    let allow = json!({ "decision": "allow" });
    for (method, path, body, code, name) in [
        ("POST", format!("/v1/runs/{NOBODY}/approvals/1"), &allow, 404, "run_not_found"),
        ("POST", format!("/v1/runs/{over}/approvals/1"), &allow, 409, "run_over"),
        ("POST", format!("/v1/runs/{run}/approvals/1"), &allow, 404, "approval_not_found"),
        ("PATCH", other.clone(), &json!({ "active_leaf_id": NOBODY }), 404, "message_not_found"),
        ("PATCH", chat.clone(), &json!({ "active_leaf_id": message }), 409, "conversation_busy"),
        ("GET", format!("/v1/conversations/{NOBODY}/changes"), &Value::Null, 404, "conversation_not_found"),
    ] {
        let (status, answer) = app.send(method, &path, body.clone()).await;
        assert_eq!((status, &answer["error"]["code"]), (code, &json!(name)), "{method} {path}");
    }
    assert_eq!(app.send("POST", &answer, json!({ "decision": "deny" })).await.0, 204);
    app.follow(&run, 0).rest().await;
    let (status, refused) = app.send("PATCH", &chat, json!({ "active_leaf_id": message })).await;
    assert_eq!((status, &refused["error"]["code"]), (404, &json!("message_not_found")), "it is of another one");
}

#[tokio::test]
async fn a_search_goes_on_and_says_what_is_running() {
    let app = TestApp::new().await;
    app.model.will_reply([Reply::text(&"words ".repeat(2000)).slow()]);
    let chat = app.conversation("ask").await;
    app.say(&chat, "needle").await;
    let copies =
        "insert into conversations (id, title, search_title, model, workspace, mode, preview_token, updated_at)
        select gen_random_uuid(), 'needle', 'needle', 'm', '/', 'ask', gen_random_uuid(), now() - interval '1 day'
        from generate_series(1, 50)";
    app.database.run(copies).await;
    let first = app.get("/v1/conversations?query=needle").await;
    let rest = app.get("/v1/conversations?query=needle&offset=50").await;
    let ids = |page: &Value| page.as_array().unwrap().iter().map(|c| c["id"].to_string()).collect::<Vec<_>>();
    assert_eq!((ids(&first).len(), ids(&rest).len()), (50, 1));
    assert!(!ids(&first).contains(&ids(&rest)[0]));
    assert!(chat.ends_with(first[0]["id"].as_str().unwrap()) && first[0]["running"] == true);
}

#[tokio::test]
async fn text_that_no_database_takes_is_no_problem() {
    let app = TestApp::new().await;
    let chat = app.conversation("ask").await;
    assert_eq!(app.send("PATCH", &chat, json!({ "title": "a\0b" })).await.1["title"], "ab");
    assert_eq!(app.get("/v1/conversations?query=a%00b").await.as_array().unwrap().len(), 1);
    assert_eq!(app.send("PUT", "/v1/settings", json!({ "user_name": "A\0na" })).await.1["user_name"], "Ana");
    let (code, memory) = app.send("POST", "/v1/memories", json!({ "text": "Uses\0 Linux", "kind": "setup" })).await;
    assert_eq!((code, &memory["text"]), (201, &json!("Uses Linux")));
    let sent = app.run(&format!("{chat}/messages"), json!({ "content": [{ "type": "text", "text": "h\0i" }] })).await;
    assert_eq!(status(&app.follow(&sent, 0).rest().await), "completed");
}

/// Answers one request with this, and gives back what was asked. Whatever comes
/// after an answer that changes protocols is echoed.
async fn answer_once(response: &'static str) -> (String, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let request = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = vec![0; 16_384];
        let size = socket.read(&mut buffer).await.unwrap();
        socket.write_all(response.as_bytes()).await.unwrap();
        if response.contains(" 101 ") {
            let (mut from, mut to) = socket.split();
            tokio::io::copy(&mut from, &mut to).await.unwrap();
        }
        String::from_utf8_lossy(&buffer[..size]).into_owned()
    });
    (address, request)
}

#[tokio::test]
async fn answers_are_spoken_in_the_chosen_voices() {
    let (address, request) =
        answer_once("HTTP/1.1 200 OK\r\nvoice: spare\r\ncontent-language: en\r\ncontent-length: 5\r\n\r\nsound").await;
    let app = TestApp::with(Setup { speech: Some(&address), ..Setup::default() }).await;
    assert_eq!(
        app.send("PUT", "/v1/settings", json!({ "voices": { "en": "engine/voice", "pt": "engine/voz" } })).await.0,
        200
    );
    let speech = format!("{}/v1/audio/speech", app.url);
    let answer = app.http.post(speech).json(&json!({ "input": "Hi.", "before": "How are you?" })).send().await.unwrap();
    // Somebody else spoke, and the page can say so.
    let header = |name: &str| answer.headers()[name].to_str().unwrap().to_owned();
    assert_eq!(
        (answer.status().as_u16(), header("voice"), header("content-language")),
        (200, "spare".into(), "en".into())
    );
    assert_eq!(header("content-type"), "audio/pcm");
    assert_eq!(answer.text().await.unwrap(), "sound");
    let request = request.await.unwrap();
    let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body, json!({ "input": "Hi.", "before": "How are you?", "voices": ["engine/voice", "engine/voz"] }));

    let silent = TestApp::new().await;
    assert_eq!(silent.send("POST", "/v1/audio/speech", json!({ "input": "Hi." })).await.0, 503);
}

#[tokio::test]
async fn failures_of_the_speech_service_are_told_apart() {
    for (response, status, code, message) in [
        ("HTTP/1.1 400 Bad Request\r\ncontent-length: 8\r\n\r\nToo long", 400, "invalid_request", "Too long"),
        (
            "HTTP/1.1 500 Internal Server Error\r\ncontent-length: 4\r\n\r\noops",
            502,
            "speech_failed",
            "The speech service could not do this.",
        ),
    ] {
        let (address, _) = answer_once(response).await;
        let app = TestApp::with(Setup { speech: Some(&address), ..Setup::default() }).await;
        let (code_given, body) = app.send("POST", "/v1/audio/speech", json!({ "input": "Hi." })).await;
        assert_eq!((code_given, &body["error"]["code"]), (status, &json!(code)));
        assert_eq!(body["error"]["message"], message);
    }
}

#[tokio::test]
async fn the_voice_gets_its_place_on_the_card_before_the_model() {
    let (address, request) = answer_once("HTTP/1.1 204 No Content\r\n\r\n").await;
    let app = TestApp::with(Setup { speech: Some(&address), ..Setup::default() }).await;
    let chat = app.conversation("ask").await;
    app.exchange(&chat, "Hi.").await;
    assert!(request.await.unwrap().starts_with("POST /place?voices=&linger=60 "));
    // With the model in, nobody asks again: this address does not answer any more.
    app.model.will_reply([Reply::text("Still here.")]);
    app.exchange(&chat, "Are you there?").await;
}

#[tokio::test]
async fn freeing_the_graphics_card_frees_the_voice_too() {
    let (address, request) = answer_once("HTTP/1.1 204 No Content\r\n\r\n").await;
    let app = TestApp::with(Setup { speech: Some(&address), ..Setup::default() }).await;
    assert_eq!(app.send("POST", "/v1/models/unload", json!({ "model": "coder:latest" })).await.0, 204);
    assert!(request.await.unwrap().starts_with("POST /rest "));
}

#[tokio::test]
async fn a_conversation_by_voice_goes_through_unless_another_website_asks() {
    let (address, request) = answer_once(
        "HTTP/1.1 101 Switching Protocols\r\nconnection: upgrade\r\nupgrade: websocket\r\nsec-websocket-accept: yes\r\n\r\n",
    )
    .await;
    let app = TestApp::with(Setup { speech: Some(&address), ..Setup::default() }).await;
    let host = app.url.strip_prefix("http://").unwrap();
    let ask = async |origin: &str| {
        let mut socket = TcpStream::connect(host).await.unwrap();
        let head = format!(
            "GET /v1/audio/listen?language=pt-BR HTTP/1.1\r\nhost: {host}\r\norigin: {origin}\r\n\
             connection: Upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\nsec-websocket-key: abc\r\n\r\n"
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        let mut answer = vec![0; 4096];
        let size = socket.read(&mut answer).await.unwrap();
        (socket, String::from_utf8_lossy(&answer[..size]).into_owned())
    };
    let (_, refused) = ask("https://evil.example").await;
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");

    let (mut socket, accepted) = ask(&app.url).await;
    assert!(accepted.starts_with("HTTP/1.1 101") && accepted.contains("sec-websocket-accept: yes"), "{accepted}");
    socket.write_all(b"microphone").await.unwrap();
    let mut echo = [0; 10];
    socket.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"microphone");
    drop(socket);
    let request = request.await.unwrap();
    assert!(request.starts_with("GET /listen?language=pt-BR&voices=&linger=60 "), "{request}");
    assert!(request.contains("sec-websocket-key: abc"));
}

#[tokio::test]
async fn the_user_chooses_who_understands_speech() {
    let (address, request) = answer_once("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n[]").await;
    let app = TestApp::with(Setup { speech: Some(&address), ..Setup::default() }).await;
    assert_eq!(app.send("PUT", "/v1/settings", json!({ "transcriber": "qwen" })).await.0, 200);
    assert_eq!(app.get("/v1/audio/transcribers").await, json!([]));
    assert!(request.await.unwrap().starts_with("GET /transcribers?transcriber=qwen "));
}

#[tokio::test]
async fn a_recording_is_understood_in_the_language_that_the_page_says() {
    let long = "en-".repeat(20_000);
    // What is not the name of a language is no reason to refuse to listen.
    for (language, passed_on) in [("pt-BR", "language=pt-BR&"), ("", ""), ("en\r\nx: y", ""), (&long, "")] {
        let (address, request) = answer_once("HTTP/1.1 200 OK\r\ncontent-length: 14\r\n\r\n{\"text\":\"Hi.\"}").await;
        let app = TestApp::with(Setup { speech: Some(&address), ..Setup::default() }).await;
        assert_eq!(app.send("PUT", "/v1/settings", json!({ "transcriber": "qwen" })).await.0, 200);
        let part = |head: &str, content: &str| {
            format!("--part\r\ncontent-disposition: form-data; {head}\r\n\r\n{content}\r\n")
        };
        let form =
            part("name=\"file\"; filename=\"a.wav\"", "RIFF") + &part("name=\"language\"", language) + "--part--";
        let asked = app.http.post(format!("{}/v1/audio/transcriptions", app.url));
        let asked = asked.header("content-type", "multipart/form-data; boundary=part").body(form);
        let answer = asked.send().await.unwrap();
        assert_eq!(answer.json::<Value>().await.unwrap(), json!({ "text": "Hi." }));
        let request = request.await.unwrap();
        let asked = format!("POST /transcriptions?{passed_on}transcriber=qwen HTTP/1.1\r\n");
        assert!(request.starts_with(&asked), "{request}");
    }
}
