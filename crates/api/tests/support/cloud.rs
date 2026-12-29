//! A service on the internet that says what it was told to, and remembers what
//! it was asked.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use astor_core::domain::{promise, title, unasked};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Cloud {
    replies: Mutex<VecDeque<(u16, String)>>,
    asked: Mutex<Vec<Value>>,
    key: Mutex<String>,
}

type Shared = State<Arc<Cloud>>;

impl Cloud {
    /// Speaks the Messages API, and serves one model that thinks.
    pub async fn anthropic() -> (Arc<Self>, String) {
        let yes = json!({ "supported": true });
        let levels = json!({ "supported": true, "low": yes, "medium": yes, "high": yes, "xhigh": yes, "max": yes });
        let thinking = json!({ "supported": true, "types": { "adaptive": yes, "enabled": { "supported": false } } });
        let model = json!({
            "type": "model", "id": "claude-test", "display_name": "Claude Test", "created_at": "2026-01-01T00:00:00Z",
            "lifecycle": "active", "deprecated_at": null, "retires_at": null, "line": null,
            "max_input_tokens": 1_000_000, "max_tokens": 128_000,
            "capabilities": {
                "batch": yes, "citations": yes, "code_execution": yes, "image_input": yes, "pdf_input": yes,
                "structured_outputs": yes, "effort": levels, "thinking": thinking,
                "context_management": {
                    "supported": true, "clear_thinking_20251015": yes, "clear_tool_uses_20250919": yes,
                    "compact_20260112": yes
                }
            }
        });
        let old = json!({ "id": "claude-old", "lifecycle": "retired" });
        let old = model.as_object().unwrap().clone().into_iter().chain(old.as_object().unwrap().clone());
        let list = json!({
            "data": [model, Value::Object(old.collect())], "has_more": false,
            "first_id": "claude-test", "last_id": "claude-old"
        });
        Self::serve("/v1/models", list, "/v1/messages").await
    }

    /// Speaks the Chat Completions API.
    pub async fn openai() -> (Arc<Self>, String) {
        let list = json!({ "object": "list", "data": [{ "id": "/models/coder.gguf", "meta": { "n_ctx": 16_384 } }] });
        let (cloud, url) = Self::serve("/v1/models", list, "/v1/chat/completions").await;
        (cloud, format!("{url}/v1"))
    }

    async fn serve(models: &str, list: Value, answers: &str) -> (Arc<Self>, String) {
        let cloud = Arc::new(Self::default());
        let router = Router::new()
            .route(models, get(async move || Json(list)))
            .route("/v1/messages/count_tokens", post(async || Json(json!({ "input_tokens": 2_000_000 }))))
            .route(answers, post(answer))
            .with_state(cloud.clone());
        (cloud, super::serve(router).await)
    }

    /// Answers with these events, as they go over the wire.
    pub fn will_stream(&self, events: &[Value]) {
        let named = events.iter().map(|event| match event["type"].as_str() {
            Some(name) => format!("event: {name}\ndata: {event}\n\n"),
            None => format!("data: {event}\n\n"),
        });
        self.replies.lock().unwrap().push_back((200, named.collect()));
    }

    /// Answers with a few words, as the Messages API does.
    pub fn will_say(&self, text: &str) {
        let usage = json!({
            "input_tokens": 1, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens": 1
        });
        let message = json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-test", "content": [],
            "stop_reason": null, "stop_sequence": null, "stop_details": null, "usage": usage
        });
        let end = json!({ "stop_reason": "end_turn", "stop_sequence": null, "stop_details": null });
        self.will_stream(&[
            json!({ "type": "message_start", "message": message }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": end, "usage": { "output_tokens": 3 } }),
            json!({ "type": "message_stop" }),
        ]);
    }

    pub fn will_refuse(&self, status: u16, kind: &str) {
        let error = json!({ "type": kind, "code": kind, "message": "no" });
        let body = json!({ "type": "error", "error": error, "request_id": "req_1" });
        self.replies.lock().unwrap().push_back((status, body.to_string()));
    }

    /// The conversations it was asked to go on with, and nothing else about them.
    pub fn asked(&self) -> Vec<Value> {
        self.asked.lock().unwrap().clone()
    }

    pub fn key(&self) -> String {
        self.key.lock().unwrap().clone()
    }
}

async fn answer(State(cloud): Shared, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let asked = body.to_string();
    if [title::REQUEST, promise::ANSWERS.system, unasked::REQUESTS.system, unasked::PAINTINGS.system]
        .iter()
        .any(|aside| asked.contains(&json!(aside).to_string()))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    headers["authorization"].to_str().unwrap().clone_into(&mut cloud.key.lock().unwrap());
    cloud.asked.lock().unwrap().push(body);
    let (status, body) = cloud.replies.lock().unwrap().pop_front().expect("nothing left to say");
    let kind = if status == 200 { "text/event-stream" } else { "application/json" };
    (StatusCode::from_u16(status).unwrap(), [(CONTENT_TYPE, kind)], body).into_response()
}
