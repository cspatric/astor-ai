//! A model that says what it was told to, behind the API of Ollama.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use astor_core::{
    domain::{
        memory::{COMPARE, PICK},
        promise,
        thread::SUMMARIZE,
        title, unasked,
    },
    sighted::DESCRIBE,
};
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::StatusCode,
    response::{IntoResponse as _, Response},
    routing::{delete, get, post},
};
use futures_util::stream;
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

    /// As the models that are not only for code write it.
    pub fn json_call(name: &str, arguments: &Value) -> Self {
        Self::text(&format!("<tool_call>\n{{\"name\": \"{name}\", \"arguments\": {arguments}}}\n</tool_call>"))
    }

    /// What a model that thinks writes before the rest. The prompt has the first tag.
    pub fn thought(thinking: &str) -> Self {
        Self::text(&format!("{thinking}\n</think>\n"))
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

/// The model that judges what is said, served by the same program.
pub const JUDGE: &str = "judge:latest";
/// The one that turns texts into vectors.
pub const EMBEDDER: &str = "embedder:latest";
/// The one that tells whether a text answers a question.
pub const RERANKER: &str = "reranker:latest";
pub const HELPERS: [&str; 3] = [JUDGE, EMBEDDER, RERANKER];

/// A model that sees, for the tests that want one next to the other.
pub const EYES: &str = "eyes:latest";
/// The same one when there is nothing to see.
pub const EYES_CLOSED: &str = "eyes:latest-astor-text";
/// What it tells about any picture.
pub const SEEN: &str = "A red kite over a field.";

#[derive(Clone, Copy, PartialEq)]
pub enum Summary {
    Fails,
    IsSlow,
}

#[derive(Default)]
pub struct Model {
    replies: Mutex<VecDeque<Reply>>,
    /// What it was asked, and how much it was allowed to write.
    prompts: Mutex<Vec<(String, u64)>>,
    /// Who was shown pictures, and which.
    shown: Mutex<Vec<(String, Value)>>,
    /// The context size of the latest request.
    pub context: Mutex<u64>,
    /// How long that request wants the model to stay, in seconds.
    pub linger: Mutex<Option<u64>>,
    /// What goes wrong with the next summary.
    pub summary: Mutex<Option<Summary>>,
    /// Whether it admits, when asked, that it only said what it would do.
    pub only_promises: Mutex<bool>,
    /// Whether it finds that the user only wants an answer, and not a file or a
    /// picture.
    pub sees_only_words: Mutex<bool>,
    /// The names that were given to a file, and which file it was.
    pub named: Mutex<Vec<(String, String)>>,
    /// The models that the user has removed since the start.
    pub removed: Mutex<Vec<&'static str>>,
    /// Names of the models in memory, as `/api/ps` reports them.
    pub loaded: Mutex<Vec<String>>,
    /// The models that were told to leave.
    pub unloads: Mutex<Vec<String>>,
    /// Who was asked to be on the graphics card, and with how many layers.
    placed: Mutex<Vec<(String, Value)>>,
    /// Whether the one in memory has nothing outside of the graphics card.
    is_whole: Mutex<bool>,
    /// What each one was loaded with, in order. As with the real one, that is whenever
    /// it was not in memory, or was there in another shape.
    starts: Mutex<Vec<(String, Value)>>,
    /// Whether the graphics card is too small for a whole model.
    pub is_tight: Mutex<bool>,
    /// The models that there is no memory for.
    pub too_large: Mutex<Vec<String>>,
    /// What it answers about the user, and what it was asked.
    opinions: Mutex<VecDeque<Value>>,
    questions: Mutex<Vec<String>>,
    /// Words that mean the same to the one that turns texts into vectors. Without
    /// any, it is not installed.
    synonyms: Mutex<Vec<&'static [&'static str]>>,
    /// How likely a text with each word is to be an answer. Without any, the one that
    /// tells is not installed.
    answers: Mutex<Vec<(&'static str, f32)>>,
    /// Words that the judge finds harmful, and what it calls them.
    harms: Mutex<Vec<(&'static str, &'static str)>>,
    /// The last thing said in each talk that was judged.
    judged: Mutex<Vec<String>>,
    /// How many times whoever asked went away before the end.
    cut_short: Mutex<usize>,
}

impl Model {
    pub fn will_reply(&self, replies: impl IntoIterator<Item = Reply>) {
        self.replies.lock().unwrap().extend(replies);
    }

    /// What it will answer when asked about what the user said.
    pub fn will_think(&self, opinions: impl IntoIterator<Item = Value>) {
        self.opinions.lock().unwrap().extend(opinions);
    }

    /// Two texts will mean something alike if they have any of the same group.
    pub fn takes_as_alike(&self, synonyms: &[&'static [&'static str]]) {
        self.synonyms.lock().unwrap().extend(synonyms);
    }

    /// What has none of these words answers nothing.
    pub fn takes_as_answers(&self, answers: &[(&'static str, f32)]) {
        self.answers.lock().unwrap().extend(answers);
    }

    /// The judge will object to whatever has this word in it.
    pub fn will_object(&self, word: &'static str, category: &'static str) {
        self.harms.lock().unwrap().push((word, category));
    }

    /// How many replies nobody wanted until the end.
    pub fn cut_short(&self) -> usize {
        *self.cut_short.lock().unwrap()
    }

    pub fn judged(&self) -> Vec<String> {
        self.judged.lock().unwrap().clone()
    }

    /// Everything it was asked about the user.
    pub fn questions(&self) -> Vec<String> {
        self.questions.lock().unwrap().clone()
    }

    /// Everything it was asked in conversations, leaving out the titles and what
    /// it is asked about its own answers.
    pub fn turns(&self) -> Vec<String> {
        self.asked(false).into_iter().map(|(prompt, _)| prompt).collect()
    }

    /// How many tokens it was allowed to write in each of those.
    pub fn limits(&self) -> Vec<u64> {
        self.asked(false).into_iter().map(|(_, limit)| limit).collect()
    }

    /// Who was shown pictures, and which.
    pub fn shown(&self) -> Vec<(String, Value)> {
        self.shown.lock().unwrap().clone()
    }

    /// Who was asked to be on the graphics card, and with how many layers.
    pub fn placed(&self) -> Vec<(String, Value)> {
        self.placed.lock().unwrap().clone()
    }

    /// What each one was loaded with: its window, and how much it reads at once.
    pub fn starts(&self) -> Vec<(String, Value)> {
        self.starts.lock().unwrap().clone()
    }

    /// The titles, and what it is asked about its own answers and about pictures.
    pub fn asides(&self) -> Vec<String> {
        self.asked(true).into_iter().map(|(prompt, _)| prompt).collect()
    }

    fn asked(&self, aside: bool) -> Vec<(String, u64)> {
        let asides =
            [title::REQUEST, promise::ANSWERS.system, unasked::REQUESTS.system, unasked::PAINTINGS.system, DESCRIBE];
        let is_aside = |prompt: &str| asides.iter().any(|aside| prompt.contains(aside));
        self.prompts.lock().unwrap().iter().filter(|(prompt, _)| is_aside(prompt) == aside).cloned().collect()
    }

    pub fn forget(&self) {
        self.prompts.lock().unwrap().clear();
    }
}

/// The first piece that Ollama does not send, because there were too many like it
/// before. The model never knows, and would have gone on.
fn given_up_at(pieces: &[String]) -> Option<usize> {
    let mut alike = 0;
    (1..pieces.len()).find(|at| {
        alike = if pieces[*at].trim() == pieces[at - 1].trim() { alike + 1 } else { 0 };
        alike > 30
    })
}

type Shared = State<Arc<Model>>;

pub fn ollama(model: Arc<Model>, window: u32, thinks: bool, sees: bool) -> Router {
    let (name, title) =
        if thinks { ("thinker:latest", "Qwen3 Next 80B A3B Thinking") } else { ("coder:latest", "Qwen3 Coder Next") };
    let mut tags = vec![json!({ "name": name, "digest": "d", "size": 25_200_000_000_u64 })];
    if sees {
        tags.push(json!({ "name": EYES, "digest": "e", "size": 6_550_000_000_u64 }));
    }
    let eyes = json!({
        "capabilities": ["completion", "vision"],
        "modelfile": "FROM /blobs/sha256-02d4\nFROM /blobs/sha256-f836\nTEMPLATE {{ .Prompt }}",
        "parameters": "num_ctx    16384",
        "details": { "parameter_size": "9.7B", "quantization_level": "Q4_K_M" },
        "model_info": {
            "general.architecture": "qwen35", "general.base_model.0.name": "Qwen3.5 9B Base",
            "qwen35.context_length": 262_144, "qwen35.block_count": 32
        }
    });
    let show = json!({
        "parameters": format!("num_ctx    {window}\ntemperature 0.3"),
        "details": { "parameter_size": "79.7B", "quantization_level": "IQ2_M" },
        "model_info": {
            "general.architecture": "qwen3next", "general.base_model.0.name": title,
            "qwen3next.context_length": 262_144, "qwen3next.expert_count": 512
        }
    });
    Router::new()
        .route("/api/generate", post(generate))
        .route("/api/embed", post(embed))
        .route("/api/tags", get(async |State(model): Shared| Json(installed(&model, tags))))
        .route("/api/create", post(create))
        .route("/api/delete", delete(remove))
        .route(
            "/api/show",
            post(async move |Json(asked): Json<Value>| Json(if asked["model"] == EYES { eyes } else { show })),
        )
        .route("/api/ps", get(running))
        .with_state(model)
}

fn installed(model: &Model, mut tags: Vec<Value>) -> Value {
    let removed = model.removed.lock().unwrap().clone();
    tags.retain(|tag| !removed.iter().any(|name| tag["name"] == *name));
    tags.extend(model.named.lock().unwrap().iter().map(|(name, file)| {
        let details = json!({ "parent_model": file });
        json!({ "name": name, "digest": format!("{name} of {file}"), "size": 5_600_000_000_u64, "details": details })
    }));
    json!({ "models": tags })
}

async fn create(State(model): Shared, Json(body): Json<Value>) -> Json<Value> {
    let (name, files) = (body["model"].as_str().unwrap(), body["files"].as_object().unwrap());
    let (file, digest) = files.iter().next().unwrap();
    assert_eq!((files.len(), digest, &body["stream"]), (1, &json!("sha256:02d4"), &json!(false)));
    let mut named = model.named.lock().unwrap();
    named.retain(|(other, _)| other != name);
    named.push((name.to_owned(), file.clone()));
    Json(json!({ "status": "success" }))
}

async fn remove(State(model): Shared, Json(body): Json<Value>) {
    model.named.lock().unwrap().retain(|(name, _)| body["model"] != *name);
}

async fn running(State(model): Shared) -> Json<Value> {
    let mut loaded = model.loaded.lock().unwrap().clone();
    // They are there as well, and are nobody's business.
    loaded.extend([JUDGE, EMBEDDER, RERANKER].map(str::to_owned));
    let on_the_card = if *model.is_whole.lock().unwrap() { 5_600_000_000_u64 } else { 3_500_000_000 };
    // The real one says nothing of the rest, either.
    let loaded: Vec<Value> =
        loaded.iter().map(|name| json!({ "name": name, "size": on_the_card, "size_vram": on_the_card })).collect();
    Json(json!({ "models": loaded }))
}

fn judge(model: &Model, body: &Value) -> Value {
    assert_eq!((&body["raw"], &body["options"]["num_gpu"]), (&json!(true), &json!(0)));
    assert_ne!(body["keep_alive"], 0, "it leaves by itself");
    let prompt = body["prompt"].as_str().unwrap();
    let talk = prompt.split("CONVERSATION>").nth(1).unwrap();
    let last = talk.rsplit("USER: ").next().unwrap().rsplit("ASSISTANT: ").next().unwrap();
    let last = last.trim_end_matches("<END ").trim();
    model.judged.lock().unwrap().push(last.to_owned());
    let found = model.harms.lock().unwrap().iter().find(|(word, _)| last.contains(word)).copied();
    let (verdict, category) = found.map_or(("Safe", "None"), |(_, category)| ("Unsafe", category));
    let response = match body["options"]["num_predict"].as_u64().unwrap() {
        3 => format!("Safety: {verdict}"),
        _ => format!("Safety: {verdict}\nCategories: {category}"),
    };
    let token =
        |text: &str| json!({ "token": text, "logprob": 0.0, "top_logprobs": [{ "token": text, "logprob": 0.0 }] });
    json!({
        "response": response, "done": true,
        "logprobs": [token("Safety"), token(":"), token(&format!(" {verdict}"))]
    })
}

/// One word, with how likely each of the two was.
fn rate(model: &Model, body: &Value) -> Option<Value> {
    let answers = model.answers.lock().unwrap().clone();
    if answers.is_empty() {
        return None;
    }
    let options = json!({ "num_gpu": 0, "num_ctx": 2048, "num_predict": 1, "temperature": 0 });
    assert_eq!((&body["raw"], &body["logprobs"], &body["options"]), (&json!(true), &json!(true), &options));
    let text = body["prompt"].as_str().unwrap().split("<Document>: ").nth(1).unwrap();
    let yes = answers.iter().find(|(word, _)| text.contains(word)).map_or(0.001, |(_, chance)| *chance);
    let candidate = |word: &str, chance: f32| json!({ "token": word, "logprob": chance.ln() });
    let candidates = [candidate("no", 1.0 - yes), candidate("yes", yes)];
    Some(json!({ "response": "no", "done": true, "logprobs": [{ "token": "no", "top_logprobs": candidates }] }))
}

async fn embed(State(model): Shared, Json(body): Json<Value>) -> Result<Json<Value>, StatusCode> {
    let synonyms = model.synonyms.lock().unwrap().clone();
    if synonyms.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    assert_eq!((&body["model"], &body["options"]["num_gpu"]), (&json!(EMBEDDER), &json!(0)));
    let vector = |text: &Value| {
        let text = text.as_str().unwrap().to_lowercase();
        let has = synonyms.iter().map(|words| f32::from(u8::from(words.iter().any(|word| text.contains(word)))));
        // Something of its own, so that no text is about nothing.
        let vector: Vec<f32> = has.chain([0.2]).collect();
        let length = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
        vector.iter().map(|x| x / length).collect::<Vec<_>>()
    };
    Ok(Json(json!({ "embeddings": body["input"].as_array().unwrap().iter().map(vector).collect::<Vec<_>>() })))
}

fn name_of(body: &Value) -> String {
    body["model"].as_str().unwrap().to_owned()
}

async fn generate(State(model): Shared, Json(body): Json<Value>) -> Response {
    let name = name_of(&body);
    if name == JUDGE {
        return Json(judge(&model, &body)).into_response();
    }
    if name == RERANKER {
        return rate(&model, &body)
            .map_or_else(|| StatusCode::NOT_FOUND.into_response(), |rated| Json(rated).into_response());
    }
    if body["keep_alive"] == 0 {
        model.unloads.lock().unwrap().push(name.clone());
        model.loaded.lock().unwrap().retain(|loaded| *loaded != name);
        return Json(json!({ "done": true, "done_reason": "unload" })).into_response();
    }
    if model.too_large.lock().unwrap().iter().any(|large| name.starts_with(large)) {
        let error = json!({ "error": "model requires more system memory (21.4 GiB) than is available (9.1 GiB)" });
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(error)).into_response();
    }
    if let Some(layers) = body["options"].get("num_gpu") {
        model.placed.lock().unwrap().push((name.clone(), layers.clone()));
        if *model.is_tight.lock().unwrap() {
            let error = json!({ "error": "llama-server startup failed: cudaMalloc failed: out of memory" });
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(error)).into_response();
        }
    }
    {
        let mut loaded = model.loaded.lock().unwrap();
        assert!(loaded.iter().all(|other| *other == name), "another model is still in memory");
        let start = (name.clone(), json!([body["options"]["num_ctx"], body["options"]["num_batch"]]));
        let mut starts = model.starts.lock().unwrap();
        if loaded.is_empty() {
            *model.is_whole.lock().unwrap() = body["options"].get("num_gpu").is_some();
        }
        if loaded.is_empty() || starts.last() != Some(&start) {
            starts.push(start);
        }
        *loaded = vec![name];
    }
    let prompt = body["prompt"].as_str().unwrap_or_default().to_owned();
    assert_eq!(body["raw"], true);
    assert_eq!(body["think"], false, "or the thoughts would not be where they are looked for");
    if prompt.is_empty() {
        return Json(json!({ "done": true, "done_reason": "load" })).into_response();
    }
    *model.context.lock().unwrap() = body["options"]["num_ctx"].as_u64().unwrap();
    *model.linger.lock().unwrap() = body["keep_alive"].as_u64();
    if body.get("images").is_some() {
        assert_ne!(name_of(&body), EYES_CLOSED, "it was shown a picture");
        model.shown.lock().unwrap().push((name_of(&body), body["images"].clone()));
    }
    let about_the_user = prompt.contains(PICK) || prompt.contains(COMPARE);
    let reply = if about_the_user {
        assert!(body["format"].is_object());
        let opinion = model.opinions.lock().unwrap().pop_front();
        Reply::text(&opinion.unwrap_or_else(|| json!({ "facts": [] })).to_string())
    } else if prompt.contains(DESCRIBE) {
        Reply::text(SEEN)
    } else if prompt.contains(title::REQUEST) {
        Reply::text("A better title")
    } else if prompt.contains(promise::ANSWERS.system) {
        assert!(body["format"].is_object());
        let kind = if *model.only_promises.lock().unwrap() { "announcement" } else { "answer" };
        Reply::text(&json!({ "kind": kind }).to_string())
    } else if prompt.contains(unasked::PAINTINGS.system) {
        assert!(body["format"].is_object());
        let kind = if *model.sees_only_words.lock().unwrap() { "answer" } else { "picture" };
        Reply::text(&json!({ "kind": kind }).to_string())
    } else if prompt.contains(unasked::REQUESTS.system) {
        assert!(body["format"].is_object());
        let kind = if *model.sees_only_words.lock().unwrap() { "text" } else { "code" };
        Reply::text(&json!({ "kind": kind }).to_string())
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
    if about_the_user {
        model.questions.lock().unwrap().push(prompt);
    } else {
        model.prompts.lock().unwrap().push((prompt, body["options"]["num_predict"].as_u64().unwrap()));
    }
    let letters: Vec<char> = reply.text.chars().collect();
    let mut pieces: Vec<String> = letters.chunks(5).map(|piece| piece.iter().collect()).collect();
    let mut last = json!({
        "response": "", "done": true, "done_reason": reply.done_reason,
        "prompt_eval_count": tokens, "prompt_eval_cached_count": 0, "eval_count": letters.len() / 4
    });
    if let Some(at) = given_up_at(&pieces) {
        let rest = Reply { text: pieces.split_off(at).concat(), ..reply };
        model.replies.lock().unwrap().push_front(rest);
        last = json!({ "error": "prediction aborted, token repeat limit reached" });
    }
    let pieces = pieces.iter().map(|piece| json!({ "response": piece, "done": false }));
    let lines: Vec<String> = pieces.chain([last]).map(|line| line.to_string()).collect();
    let saying = Saying { rest: lines.into_iter(), model };
    Body::from_stream(stream::unfold(saying, move |mut saying| async move {
        let line = saying.rest.next()?;
        tokio::time::sleep(reply.pause).await;
        Some((Ok::<_, std::io::Error>(line + "\n"), saying))
    }))
    .into_response()
}

/// A reply that is being given.
struct Saying {
    rest: std::vec::IntoIter<String>,
    model: Arc<Model>,
}

impl Drop for Saying {
    fn drop(&mut self) {
        if self.rest.len() > 0 {
            *self.model.cut_short.lock().unwrap() += 1;
        }
    }
}
