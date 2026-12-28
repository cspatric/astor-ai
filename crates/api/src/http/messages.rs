//! `POST /v1/messages`: stateless inference in the wire format of the Messages
//! API, so existing SDKs and tools can use the local models too.

use std::{convert::Infallible, sync::Arc};

use astor_core::{
    domain::{
        Problem,
        prompt::{Block, Message, Role, Tool},
    },
    ports::{Completion, LanguageModel as _, Models as _, Request, Written},
};
use axum::{
    Json as Answer,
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
use uuid::Uuid;

use super::{
    App,
    error::{ApiError, ApiResult},
    extract::Json,
};

#[derive(Deserialize)]
pub struct Body {
    model: String,
    messages: Vec<InputMessage>,
    max_tokens: u32,
    #[serde(default)]
    system: Option<Content>,
    #[serde(default)]
    tools: Vec<Tool>,
    #[serde(default)]
    stream: bool,
    temperature: Option<f32>,
    top_p: Option<f32>,
    #[serde(default)]
    stop_sequences: Vec<String>,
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
        match self {
            Self::Text(text) => Ok(vec![Block::text(text)]),
            Self::Blocks(blocks) => blocks.into_iter().map(block).collect(),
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

pub async fn create(State(app): State<Arc<App>>, Json(body): Json<Body>) -> ApiResult<Response> {
    let settings = app.settings.load().await?;
    let model = settings.apply_to(app.gateway.find(&body.model).await?);
    let messages = body
        .messages
        .into_iter()
        .map(|message| Ok(Message { role: message.role, blocks: message.content.blocks()?, raw: None }))
        .collect::<ApiResult<Vec<_>>>()?;
    if messages.last().is_none_or(|message| message.role != Role::User) {
        return Err(Problem::invalid("invalid_request", "The last message must be from the user.").into());
    }
    let name = model.id.clone();
    let id = format!("msg_{}", Uuid::now_v7().simple());
    let request = Request {
        model: model.id,
        context_window: model.context_window,
        system: body.system.map(Content::text).transpose()?,
        tools: body.tools.into(),
        messages,
        max_tokens: body.max_tokens,
        temperature: body.temperature,
        top_p: body.top_p,
        stop: body.stop_sequences,
        linger: settings.linger(),
        ..Request::default()
    };
    // A long answer must not hold the shutdown.
    let cancel = app.closing.child_token();
    if !body.stream {
        let done = app.gateway.complete(request, &cancel, &mut |_| {}).await?;
        return Ok(Answer(envelope(&id, &name, Some(&done))).into_response());
    }

    let (sender, events) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let send = |kind: &str, data: Value| {
            let _ = sender.send(SseEvent::default().event(kind).data(data.to_string()));
        };
        send("message_start", json!({ "type": "message_start", "message": envelope(&id, &name, None) }));
        // Nobody is waiting for the rest once the client hangs up.
        let guard = cancel.clone();
        let watcher = sender.clone();
        let hangup = tokio::spawn(async move {
            watcher.closed().await;
            guard.cancel();
        });
        let result = app
            .gateway
            .complete(request, &cancel, &mut |written| {
                if let Some((kind, data)) = encode(written) {
                    send(kind, data);
                }
            })
            .await;
        hangup.abort();
        match result {
            Ok(done) => {
                // Ollama does not say which of the sequences it stopped at.
                let delta = json!({ "stop_reason": done.stop_reason, "stop_sequence": null });
                send("message_delta", json!({ "type": "message_delta", "delta": delta, "usage": done.usage }));
                send("message_stop", json!({ "type": "message_stop" }));
            }
            Err(error) => send("error", ApiError::from(error).body()),
        }
    });
    let stream = UnboundedReceiverStream::new(events).map(Ok::<_, Infallible>);
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()).into_response())
}

fn envelope(id: &str, model: &str, done: Option<&Completion>) -> Value {
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": done.map_or(&[][..], |done| &done.blocks),
        "stop_reason": done.map(|done| done.stop_reason),
        "stop_sequence": null,
        "usage": done.map_or_default(|done| done.usage),
    })
}

fn encode(written: Written) -> Option<(&'static str, Value)> {
    let delta = |index, delta| json!({ "type": "content_block_delta", "index": index, "delta": delta });
    Some(match written {
        Written::Phase(_) => return None,
        Written::Start { index, block } => {
            ("content_block_start", json!({ "type": "content_block_start", "index": index, "content_block": block }))
        }
        Written::Text { index, text } => {
            ("content_block_delta", delta(index, json!({ "type": "text_delta", "text": text })))
        }
        Written::Input { index, json } => {
            ("content_block_delta", delta(index, json!({ "type": "input_json_delta", "partial_json": json })))
        }
        Written::Stop { index } => ("content_block_stop", json!({ "type": "content_block_stop", "index": index })),
    })
}
