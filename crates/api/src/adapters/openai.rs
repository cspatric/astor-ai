//! Whoever speaks the Chat Completions API: llama.cpp, vLLM, LM Studio, and
//! `OpenAI` itself.

use std::time::Duration;

use astor_core::{
    domain::{
        model::{LoadedModel, Model},
        prompt::{Block, ImageSource, Message, Refusal, Role, StopReason, Usage},
        run::Phase,
    },
    ports::{Completion, LanguageModel, ModelError, Models, OnWritten, Request, Written},
};
use async_trait::async_trait;
use reqwest::{Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    Address, Endpoint,
    draft::Draft,
    lately::Lately,
    lines::{LineError, Lines},
};
use crate::config::Remote;

const NAME: &str = "OpenAI";
const THEIRS: &str = "https://api.openai.com/v1";
const QUICK: Duration = Duration::from_secs(10);
const LONGEST_ANSWER: u32 = 8192;
/// Few servers say how much a model takes. The user can correct it.
const USUAL_CONTEXT: u32 = 32_768;
const THEIR_CONTEXT: u32 = 128_000;
/// The text of an answer, among its calls, which are counted from zero.
const TEXT: i64 = -1;
/// Between the id that a server gives to a call and what is added to it.
const MARK: &str = "__";
/// Letters and digits that are added.
const ADDED: usize = 8;

pub struct OpenAi {
    endpoint: Endpoint,
    /// `OpenAI` itself, which is stricter than those who imitate it.
    is_theirs: bool,
    known: Lately<Vec<Model>>,
}

#[derive(Deserialize)]
struct List {
    data: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    /// As vLLM says it.
    max_model_len: Option<u32>,
    /// As others do.
    context_length: Option<u32>,
    /// As llama.cpp does.
    meta: Option<Meta>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Meta {
    n_ctx: Option<u32>,
    n_ctx_train: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Chunk {
    choices: Vec<Choice>,
    usage: Option<Counted>,
    error: Option<Failure>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Choice {
    delta: Delta,
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Delta {
    content: Option<String>,
    refusal: Option<String>,
    tool_calls: Option<Vec<Call>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Call {
    /// Which call of the answer this is a piece of. Some servers do not say.
    index: Option<i64>,
    id: Option<String>,
    function: Option<Function>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Function {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Counted {
    prompt_tokens: u32,
    completion_tokens: u32,
    prompt_tokens_details: Option<Details>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Details {
    cached_tokens: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Failure {
    message: Option<String>,
    /// A word at `OpenAI`, the status again in others.
    code: Value,
    r#type: Option<String>,
}

impl OpenAi {
    pub fn new(remote: &Remote) -> anyhow::Result<Self> {
        let address = remote.url.clone().unwrap_or_else(|| Address::Http(THEIRS.to_owned()));
        let is_theirs = address == Address::Http(THEIRS.to_owned());
        let endpoint = Endpoint::new(&address)?.with_key(remote.key.clone());
        Ok(Self { endpoint, is_theirs, known: Lately::new() })
    }

    async fn known(&self) -> Result<Vec<Model>, ModelError> {
        let ask = async || {
            let response = self.endpoint.get("/models").timeout(QUICK).send().await.map_err(|error| failed(&error))?;
            let response =
                if response.status().is_success() { response } else { return Err(refused(response, "").await) };
            let list: List = response.json().await.map_err(|error| failed(&error))?;
            let useful = list.data.into_iter().filter(|listed| !self.is_theirs || can_chat(&listed.id));
            Ok(useful.map(|listed| self.describe(listed)).collect())
        };
        self.known.get(ask, || ModelError::Unreachable(NAME.to_owned())).await
    }

    fn describe(&self, listed: Listed) -> Model {
        let meta = listed.meta.unwrap_or_default();
        let told = meta.n_ctx.or(listed.max_model_len).or(listed.context_length);
        let usual = if self.is_theirs { THEIR_CONTEXT } else { USUAL_CONTEXT };
        let context_window = told.or(meta.n_ctx_train.map(|most| most.min(usual))).unwrap_or(usual);
        Model {
            // The others do not say. Those are told what is in a picture, and never fail.
            sees: self.is_theirs && !is_blind(&listed.id),
            // Servers that load a file call the model by its path.
            label: listed.id.rsplit('/').next().unwrap_or_default().trim_end_matches(".gguf").to_owned(),
            id: listed.id,
            context_window,
            default_context_window: context_window,
            // Where it is only a guess, there has to be room to correct it.
            max_context_window: if told.is_some() { context_window } else { context_window.max(1_048_576) },
            max_output_tokens: LONGEST_ANSWER,
            ..Model::default()
        }
    }

    fn body(&self, request: &Request) -> Value {
        let system = request.system.iter().map(|system| json!({ "role": "system", "content": system }));
        let messages: Vec<Value> = system.chain(request.messages.iter().flat_map(translate)).collect();
        let mut body = json!({
            "model": request.model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        // Only one of the two knows the new name.
        body[if self.is_theirs { "max_completion_tokens" } else { "max_tokens" }] = request.max_tokens.into();
        if !request.tools.is_empty() {
            let function = |tool: &astor_core::domain::prompt::Tool| {
                let function =
                    json!({ "name": tool.name, "description": tool.description, "parameters": tool.input_schema });
                json!({ "type": "function", "function": function })
            };
            body["tools"] = request.tools.iter().map(function).collect();
        }
        if !request.stop.is_empty() {
            body["stop"] = json!(request.stop);
        }
        if let Some(schema) = &request.format {
            body["response_format"] =
                json!({ "type": "json_schema", "json_schema": { "name": "answer", "schema": schema } });
        }
        // Their models that think refuse any choice here.
        if !self.is_theirs {
            for (name, value) in [("temperature", request.temperature), ("top_p", request.top_p)] {
                if let Some(value) = value {
                    body[name] = json!(value);
                }
            }
        }
        body
    }

    async fn stream(
        &self,
        request: &Request,
        answer: &mut Answer,
        on_written: OnWritten<'_>,
    ) -> Result<(), ModelError> {
        on_written(Written::Phase(Phase::ReadingPrompt));
        let sent = self.endpoint.post("/chat/completions").json(&self.body(request)).send().await;
        let response = sent.map_err(|error| failed(&error))?;
        if !response.status().is_success() {
            return Err(refused(response, &request.model).await);
        }
        let mut lines = Lines::new(Box::pin(response.bytes_stream()));
        while let Some(chunk) = lines.event::<Chunk>().await {
            answer.read(chunk.map_err(broken)?, on_written)?;
        }
        if answer.stop.is_none() { Err(ModelError::Incomplete) } else { Ok(()) }
    }
}

/// `OpenAI` lists everything it has, and most of it does something else.
fn can_chat(id: &str) -> bool {
    let rest = ["audio", "image", "instruct", "live", "realtime", "search", "transcribe", "tts"];
    let is_numbered = id.strip_prefix('o').is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    (id.starts_with("gpt-") || is_numbered) && !rest.iter().any(|other| id.contains(other))
}

/// All of theirs see, except for the oldest and a few small ones.
fn is_blind(id: &str) -> bool {
    let blind = ["gpt-3.5", "gpt-4-0", "gpt-4-1", "o1-mini", "o1-preview", "o3-mini"];
    id == "gpt-4" || blind.iter().any(|name| id.starts_with(name))
}

/// One message of the Messages API may be several here: each result goes alone,
/// and before anything else that was said.
fn translate(message: &Message) -> Vec<Value> {
    let (mut texts, mut pictures) = (Vec::new(), Vec::new());
    let (mut calls, mut out) = (Vec::new(), Vec::new());
    for block in &message.blocks {
        match block {
            // There is no place for a thought here, and whoever asks has already
            // opened the files.
            Block::Thinking { .. } | Block::Image { source: ImageSource::File { .. } } => {}
            Block::Text { text } => texts.push(text.as_str()),
            Block::Image { source: ImageSource::Base64 { media_type, data } } => {
                let url = format!("data:{media_type};base64,{data}");
                pictures.push(json!({ "type": "image_url", "image_url": { "url": url } }));
            }
            Block::ToolUse { id, name, input } => {
                let function = json!({ "name": name, "arguments": input.to_string() });
                calls.push(json!({ "id": as_given(id), "type": "function", "function": function }));
            }
            Block::ToolResult { tool_use_id, content, .. } => {
                out.push(json!({ "role": "tool", "tool_call_id": as_given(tool_use_id), "content": content }));
            }
        }
    }
    let text = texts.join("\n\n");
    match message.role {
        Role::Assistant if !calls.is_empty() => {
            let text = if text.is_empty() { Value::Null } else { text.into() };
            out.push(json!({ "role": "assistant", "content": text, "tool_calls": calls }));
        }
        Role::Assistant => out.push(json!({ "role": "assistant", "content": text })),
        Role::User if !pictures.is_empty() => {
            let said = (!text.is_empty()).then(|| json!({ "type": "text", "text": text }));
            let content: Vec<Value> = pictures.into_iter().chain(said).collect();
            out.push(json!({ "role": "user", "content": content }));
        }
        Role::User if text.is_empty() && !out.is_empty() => {}
        Role::User => out.push(json!({ "role": "user", "content": text })),
    }
    out
}

/// Makes an id that no other call has. Some servers count the calls of each answer
/// from zero, or of each prompt, and here a call that has the id of another is taken
/// for the same one.
fn unlike_others(given: Option<String>) -> String {
    let own = Uuid::new_v4().simple().to_string();
    match given.filter(|id| !id.is_empty()) {
        Some(id) => format!("{id}{MARK}{}", &own[..ADDED]),
        None => format!("call_{own}"),
    }
}

/// The id that the server knows, which may have to be in a form of its own.
fn as_given(id: &str) -> &str {
    let is_ours = |end: &str| end.len() == ADDED && end.bytes().all(|sign| sign.is_ascii_hexdigit());
    id.rsplit_once(MARK).filter(|(_, end)| is_ours(end)).map_or(id, |(given, _)| given)
}

#[derive(Default)]
struct Answer {
    draft: Draft,
    calls: i64,
    stop: Option<StopReason>,
    refusal: Option<String>,
    usage: Usage,
}

impl Answer {
    fn read(&mut self, chunk: Chunk, on_written: OnWritten<'_>) -> Result<(), ModelError> {
        if let Some(error) = chunk.error {
            return Err(ModelError::Upstream(error.message.unwrap_or_else(|| "no reason was given".to_owned())));
        }
        if let Some(usage) = chunk.usage {
            self.usage = Usage {
                input_tokens: usage.prompt_tokens,
                cached_tokens: usage.prompt_tokens_details.and_then(|details| details.cached_tokens).unwrap_or(0),
                output_tokens: usage.completion_tokens,
            };
        }
        for Choice { delta, finish_reason } in chunk.choices.into_iter().take(1) {
            if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
                if !self.draft.has(TEXT) {
                    self.draft.start(TEXT, Block::text(""), on_written);
                }
                self.draft.push(TEXT, text, on_written);
            }
            if let Some(refusal) = delta.refusal {
                self.refusal.get_or_insert_default().push_str(&refusal);
            }
            for call in delta.tool_calls.into_iter().flatten() {
                let function = call.function.unwrap_or_default();
                // Without a number, a name is what tells that this is another call.
                let is_another = function.name.as_ref().is_some_and(|name| !name.is_empty());
                let latest = if is_another { self.calls } else { (self.calls - 1).max(0) };
                let index = call.index.unwrap_or(latest);
                if !self.draft.has(index) {
                    self.draft.stop_all(on_written);
                    let id = unlike_others(call.id);
                    let name = function.name.unwrap_or_default();
                    self.draft.start(index, Block::ToolUse { id, name, input: json!({}) }, on_written);
                    self.calls += 1;
                }
                self.draft.push(index, function.arguments.unwrap_or_default(), on_written);
            }
            if let Some(reason) = finish_reason {
                self.stop = Some(match reason.as_str() {
                    "length" => StopReason::MaxTokens,
                    "content_filter" => StopReason::Refusal,
                    // Some servers say that they stopped, and no more.
                    _ if self.calls > 0 => StopReason::ToolUse,
                    _ => StopReason::EndTurn,
                });
            }
        }
        Ok(())
    }

    fn finish(self, was_cancelled: bool, on_written: OnWritten<'_>) -> Completion {
        let declined = self.refusal.is_some() || self.stop == Some(StopReason::Refusal);
        let stop = match self.stop {
            _ if was_cancelled => StopReason::Cancelled,
            _ if declined => StopReason::Refusal,
            stop => stop.unwrap_or(StopReason::EndTurn),
        };
        let refusal = declined.then_some(Refusal { explanation: self.refusal, ..Refusal::default() });
        Completion { refusal, usage: self.usage, ..self.draft.finish(stop, None, on_written) }
    }
}

#[async_trait]
impl LanguageModel for OpenAi {
    async fn complete(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let mut answer = Answer::default();
        // Letting go of the stream ends the request.
        let was_cancelled = tokio::select! {
            biased;
            () = cancel.cancelled() => true,
            done = self.stream(&request, &mut answer, on_written) => {
                done?;
                false
            }
        };
        Ok(answer.finish(was_cancelled, on_written))
    }
}

#[async_trait]
impl Models for OpenAi {
    async fn installed(&self) -> Result<Vec<Model>, ModelError> {
        self.known().await
    }

    async fn find(&self, id: &str) -> Result<Model, ModelError> {
        let found = self.known().await?.into_iter().find(|model| model.id == id);
        found.ok_or_else(|| ModelError::Missing(id.to_owned()))
    }

    async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError> {
        Ok(Vec::new())
    }

    async fn unload(&self, _: &str) -> Result<(), ModelError> {
        Ok(())
    }
}

fn failed(error: &reqwest::Error) -> ModelError {
    if error.is_connect() || error.is_timeout() {
        tracing::warn!(%error, "the server of {NAME} models is not answering");
        ModelError::Unreachable(NAME.to_owned())
    } else {
        ModelError::Upstream(error.to_string())
    }
}

#[allow(clippy::needless_pass_by_value, reason = "as map_err gives it")]
fn broken(error: LineError) -> ModelError {
    match error {
        LineError::Transport(error) => {
            tracing::warn!(%error, "lost the connection in the middle of an answer");
            ModelError::Incomplete
        }
        LineError::Decode(error) => ModelError::Upstream(error.to_string()),
    }
}

async fn refused(response: Response, model: &str) -> ModelError {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Body {
        error: Failure,
    }
    let status = response.status();
    let Failure { message, code, r#type } = response.json::<Body>().await.unwrap_or_default().error;
    let is = |name: &str| code == name || r#type.as_deref() == Some(name);
    match status {
        _ if is("context_length_exceeded") || is("exceed_context_size_error") => ModelError::ContextOverflow,
        StatusCode::PAYLOAD_TOO_LARGE => ModelError::ContextOverflow,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ModelError::Unauthorized(NAME.to_owned()),
        // Waiting does not help an account without credit.
        StatusCode::TOO_MANY_REQUESTS if !is("insufficient_quota") => ModelError::Busy(NAME.to_owned()),
        StatusCode::SERVICE_UNAVAILABLE => ModelError::Busy(NAME.to_owned()),
        StatusCode::NOT_FOUND if !model.is_empty() => ModelError::Missing(model.to_owned()),
        _ => ModelError::Upstream(message.unwrap_or_else(|| status.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use astor_core::domain::{message::Defect, prompt::Tool};

    use super::*;

    fn server(url: Option<&str>) -> OpenAi {
        OpenAi::new(&Remote { url: url.map(|url| url.parse().unwrap()), key: None }).unwrap()
    }

    #[test]
    fn results_go_alone_and_before_what_was_said() {
        let call = Block::ToolUse { id: "t1".into(), name: "read_file".into(), input: json!({ "path": "a" }) };
        let result = Block::ToolResult { tool_use_id: "t1".into(), content: "old".into(), is_error: false };
        let said = |role, blocks| translate(&Message { role, blocks, raw: Some("not for here".into()) });
        let function = json!({ "name": "read_file", "arguments": "{\"path\":\"a\"}" });
        let calls = json!([{ "id": "t1", "type": "function", "function": function }]);
        assert_eq!(
            said(Role::Assistant, vec![call]),
            [json!({ "role": "assistant", "content": null, "tool_calls": calls })]
        );
        let answered = json!({ "role": "tool", "tool_call_id": "t1", "content": "old" });
        assert_eq!(said(Role::User, vec![result.clone()]), std::slice::from_ref(&answered));
        assert_eq!(
            said(Role::User, vec![Block::text("and now?"), result]),
            [answered, json!({ "role": "user", "content": "and now?" })]
        );
    }

    #[test]
    fn calls_have_ids_of_their_own_and_go_back_with_those_of_the_server() {
        for given in ["0", "functions.read_file:0", "call_abc__1", "a__0123456"] {
            let (one, other) = (unlike_others(Some(given.into())), unlike_others(Some(given.into())));
            assert_ne!(one, other);
            assert_eq!((as_given(&one), as_given(&other), as_given(given)), (given, given, given));
        }
        let (none, empty) = (unlike_others(None), unlike_others(Some(String::new())));
        assert_ne!(none, empty);
        assert_eq!((as_given(&none), as_given(&empty)), (none.as_str(), empty.as_str()));
    }

    #[test]
    fn each_server_is_asked_in_its_own_words() {
        let tool =
            Tool { name: "read".into(), description: "Reads.".into(), input_schema: json!({ "type": "object" }) };
        let request = Request {
            model: "m".into(),
            system: Some("Be brief.".into()),
            messages: vec![Message::user("hi")],
            tools: vec![tool].into(),
            max_tokens: 9,
            temperature: Some(0.5),
            format: Some(json!({ "type": "object" })),
            ..Request::default()
        };
        let (theirs, own) = (server(None).body(&request), server(Some("http://127.0.0.1:8080/v1")).body(&request));
        assert_eq!((&theirs["max_completion_tokens"], theirs.get("max_tokens")), (&json!(9), None));
        assert_eq!((&own["max_tokens"], &own["temperature"]), (&json!(9), &json!(0.5)));
        assert!(theirs.get("temperature").is_none());
        assert_eq!(own["messages"][0], json!({ "role": "system", "content": "Be brief." }));
        assert_eq!(own["tools"][0]["function"]["parameters"], json!({ "type": "object" }));
        assert_eq!(own["response_format"]["json_schema"]["schema"], json!({ "type": "object" }));
    }

    #[test]
    fn the_window_is_what_the_server_says() {
        let window = |server: &OpenAi, listed: Value| {
            let model = server.describe(serde_json::from_value(listed).unwrap());
            (model.label, model.context_window, model.max_context_window)
        };
        let own = server(Some("http://127.0.0.1:8080/v1"));
        let file = json!({ "id": "/models/coder.gguf", "meta": { "n_ctx": 8192, "n_ctx_train": 262_144 } });
        assert_eq!(window(&own, file), ("coder".into(), 8192, 8192));
        assert_eq!(window(&own, json!({ "id": "m", "max_model_len": 4096 })).1, 4096);
        assert_eq!(window(&own, json!({ "id": "m" })).1, USUAL_CONTEXT);
        assert_eq!(window(&server(None), json!({ "id": "gpt-5" })).1, THEIR_CONTEXT);
        let chats =
            ["gpt-5", "o3", "gpt-4o-audio-preview", "text-embedding-3-small", "omni-moderation-latest", "tts-1"];
        assert_eq!(chats.into_iter().filter(|id| can_chat(id)).collect::<Vec<_>>(), ["gpt-5", "o3"]);
    }

    fn read(chunks: &[Value]) -> (Vec<Written>, Completion) {
        let (mut answer, mut shown) = (Answer::default(), Vec::new());
        for chunk in chunks {
            answer.read(serde_json::from_value(chunk.clone()).unwrap(), &mut |written| shown.push(written)).unwrap();
        }
        let done = answer.finish(false, &mut |written| shown.push(written));
        (shown, done)
    }

    fn delta(delta: &Value, finish: Option<&str>) -> Value {
        json!({ "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }], "usage": null })
    }

    #[test]
    fn an_answer_with_text_and_two_calls() {
        let call = |index: u8, id: Option<&str>, name: Option<&str>, arguments: &str| {
            let function = json!({ "name": name, "arguments": arguments });
            json!({ "tool_calls": [{ "index": index, "id": id, "type": "function", "function": function }] })
        };
        let usage =
            json!({ "prompt_tokens": 9, "completion_tokens": 4, "prompt_tokens_details": { "cached_tokens": 5 } });
        let (shown, done) = read(&[
            delta(&json!({ "role": "assistant", "content": "" }), None),
            delta(&json!({ "content": "Let me see." }), None),
            delta(&call(0, Some("t1"), Some("read_file"), ""), None),
            delta(&call(0, None, None, "{\"path\":"), None),
            delta(&call(0, None, None, "\"a\"}"), None),
            delta(&call(1, Some(""), Some("list_files"), "{}"), None),
            // As a few servers end an answer that calls something.
            delta(&json!({}), Some("stop")),
            json!({ "choices": [], "usage": usage }),
        ]);
        assert_eq!(done.stop_reason, StopReason::ToolUse);
        assert_eq!(done.usage, Usage { input_tokens: 9, cached_tokens: 5, output_tokens: 4 });
        let [Block::Text { text }, Block::ToolUse { id, input, .. }, Block::ToolUse { id: other, name, .. }] =
            &done.blocks[..]
        else {
            panic!("{:?}", done.blocks)
        };
        assert_eq!((text.as_str(), as_given(id), input), ("Let me see.", "t1", &json!({ "path": "a" })));
        assert!(name == "list_files" && other.starts_with("call_"), "{other}");
        let stops = shown.iter().filter(|written| matches!(written, Written::Stop { .. })).count();
        assert_eq!(stops, 3, "{shown:?}");
    }

    #[test]
    fn a_cut_call_and_a_refusal() {
        let function = json!({ "name": "write_file", "arguments": "{\"path\":\"a" });
        let cut = json!({ "tool_calls": [{ "index": 0, "id": "t1", "function": function }] });
        let (_, done) = read(&[delta(&cut, None), delta(&json!({}), Some("length"))]);
        assert_eq!(done.defects.into_values().collect::<Vec<_>>(), [Defect::CutOff]);
        let (_, done) =
            read(&[delta(&json!({ "refusal": "I can" }), None), delta(&json!({ "refusal": "not." }), Some("stop"))]);
        let refusal = Refusal { explanation: Some("I cannot.".into()), ..Refusal::default() };
        assert_eq!((done.stop_reason, done.refusal), (StopReason::Refusal, Some(refusal)));
        assert_eq!(read(&[delta(&json!({}), Some("content_filter"))]).1.stop_reason, StopReason::Refusal);
    }
}
