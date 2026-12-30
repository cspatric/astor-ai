//! Models that somebody else serves, behind the same door as the local ones.

mod support;

use serde_json::{Value, json};
use support::{Setup, TestApp, cloud::Cloud, eventually, model::Reply, of_kind, status};

const THINKING: &str = "a signature that only the model can read";

fn block(index: u8, start: &Value, deltas: &[Value]) -> Vec<Value> {
    let mut events = vec![json!({ "type": "content_block_start", "index": index, "content_block": start })];
    events.extend(deltas.iter().map(|delta| json!({ "type": "content_block_delta", "index": index, "delta": delta })));
    events.push(json!({ "type": "content_block_stop", "index": index }));
    events
}

/// A whole answer of the Messages API.
fn answer(blocks: Vec<Vec<Value>>, ending: &Value) -> Vec<Value> {
    let usage = json!({ "input_tokens": 12, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 100, "output_tokens": 1 });
    let message = json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-test", "content": [],
        "stop_reason": null, "stop_sequence": null, "stop_details": null, "usage": usage
    });
    let mut events = vec![json!({ "type": "message_start", "message": message }), json!({ "type": "ping" })];
    events.extend(blocks.into_iter().flatten());
    events.push(json!({ "type": "message_delta", "delta": ending, "usage": { "output_tokens": 30 } }));
    events.push(json!({ "type": "message_stop" }));
    events
}

fn ending(reason: &str) -> Value {
    json!({ "stop_reason": reason, "stop_sequence": null, "stop_details": null })
}

#[tokio::test]
async fn claude_edits_a_file_and_gets_its_own_thinking_back() {
    let (claude, url) = Cloud::anthropic().await;
    let app = TestApp::with(Setup { anthropic: Some(&url), ..Setup::default() }).await;
    let models = app.get("/v1/models").await;
    let ids: Vec<_> = models["data"].as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["coder:latest", "anthropic/claude-test"], "home first, and nothing retired");
    let claude_test = app.get("/v1/models/anthropic/claude-test").await;
    assert_eq!(
        (&claude_test["context_window"], &claude_test["max_context_window"]),
        (&json!(200_000), &json!(1_000_000))
    );

    let thinking = json!({ "type": "thinking", "thinking": "", "signature": "" });
    let call = json!({ "type": "tool_use", "id": "toolu_1", "name": "write_file", "input": {} });
    let part = |json: &str| json!({ "type": "input_json_delta", "partial_json": json });
    claude.will_stream(&answer(
        vec![
            block(0, &thinking, &[json!({ "type": "signature_delta", "signature": THINKING })]),
            block(1, &call, &[part(r#"{"path":"info.md","#), part(r#""content":"flower"}"#)]),
        ],
        &ending("tool_use"),
    ));
    let text = json!({ "type": "text", "text": "" });
    let said = json!({ "type": "text_delta", "text": "Done." });
    let done = answer(vec![block(0, &text, &[said])], &ending("end_turn"));
    // With this effort, it also goes over what it has changed.
    claude.will_stream(&done);
    claude.will_stream(&done);

    let chat = app.start(json!({ "mode": "auto", "model": "anthropic/claude-test", "effort": "high" })).await;
    let events = app.exchange(&chat, "leave only the word flower in info.md").await;
    assert_eq!((status(&events), app.file("info.md").as_str()), ("completed", "flower\n"));
    assert_eq!(of_kind(&events, "content_block_start")[0]["index"], 0, "nobody is shown the thinking");
    let end = of_kind(&events, "message_delta")[0];
    assert_eq!(end["delta"]["stop_reason"], "tool_use");
    assert_eq!((&end["usage"]["input_tokens"], &end["usage"]["cache_read_input_tokens"]), (&json!(12), &json!(100)));

    assert_eq!(claude.key(), "Bearer a key for tests");
    let [first, second, _] = &claude.asked()[..] else { panic!("asked three times") };
    assert_eq!((&first["model"], &first["stream"]), (&json!("claude-test"), &json!(true)));
    assert_eq!((&first["output_config"]["effort"], &first["thinking"]["type"]), (&json!("high"), &json!("adaptive")));
    assert!(first["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == "write_file"));
    for never in ["temperature", "top_p", "top_k"] {
        assert!(first.get(never).is_none(), "the API refuses {never}");
    }
    let messages = second["messages"].as_array().unwrap();
    let [.., own, result] = &messages[..] else { panic!("{messages:?}") };
    assert_eq!((&own["content"][0]["type"], &own["content"][0]["signature"]), (&json!("thinking"), &json!(THINKING)));
    assert_eq!(own["content"][1]["input"], json!({ "path": "info.md", "content": "flower" }));
    assert_eq!((&result["role"], &result["content"][0]["tool_use_id"]), (&json!("user"), &json!("toolu_1")));

    // The local model takes over, and is not given what only the other can read.
    app.send("PATCH", &chat, json!({ "model": "coder:latest" })).await;
    app.model.will_reply([Reply::text("Yes.")]);
    assert_eq!(status(&app.exchange(&chat, "is it there?").await), "completed");
    let prompt = app.model.turns().pop().unwrap();
    assert!(prompt.contains("flower") && !prompt.contains(THINKING), "{prompt}");
}

#[tokio::test]
async fn nothing_leaves_this_computer_before_it_is_sent() {
    let (claude, url) = Cloud::anthropic().await;
    let app = TestApp::with(Setup { anthropic: Some(&url), ..Setup::default() }).await;
    let chat = app.start(json!({ "model": "anthropic/claude-test" })).await;
    let content = json!([{ "type": "text", "text": "I do not know yet whether to ask this" }]);
    let draft = json!({ "content": content });
    assert_eq!(app.send("POST", &format!("{chat}/warm-up"), draft).await.0, 202);
    let draft = json!({ "content": content, "model": "anthropic/claude-test" });
    assert_eq!(app.send("POST", "/v1/conversations/warm-up", draft).await.0, 202);
    let left = "select count(*) from jobs where kind = 'warm_up'";
    eventually(async || (app.database.count(left).await == 0).then_some(())).await;
    assert_eq!((claude.asked(), app.model.turns()), (vec![], vec![]));
}

#[tokio::test]
async fn a_refusal_is_told_and_kept() {
    let (claude, url) = Cloud::anthropic().await;
    let app = TestApp::with(Setup { anthropic: Some(&url), ..Setup::default() }).await;
    let details = json!({ "type": "refusal", "category": "cyber", "explanation": "It could do harm." });
    let declined = answer(vec![], &json!({ "stop_reason": "refusal", "stop_sequence": null, "stop_details": details }));
    claude.will_stream(&declined);
    let chat = app.start(json!({ "model": "anthropic/claude-test" })).await;
    let events = app.exchange(&chat, "something").await;
    assert_eq!(status(&events), "completed");
    assert_eq!(of_kind(&events, "message_delta")[0]["delta"]["stop_details"], details);
    let saved = app.get(&chat).await["messages"][1].take();
    assert_eq!((&saved["stop_reason"], &saved["stop_details"]), (&json!("refusal"), &details));

    claude.will_stream(&declined);
    let messages = json!([{ "role": "user", "content": "something" }]);
    let body = json!({ "model": "claude-test", "max_tokens": 100, "messages": messages });
    let (code, reply) = app.send("POST", "/v1/messages", body).await;
    assert_eq!((code, &reply["stop_reason"], &reply["stop_details"]), (200, &json!("refusal"), &details));
}

#[tokio::test]
async fn an_answer_with_nothing_in_it_does_not_go_back() {
    let (claude, url) = Cloud::anthropic().await;
    let app = TestApp::with(Setup { anthropic: Some(&url), ..Setup::default() }).await;
    claude.will_stream(&answer(vec![], &ending("end_turn")));
    claude.will_stream(&answer(vec![], &ending("end_turn")));
    let chat = app.start(json!({ "model": "anthropic/claude-test" })).await;
    for words in ["one", "two"] {
        assert_eq!(status(&app.exchange(&chat, words).await), "completed");
    }
    let last = claude.asked().pop().unwrap();
    let roles: Vec<&Value> = last["messages"].as_array().unwrap().iter().map(|message| &message["role"]).collect();
    assert_eq!(roles, ["user", "user"], "the API refuses a message with nothing in it");
}

#[tokio::test]
async fn what_goes_wrong_far_away_is_understood() {
    let (claude, url) = Cloud::anthropic().await;
    let app = TestApp::with(Setup { anthropic: Some(&url), ..Setup::default() }).await;
    let ask = async || {
        let messages = json!([{ "role": "user", "content": "hi" }]);
        let body = json!({ "model": "anthropic/claude-test", "max_tokens": 9, "messages": messages });
        let (code, reply) = app.send("POST", "/v1/messages", body).await;
        (code, reply["error"]["code"].as_str().unwrap_or_default().to_owned())
    };
    claude.will_refuse(401, "authentication_error");
    assert_eq!(ask().await, (502, "model_unauthorized".into()));
    // Counted, it turns out to be longer than the model takes.
    claude.will_refuse(400, "invalid_request_error");
    assert_eq!(ask().await, (413, "context_overflow".into()));
    claude.will_stream(&answer(vec![], &ending("end_turn"))[..2]);
    assert_eq!(ask().await, (502, "answer_incomplete".into()));
}

#[tokio::test]
async fn nobody_there() {
    let app = TestApp::with(Setup { openai: Some("http://127.0.0.1:9/v1"), ..Setup::default() }).await;
    assert_eq!(app.get("/v1/models").await["data"].as_array().unwrap().len(), 1, "the local ones still are");
    let providers = app.get("/v1/providers").await;
    let seen: Vec<_> =
        providers["data"].as_array().unwrap().iter().map(|one| (&one["id"], &one["is_answering"])).collect();
    assert_eq!(seen, [(&json!("ollama"), &json!(true)), (&json!("openai"), &json!(false))]);
    let (code, refused) = app.send("POST", "/v1/conversations", json!({ "model": "openai/m" })).await;
    assert_eq!((code, &refused["error"]["code"]), (503, &json!("model_unreachable")));
    assert_eq!(refused["error"]["params"]["provider"], "OpenAI");
}

/// A piece of an answer of the Chat Completions API.
fn delta(delta: &Value, finish: Option<&str>) -> Value {
    json!({ "id": "c", "object": "chat.completion.chunk", "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
}

#[tokio::test]
async fn a_server_that_numbers_the_calls_of_each_answer_gets_all_of_them_done() {
    let (server, url) = Cloud::openai().await;
    let app = TestApp::with(Setup { openai: Some(&url), ..Setup::default() }).await;
    for word in ["seed", "flower"] {
        let arguments = json!({ "path": "info.md", "content": word }).to_string();
        let call = json!({ "index": 0, "id": "0", "function": { "name": "write_file", "arguments": arguments } });
        server.will_stream(&[delta(&json!({ "tool_calls": [call] }), None), delta(&json!({}), Some("tool_calls"))]);
    }
    server.will_stream(&[delta(&json!({ "content": "Done." }), None), delta(&json!({}), Some("stop"))]);
    let chat = app.start(json!({ "mode": "auto", "model": "openai//models/coder.gguf" })).await;
    let events = app.exchange(&chat, "write seed in info.md, and then flower").await;
    assert_eq!((status(&events), app.file("info.md").as_str()), ("completed", "flower\n"));
}

#[tokio::test]
async fn calls_that_a_server_does_not_number_are_told_apart() {
    let (server, url) = Cloud::openai().await;
    let app = TestApp::with(Setup { openai: Some(&url), ..Setup::default() }).await;
    let call = |name: Option<&str>, arguments: &str| json!({ "function": { "name": name, "arguments": arguments } });
    let first = call(Some("write_file"), r#"{"path":"a.md","content":"seed"}"#);
    let second = call(Some("write_file"), r#"{"path":"b.md","#);
    server.will_stream(&[
        delta(&json!({ "tool_calls": [first, second] }), None),
        delta(&json!({ "tool_calls": [call(None, r#""content":"flower"}"#)] }), None),
        delta(&json!({}), Some("tool_calls")),
    ]);
    server.will_stream(&[delta(&json!({ "content": "Done." }), None), delta(&json!({}), Some("stop"))]);
    let chat = app.start(json!({ "mode": "auto", "model": "openai//models/coder.gguf" })).await;
    app.exchange(&chat, "write seed in a.md, and flower in b.md").await;
    assert_eq!((app.file("a.md").as_str(), app.file("b.md").as_str()), ("seed\n", "flower\n"));
}

#[tokio::test]
async fn a_server_of_chat_completions_edits_a_file() {
    let (server, url) = Cloud::openai().await;
    let app = TestApp::with(Setup { openai: Some(&url), ..Setup::default() }).await;
    let call = |id: Option<&str>, name: Option<&str>, arguments: &str| json!({ "tool_calls": [{ "index": 0, "id": id, "function": { "name": name, "arguments": arguments } }] });
    let usage = json!({ "choices": [], "usage": { "prompt_tokens": 40, "completion_tokens": 7 } });
    server.will_stream(&[
        delta(&call(Some("c1"), Some("write_file"), ""), None),
        delta(&call(None, None, r#"{"path":"info.md","content":"flower"}"#), None),
        delta(&json!({}), Some("tool_calls")),
        usage.clone(),
    ]);
    server.will_stream(&[delta(&json!({ "content": "Done." }), None), delta(&json!({}), Some("stop")), usage]);
    let chat = app.start(json!({ "mode": "auto", "model": "openai//models/coder.gguf" })).await;
    let events = app.exchange(&chat, "leave only the word flower in info.md").await;
    assert_eq!((status(&events), app.file("info.md").as_str()), ("completed", "flower\n"));
    let [first, second] = &server.asked()[..] else { panic!("asked twice") };
    assert_eq!((&first["model"], &first["messages"][0]["role"]), (&json!("/models/coder.gguf"), &json!("system")));
    let messages = second["messages"].as_array().unwrap();
    let [.., own, result] = &messages[..] else { panic!("{messages:?}") };
    assert_eq!(own["tool_calls"][0]["function"]["name"], "write_file");
    assert_eq!((&result["role"], &result["tool_call_id"]), (&json!("tool"), &json!("c1")));
    assert_eq!(app.get(&chat).await["messages"][3]["input_tokens"], 40);
}

/// Everything that the official SDK sends and expects goes through the API of
/// Astor itself here.
#[tokio::test]
async fn one_astor_is_the_claude_of_another() {
    let back = TestApp::new().await;
    let app = TestApp::with(Setup { anthropic: Some(&back.url), ..Setup::default() }).await;
    let written = Reply::call("write_file", &[("path", "info.md"), ("content", "flower")]);
    back.model.will_reply([Reply::text("I will write it.").and(&written), Reply::text("Done.")]);
    let chat = app.start(json!({ "mode": "auto", "model": "anthropic/coder:latest" })).await;
    let events = app.exchange(&chat, "leave only the word flower in info.md").await;
    assert_eq!((status(&events), app.file("info.md").as_str()), ("completed", "flower\n"));
    assert!(back.file("info.md").contains("old content"), "the other one only thinks");
    assert_eq!(app.model.turns(), [""; 0]);
    let messages = app.get(&chat).await["messages"].take();
    assert_eq!(messages[1]["content"][0]["text"], "I will write it.");
    assert!(messages[1]["input_tokens"].as_u64().unwrap() > 100);
    assert!(back.model.turns()[1].contains("<tool_response>"));
}

#[tokio::test]
async fn programs_made_for_the_messages_api_find_what_they_expect() {
    let app = TestApp::new().await;
    let model = app.get("/v1/models/coder").await;
    assert_eq!((&model["type"], &model["display_name"]), (&json!("model"), &json!("Qwen3 Coder Next")));
    assert_eq!(app.send("GET", "/v1/models/nothing", Value::Null).await.0, 404);
    let page = app.get("/v1/models").await;
    assert_eq!((&page["has_more"], &page["first_id"]), (&json!(false), &json!("coder:latest")));

    let tool =
        json!({ "name": "weather", "input_schema": { "type": "object" }, "cache_control": { "type": "ephemeral" } });
    let ask = |more: Value| {
        let mut body = json!({
            "model": "coder", "max_tokens": 50, "tools": [tool], "metadata": { "user_id": "x" },
            "thinking": { "type": "adaptive" },
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": [
                    { "type": "thinking", "thinking": "", "signature": "x" }, { "type": "text", "text": "Hello." }] },
                { "role": "user", "content": "how are you?" }
            ]
        });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        body
    };
    app.model.will_reply([Reply::text("{}")]);
    let schema = json!({ "type": "json_schema", "schema": { "type": "object" } });
    let output = json!({ "effort": "xhigh", "format": schema });
    let (code, reply) = app.send("POST", "/v1/messages", ask(json!({ "output_config": output }))).await;
    assert_eq!((code, &reply["stop_reason"]), (200, &json!("end_turn")), "{reply}");
    assert_eq!(reply["usage"]["cache_creation_input_tokens"], 0);
    assert!(app.model.turns()[0].contains("weather"));
    assert_eq!(app.send("POST", "/v1/messages", ask(json!({ "tool_choice": { "type": "none" } }))).await.0, 200);
    assert!(!app.model.turns()[1].contains("weather"));
    let forced = json!({ "tool_choice": { "type": "tool", "name": "weather" } });
    let (code, refused) = app.send("POST", "/v1/messages", ask(forced)).await;
    assert_eq!((code, &refused["error"]["type"]), (400, &json!("invalid_request_error")));
    assert!(refused["request_id"].as_str().unwrap().starts_with("req_"));

    let (code, counted) = app.send("POST", "/v1/messages/count_tokens", ask(json!({}))).await;
    assert!(code == 200 && counted["input_tokens"].as_u64().unwrap() > 10, "{counted}");
    let tools = app.get("/v1/tools").await["data"].take();
    let access: Vec<_> = tools.as_array().unwrap().iter().map(|tool| (&tool["name"], &tool["access"])).collect();
    assert!(access.contains(&(&json!("run_command"), &json!("run"))), "{access:?}");
}
