//! `POST /v1/messages`: stateless inference in the wire format of the Messages
//! API, so existing SDKs and tools can use the local models too.

use std::{convert::Infallible, sync::Arc, time::Duration};

use astor_core::{
    domain::{
        Problem,
        budget::{self, Budget},
        conversation::Effort,
        model::Model,
        prompt::{Block, Message, Role, StopReason, Tool},
    },
    ports::{Completion, ModelError, Models as _, Request, Written},
};
use axum::{
    Extension, Json as Answer,
    extract::State,
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::{StreamExt as _, wrappers::UnboundedReceiverStream};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use super::{
    App,
    error::{ApiError, ApiResult, name},
    extract::Json,
};

/// What the model reads. Anything else that the API knows and that makes no
/// difference here, such as `metadata` and `cache_control`, is accepted.
#[derive(Deserialize)]
pub struct Prompt {
    model: String,
    messages: Vec<InputMessage>,
    system: Option<Content>,
    #[serde(default)]
    tools: Vec<Tool>,
    tool_choice: Option<ToolChoice>,
}

#[derive(Deserialize)]
pub struct Body {
    #[serde(flatten)]
    prompt: Prompt,
    max_tokens: u32,
    #[serde(default)]
    stream: bool,
    temperature: Option<f32>,
    top_p: Option<f32>,
    #[serde(default)]
    stop_sequences: Vec<String>,
    thinking: Option<Thinking>,
    #[serde(default)]
    output_config: OutputConfig,
}

/// Whether the model should think before it answers.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Thinking {
    Enabled {
        budget_tokens: Option<u32>,
        display: Option<String>,
    },
    Adaptive {
        display: Option<String>,
    },
    /// `disabled`, by any of its names.
    #[serde(other)]
    Disabled,
}

impl Thinking {
    /// For how long, unless that was left to the effort.
    fn tokens(asked: Option<&Self>, effort: Effort, has_tools: bool) -> u32 {
        match asked {
            // With functions to choose from, a model that knows no other way would
            // do it aloud. This is as little as it can do with.
            Some(Self::Disabled) if has_tools => Effort::Low.thinking_tokens(),
            Some(Self::Disabled) => 0,
            Some(Self::Enabled { budget_tokens: Some(tokens), .. }) => *tokens,
            // A model that thinks also does it when nobody says anything.
            _ => effort.thinking_tokens(),
        }
    }

    /// Whether to give what the model thinks along with the answer.
    fn is_shown(asked: Option<&Self>) -> bool {
        match asked {
            Some(Self::Enabled { display, .. } | Self::Adaptive { display }) => display.as_deref() != Some("omitted"),
            Some(Self::Disabled) | None => false,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OutputConfig {
    effort: Option<EffortLevel>,
    format: Option<Format>,
}

/// The API has one more step than Astor.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum EffortLevel {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl From<EffortLevel> for Effort {
    fn from(level: EffortLevel) -> Self {
        match level {
            EffortLevel::Low => Self::Low,
            EffortLevel::Medium => Self::Medium,
            EffortLevel::High | EffortLevel::Xhigh => Self::High,
            EffortLevel::Max => Self::Max,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Format {
    JsonSchema { schema: Value },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToolChoice {
    Auto,
    None,
    #[serde(other)]
    Forced,
}

#[derive(Deserialize)]
struct InputMessage {
    role: Role,
    content: Content,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Value>),
}

impl Content {
    fn blocks(self) -> ApiResult<Vec<Block>> {
        /// Only who serves the model that thought it knows what it was.
        fn is_secret(block: &Value) -> bool {
            block["type"] == "redacted_thinking" || (block["type"] == "thinking" && block["thinking"] == "")
        }
        match self {
            Self::Text(text) => Ok(vec![Block::text(text)]),
            Self::Blocks(blocks) => blocks.into_iter().filter(|block| !is_secret(block)).map(block).collect(),
        }
    }

    fn text(self) -> ApiResult<String> {
        let texts: Vec<String> = self
            .blocks()?
            .into_iter()
            .filter_map(|block| match block {
                Block::Text { text } => Some(text),
                _ => None,
            })
            .collect();
        Ok(texts.join("\n\n"))
    }
}

fn block(mut value: Value) -> ApiResult<Block> {
    // Tool results may nest their own list of text blocks.
    if value.get("type").and_then(Value::as_str) == Some("tool_result") {
        let content = match value.get_mut("content").map(Value::take) {
            Some(Value::String(text)) => text,
            Some(Value::Array(parts)) => Content::Blocks(parts).text()?,
            _ => String::new(),
        };
        value["content"] = content.into();
    }
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("?").to_owned();
    let refused = |_| ApiError(Problem::invalid("invalid_request", format!("Content block not accepted: {kind}.")));
    serde_json::from_value(value).map_err(refused)
}

fn refuse(message: &str) -> ApiError {
    Problem::invalid("invalid_request", message).into()
}

impl Prompt {
    fn read(self, model: &Model) -> ApiResult<Request> {
        let messages = self
            .messages
            .into_iter()
            .map(|message| Ok(Message { role: message.role, blocks: message.content.blocks()?, raw: None }))
            .collect::<ApiResult<Vec<_>>>()?;
        if messages.last().is_none_or(|message| message.role != Role::User) {
            return Err(refuse("The last message must be from the user."));
        }
        let mut blocks = messages.iter().flat_map(|message| &message.blocks);
        if !model.sees && blocks.any(|block| matches!(block, Block::Image { .. })) {
            return Err(refuse("This model does not take pictures."));
        }
        let tools = match self.tool_choice {
            Some(ToolChoice::None) => Vec::new(),
            // Neither the local models nor the current ones of Claude can be made to.
            Some(ToolChoice::Forced) => {
                return Err(refuse("A model cannot be forced to use a tool. Use auto and ask for it in the prompt."));
            }
            Some(ToolChoice::Auto) | None => self.tools,
        };
        Ok(Request {
            model: model.id.clone(),
            context_window: model.context_window,
            system: self.system.map(Content::text).transpose()?,
            tools: tools.into(),
            messages,
            ..Request::default()
        })
    }
}

/// Before sending something long. The local models only count what they read,
/// so this is an estimate.
pub async fn count(State(app): State<Arc<App>>, Json(prompt): Json<Prompt>) -> ApiResult<Answer<Value>> {
    let model = app.settings.load().await?.apply_to(app.gateway.find(&prompt.model).await?);
    let request = prompt.read(&model)?;
    let tokens = Budget::new(&model, 100, Effort::default()).tokens(length(&request));
    Ok(Answer(json!({ "input_tokens": tokens })))
}

fn length(request: &Request) -> usize {
    budget::size(request.system.as_deref().unwrap_or_default(), &request.tools, &request.messages)
}

pub async fn create(
    State(app): State<Arc<App>>,
    Extension(request_id): Extension<RequestId>,
    Json(body): Json<Body>,
) -> ApiResult<Response> {
    let settings = app.settings.load().await?;
    let model = settings.apply_to(app.gateway.find(&body.prompt.model).await?);
    let effort: Option<Effort> = body.output_config.effort.map(Into::into);
    let request = body.prompt.read(&model)?;
    let budget = Budget::new(&model, 100, effort.unwrap_or_default());
    // What it thinks counts as part of the answer, and must not be all of it.
    let has_tools = !request.tools.is_empty();
    let wanted = Thinking::tokens(body.thinking.as_ref(), effort.unwrap_or_default(), has_tools);
    let wanted = wanted.min(body.max_tokens / 2);
    let request = Request {
        max_tokens: body.max_tokens,
        thinking_tokens: budget.thinking_tokens(wanted, length(&request)),
        effort,
        temperature: body.temperature,
        top_p: body.top_p,
        stop: body.stop_sequences,
        format: body.output_config.format.map(|Format::JsonSchema { schema }| schema),
        linger: settings.linger(),
        ..request
    };
    let mut wire = Wire { shows_thinking: Thinking::is_shown(body.thinking.as_ref()), hidden: 0 };
    let id = format!("msg_{}", Uuid::now_v7().simple());
    // A long answer must not hold the shutdown.
    let cancel = app.closing.child_token();
    if !body.stream {
        let done = whole(app.model.complete(request, &cancel, &mut |_| {}).await?)?;
        return Ok(Answer(envelope(&id, &model.id, Some((&done, &wire)))).into_response());
    }

    let (sender, events) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let send = |kind: &str, data: Value| {
            let _ = sender.send(SseEvent::default().event(kind).data(data.to_string()));
        };
        send("message_start", json!({ "type": "message_start", "message": envelope(&id, &model.id, None) }));
        // Nobody is waiting for the rest once the client hangs up.
        let guard = cancel.clone();
        let watcher = sender.clone();
        let hangup = tokio::spawn(async move {
            watcher.closed().await;
            guard.cancel();
        });
        let result = app
            .model
            .complete(request, &cancel, &mut |written| {
                if let Some((kind, data)) = wire.encode(written) {
                    send(kind, data);
                }
            })
            .await;
        hangup.abort();
        match result.and_then(whole) {
            Ok(done) => {
                send("message_delta", json!({ "type": "message_delta", "delta": ending(&done), "usage": done.usage }));
                send("message_stop", json!({ "type": "message_stop" }));
            }
            Err(error) => send("error", ApiError::from(error).body(name(&request_id))),
        }
    });
    let stream = UnboundedReceiverStream::new(events).map(Ok::<_, Infallible>);
    let ping = SseEvent::default().event("ping").data(r#"{"type":"ping"}"#);
    // A model may take minutes to load, and to read.
    let keep_alive = KeepAlive::new().interval(Duration::from_secs(10)).event(ping);
    Ok(Sse::new(stream).keep_alive(keep_alive).into_response())
}

/// Clients would take half of an answer for all of it.
fn whole(done: Completion) -> Result<Completion, ModelError> {
    if done.stop_reason == StopReason::Cancelled { Err(ModelError::Incomplete) } else { Ok(done) }
}

/// Why the model stopped, in the words of the API.
fn ending(done: &Completion) -> Value {
    let reason = match done.stop_reason {
        _ if done.stop_sequence.is_some() => "stop_sequence",
        // The API has no name for it, and what was written is as incomplete.
        StopReason::Repetition => StopReason::MaxTokens.as_str(),
        reason => reason.as_str(),
    };
    json!({ "stop_reason": reason, "stop_sequence": done.stop_sequence, "stop_details": done.refusal })
}

fn envelope(id: &str, model: &str, done: Option<(&Completion, &Wire)>) -> Value {
    let mut message = json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": done.map_or_default(|(done, wire)| wire.content(&done.blocks)),
        "stop_reason": null,
        "stop_sequence": null,
        "stop_details": null,
        "usage": done.map_or_default(|(done, _)| done.usage),
    });
    if let (Some((done, _)), Some(message)) = (done, message.as_object_mut()) {
        message.extend(ending(done).as_object().cloned().unwrap_or_default());
    }
    message
}

/// An answer as a client gets it. Who did not ask for what the model thinks finds no
/// trace of it.
struct Wire {
    shows_thinking: bool,
    /// The blocks that were left out so far, which come before the others.
    hidden: usize,
}

impl Wire {
    fn content(&self, blocks: &[Block]) -> Vec<Value> {
        let is_shown = |block: &&Block| self.shows_thinking || !matches!(block, Block::Thinking { .. });
        blocks.iter().filter(is_shown).map(Self::block).collect()
    }

    fn block(block: &Block) -> Value {
        match block {
            // Clients expect a signature, which is of use only to who gives it.
            Block::Thinking { thinking, .. } => json!({ "type": "thinking", "thinking": thinking, "signature": "" }),
            other => json!(other),
        }
    }

    fn encode(&mut self, written: Written) -> Option<(&'static str, Value)> {
        let hidden = self.hidden;
        let delta =
            |index: usize, delta| json!({ "type": "content_block_delta", "index": index - hidden, "delta": delta });
        Some(match written {
            Written::Phase(_) => return None,
            Written::Start { block: Block::Thinking { .. }, .. } if !self.shows_thinking => {
                self.hidden += 1;
                return None;
            }
            Written::Thinking { .. } if !self.shows_thinking => return None,
            Written::Stop { index } if index < hidden => return None,
            Written::Start { index, block } => {
                let block = Self::block(&block);
                let start = json!({ "type": "content_block_start", "index": index - hidden, "content_block": block });
                ("content_block_start", start)
            }
            Written::Thinking { index, text } => {
                ("content_block_delta", delta(index, json!({ "type": "thinking_delta", "thinking": text })))
            }
            Written::Text { index, text } => {
                ("content_block_delta", delta(index, json!({ "type": "text_delta", "text": text })))
            }
            Written::Input { index, json } => {
                ("content_block_delta", delta(index, json!({ "type": "input_json_delta", "partial_json": json })))
            }
            Written::Stop { index } => {
                ("content_block_stop", json!({ "type": "content_block_stop", "index": index - hidden }))
            }
        })
    }
}
