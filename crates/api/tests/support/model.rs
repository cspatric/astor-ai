//! A model that says what it was told to, behind the API of Ollama.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use astor_core::domain::{
    memory::{COMPARE, PICK},
    thread::SUMMARIZE,
    title,
};
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::StatusCode,
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use futures_util::{StreamExt as _, stream};
use serde_json::{Value, json};

pub struct Reply {
    text: String,
    done_reason: &'static str,
    /// Between a few letters and the next, to leave time for something else.
    pause: Duration,
}

impl Reply {
    pub fn text(text: &str) -> Self {
        Self { text: text.into(), done_reason: "stop", pause: Duration::ZERO }
    }

    pub fn call(name: &str, params: &[(&str, &str)]) -> Self {
        let params: Vec<String> =
            params.iter().map(|(key, value)| format!("<parameter={key}>\n{value}\n</parameter>\n")).collect();
        Self::text(&format!("<tool_call>\n<function={name}>\n{}</function>\n</tool_call>", params.concat()))
    }

    pub fn and(self, more: &Self) -> Self {
        Self { text: format!("{}\n{}", self.text, more.text), ..self }
    }

    /// The answer to a prompt that is too long.
    pub fn does_not_fit() -> Self {
        Self { done_reason: "does not fit", ..Self::text("") }
    }

    pub fn cut(self) -> Self {
        Self { done_reason: "length", ..self }
    }

    pub fn slow(self) -> Self {
        Self { pause: Duration::from_millis(30), ..self }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Summary {
    Fails,
    IsSlow,
}

#[derive(Default)]
pub struct Model {
    replies: Mutex<VecDeque<Reply>>,
    prompts: Mutex<Vec<String>>,
    /// The context size of the latest request.
    pub context: Mutex<u64>,
    /// How long that request wants the model to stay, in seconds.
    pub linger: Mutex<Option<u64>>,
    /// What goes wrong with the next summary.
    pub summary: Mutex<Option<Summary>>,
    /// Names of the models in memory, as `/api/ps` reports them.
    pub loaded: Mutex<Vec<String>>,
    /// What it answers about the user, and what it was asked.
    opinions: Mutex<VecDeque<Value>>,
    questions: Mutex<Vec<String>>,
}

impl Model {
    pub fn will_reply(&self, replies: impl IntoIterator<Item = Reply>) {
        self.replies.lock().unwrap().extend(replies);
    }

    /// What it will answer when asked about what the user said.
    pub fn will_think(&self, opinions: impl IntoIterator<Item = Value>) {
        self.opinions.lock().unwrap().extend(opinions);
    }

    /// Everything it was asked about the user.
    pub fn questions(&self) -> Vec<String> {
        self.questions.lock().unwrap().clone()
    }

    /// Everything it was asked in conversations, leaving out the titles.
    pub fn turns(&self) -> Vec<String> {
        self.prompts.lock().unwrap().iter().filter(|prompt| !prompt.contains(title::REQUEST)).cloned().collect()
    }

    pub fn forget(&self) {
        self.prompts.lock().unwrap().clear();
    }
}

type Shared = State<Arc<Model>>;

pub fn ollama(model: Arc<Model>, window: u32) -> Router {
    let tags = json!({ "models": [{ "name": "coder:latest", "digest": "d", "size": 1 }] });
    let show = json!({
        "parameters": format!("num_ctx    {window}\ntemperature 0.3"),
        "details": { "parameter_size": "79.7B", "quantization_level": "IQ2_M" },
        "model_info": {
            "general.architecture": "qwen3next", "general.base_model.0.name": "Qwen3 Coder Next",
            "qwen3next.context_length": 262_144
        }
    });
    Router::new()
        .route("/api/generate", post(generate))
        .route("/api/tags", get(async || Json(tags)))
        .route("/api/show", post(async || Json(show)))
        .route("/api/ps", get(running))
        .with_state(model)
}

async fn running(State(model): Shared) -> Json<Value> {
    let loaded = model.loaded.lock().unwrap().iter().map(|name| json!({ "name": name })).collect::<Vec<_>>();
    Json(json!({ "models": loaded }))
}

async fn generate(State(model): Shared, Json(body): Json<Value>) -> Response {
    let name = body["model"].as_str().unwrap().to_owned();
    if body["keep_alive"] == 0 {
        model.loaded.lock().unwrap().retain(|loaded| *loaded != name);
        return Json(json!({ "done": true, "done_reason": "unload" })).into_response();
    }
    {
        let mut loaded = model.loaded.lock().unwrap();
        assert!(loaded.iter().all(|other| *other == name), "another model is still in memory");
        *loaded = vec![name];
    }
    let prompt = body["prompt"].as_str().unwrap_or_default().to_owned();
    assert_eq!(body["raw"], true);
    *model.context.lock().unwrap() = body["options"]["num_ctx"].as_u64().unwrap();
    *model.linger.lock().unwrap() = body["keep_alive"].as_u64();
    let about_the_user = prompt.contains(PICK) || prompt.contains(COMPARE);
    let reply = if about_the_user {
        assert!(body["format"].is_object());
        let opinion = model.opinions.lock().unwrap().pop_front();
        Reply::text(&opinion.unwrap_or_else(|| json!({ "facts": [] })).to_string())
    } else if prompt.contains(title::REQUEST) {
        Reply::text("A better title")
    } else if prompt.contains(SUMMARIZE) {
        match model.summary.lock().unwrap().take() {
            Some(Summary::Fails) => return (StatusCode::INTERNAL_SERVER_ERROR, "{}").into_response(),
            Some(Summary::IsSlow) => Reply::text(&"HALF A SUMMARY ".repeat(50)).slow(),
            None => Reply::text("SUMMARY OF THE WORK"),
        }
    } else {
        model.replies.lock().unwrap().pop_front().unwrap_or_else(|| Reply::text("Done."))
    };
    if reply.done_reason == "does not fit" {
        let error = json!({ "error": "the prompt exceeds the context length" });
        return (StatusCode::BAD_REQUEST, Json(error)).into_response();
    }
    let tokens = prompt.len() / 4;
    if about_the_user { &model.questions } else { &model.prompts }.lock().unwrap().push(prompt);
    let letters: Vec<char> = reply.text.chars().collect();
    let mut lines: Vec<String> = letters
        .chunks(5)
        .map(|chunk| json!({ "response": chunk.iter().collect::<String>(), "done": false }).to_string())
        .collect();
    let last = json!({
        "response": "", "done": true, "done_reason": reply.done_reason,
        "prompt_eval_count": tokens, "prompt_eval_cached_count": 0, "eval_count": letters.len() / 4
    });
    lines.push(last.to_string());
    Body::from_stream(stream::iter(lines).then(move |line| async move {
        tokio::time::sleep(reply.pause).await;
        Ok::<_, std::io::Error>(line + "\n")
    }))
    .into_response()
}
