//! The models that Ollama serves.
//!
//! Prompts are rendered here instead of by Ollama, which would drop the start
//! of a long conversation without a word and does not know how these models
//! slip. Rendering them the same way every time also lets it reuse what it has
//! already read.

mod assembler;
mod parser;
mod prompt;
mod repetition;

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use astor_core::{
    domain::{
        model::{LoadedModel, Model},
        prompt::{Block, StopReason, Usage},
        run::Phase,
    },
    ports::{Completion, LanguageModel, ModelError, Models, OnWritten, Request, Written},
};
use async_trait::async_trait;
use futures_util::future::OptionFuture;
use reqwest::{Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use self::{
    assembler::{Assembled, Assembler},
    prompt::Dialect,
};
use super::{
    Endpoint, Seat,
    lines::{LineError, Lines},
};

const NAME: &str = "Ollama";
const DEFAULT_CONTEXT: u32 = 8192;
const LONGEST_ANSWER: u32 = 8192;
const QUICK: Duration = Duration::from_secs(10);

pub struct Ollama {
    endpoint: Endpoint,
    /// What each model is like, by digest: under the same one it never changes.
    /// `None` marks a model whose format this project does not speak.
    known: Mutex<HashMap<String, Option<Described>>>,
    /// Shares the graphics card. A model takes all the room it finds there, so
    /// the voice has to go in first. The room is then kept, even if it leaves.
    voice: Option<Seat>,
    /// Served by the same program, but it is not one of the models: it takes no
    /// room on the graphics card, and nobody but the guardrails uses it.
    judge: String,
}

#[derive(Debug, Clone)]
struct Described {
    model: Model,
    dialect: Dialect,
}

#[derive(Debug, Serialize)]
#[allow(clippy::struct_excessive_bools, reason = "as Ollama has it")]
struct Generate<'a> {
    model: &'a str,
    prompt: &'a str,
    raw: bool,
    stream: bool,
    /// Fail loudly on overflow instead of silently dropping the conversation.
    truncate: bool,
    shift: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<&'a Value>,
    /// Seconds in memory after this. Without it, Ollama uses its own idea.
    #[serde(skip_serializing_if = "Option::is_none")]
    keep_alive: Option<u64>,
    options: Options<'a>,
}

#[derive(Debug, Serialize)]
struct Options<'a> {
    num_ctx: u32,
    num_predict: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    repeat_penalty: f32,
    stop: Vec<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Chunk {
    response: String,
    done: bool,
    done_reason: Option<String>,
    prompt_eval_count: u32,
    prompt_eval_cached_count: u32,
    eval_count: u32,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Tags {
    models: Vec<Tag>,
}

#[derive(Deserialize)]
struct Tag {
    name: String,
    digest: String,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize)]
struct Running {
    models: Vec<LoadedModel>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Show {
    parameters: String,
    details: Details,
    model_info: HashMap<String, Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Details {
    parameter_size: String,
    quantization_level: String,
}

impl Ollama {
    pub fn new(endpoint: Endpoint, voice: Option<Seat>, judge: String) -> Self {
        Self { endpoint, known: Mutex::default(), voice, judge }
    }

    /// Installed models whose tool-call format this project speaks.
    async fn described(&self) -> Result<Vec<Described>, ModelError> {
        let tags: Tags = self.ask(self.endpoint.get("/api/tags")).await?;
        let mut found = Vec::new();
        for tag in tags.models {
            found.extend(self.describe(&tag).await?);
        }
        found.sort_by_key(|described| std::cmp::Reverse(described.model.size_bytes));
        Ok(found)
    }

    async fn describe(&self, tag: &Tag) -> Result<Option<Described>, ModelError> {
        let named = |described: Option<Described>| {
            described
                .map(|described| Described { model: Model { id: tag.name.clone(), ..described.model }, ..described })
        };
        if let Some(known) = self.known().get(&tag.digest) {
            return Ok(named(known.clone()));
        }
        let show = self.ask(self.endpoint.post("/api/show").json(&json!({ "model": tag.name }))).await?;
        let described = interpret(tag, &show);
        self.known().insert(tag.digest.clone(), described.clone());
        Ok(described)
    }

    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<String, Option<Described>>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn lookup(&self, id: &str) -> Result<Described, ModelError> {
        let mut found = self.described().await?.into_iter();
        found.find(|described| is_called(&described.model.id, id)).ok_or_else(|| ModelError::Missing(id.to_owned()))
    }

    async fn ask<T: serde::de::DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T, ModelError> {
        let response = request.timeout(QUICK).send().await.map_err(failed)?;
        response.error_for_status().map_err(failed)?.json().await.map_err(failed)
    }

    async fn stream(
        &self,
        request: &Request,
        answer: &mut Answer,
        on_written: OnWritten<'_>,
    ) -> Result<StopReason, ModelError> {
        let Described { model, dialect } = self.lookup(&request.model).await?;
        let prompt = prompt::render(dialect, request.system.as_deref(), &request.tools, &request.messages);
        let loaded = self.loaded().await?;
        if loaded.iter().any(|loaded| loaded.name == model.id) {
            on_written(Written::Phase(Phase::ReadingPrompt));
        } else {
            on_written(Written::Phase(Phase::LoadingModel));
            // Ollama may leave the new model waiting until the old one times
            // out, minutes later. A request still using the old one finishes.
            for other in loaded {
                self.unload(&other.name).await?;
            }
            if let Some(Err(problem)) = OptionFuture::from(self.voice.as_ref().map(Seat::take)).await {
                tracing::warn!("the voice gets no place on the graphics card: {problem}");
            }
        }

        let mut stop = vec!["<|im_start|>", "<|im_end|>", "<|endoftext|>", "<tool_response>"];
        stop.extend(request.stop.iter().map(String::as_str));
        let body = Generate {
            model: &model.id,
            prompt: &prompt,
            raw: true,
            stream: true,
            truncate: false,
            shift: false,
            format: request.format.as_ref(),
            keep_alive: Some(request.linger.as_secs()).filter(|seconds| *seconds > 0),
            options: Options {
                num_ctx: request.context_window,
                num_predict: request.max_tokens,
                temperature: request.temperature,
                top_p: request.top_p,
                // Editing means copying text verbatim, which a penalty works against.
                repeat_penalty: 1.0,
                stop,
            },
        };
        let response = self.endpoint.post("/api/generate").json(&body).send().await.map_err(failed)?;
        let response =
            if response.status().is_success() { response } else { return Err(refused(response, &model.id).await) };
        let mut lines = Lines::new(Box::pin(response.bytes_stream()));
        let mut repetition = repetition::Watch::default();
        while let Some(line) = lines.next::<Chunk>().await {
            let chunk = line.map_err(broken)?;
            if let Some(error) = chunk.error {
                return Err(ModelError::Upstream(error));
            }
            if !chunk.response.is_empty() {
                if answer.raw.is_empty() {
                    on_written(Written::Phase(Phase::Writing));
                }
                answer.push(&chunk.response, on_written);
                if repetition.push(&chunk.response) {
                    return Ok(StopReason::Repetition);
                }
            }
            if chunk.done {
                answer.usage = Usage {
                    input_tokens: chunk.prompt_eval_count,
                    cached_tokens: chunk.prompt_eval_cached_count,
                    output_tokens: chunk.eval_count,
                };
                return Ok(match chunk.done_reason.as_deref() {
                    Some("length") => StopReason::MaxTokens,
                    _ => StopReason::EndTurn,
                });
            }
        }
        Err(ModelError::Incomplete)
    }
}

/// Whether a model answers to this, since the latest version needs no name.
fn is_called(model: &str, name: &str) -> bool {
    model == name || model.strip_suffix(":latest") == Some(name)
}

/// What has been written so far.
struct Answer {
    assembler: Assembler,
    raw: String,
    usage: Usage,
}

impl Answer {
    fn push(&mut self, text: &str, on_written: OnWritten<'_>) {
        self.usage.output_tokens += 1;
        self.raw.push_str(text);
        for written in self.assembler.push(text) {
            on_written(written);
        }
    }

    fn finish(self, stop: StopReason, on_written: OnWritten<'_>) -> Completion {
        let (rest, Assembled { mut blocks, mut defects, clean }) = self.assembler.finish();
        for written in rest {
            on_written(written);
        }
        if matches!(stop, StopReason::Cancelled | StopReason::Repetition) {
            blocks.retain(|block| matches!(block, Block::Text { .. }));
            defects.clear();
        }
        let called = blocks.iter().any(|block| matches!(block, Block::ToolUse { .. }));
        let stop_reason = if called && stop == StopReason::EndTurn { StopReason::ToolUse } else { stop };
        let finished = matches!(stop_reason, StopReason::EndTurn | StopReason::ToolUse);
        Completion {
            blocks,
            defects,
            raw: (clean && finished).then_some(self.raw),
            stop_reason,
            usage: self.usage,
            ..Completion::cancelled()
        }
    }
}

#[async_trait]
impl LanguageModel for Ollama {
    async fn complete(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let may_quote = prompt::shows_calls(request.system.as_deref(), &request.messages);
        let assembler = Assembler::new(request.tools.clone(), may_quote);
        let mut answer = Answer { assembler, raw: String::new(), usage: Usage::default() };
        let stop = tokio::select! {
            biased;
            () = cancel.cancelled() => StopReason::Cancelled,
            stop = self.stream(&request, &mut answer, on_written) => stop?,
        };
        Ok(answer.finish(stop, on_written))
    }
}

#[async_trait]
impl Models for Ollama {
    async fn installed(&self) -> Result<Vec<Model>, ModelError> {
        Ok(self.described().await?.into_iter().map(|described| described.model).collect())
    }

    async fn find(&self, id: &str) -> Result<Model, ModelError> {
        Ok(self.lookup(id).await?.model)
    }

    async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError> {
        let mut running: Running = self.ask(self.endpoint.get("/api/ps")).await?;
        running.models.retain(|model| !is_called(&model.name, &self.judge));
        Ok(running.models)
    }

    async fn unload(&self, id: &str) -> Result<(), ModelError> {
        let body = json!({ "model": id, "keep_alive": 0 });
        self.ask::<Value>(self.endpoint.post("/api/generate").json(&body)).await?;
        Ok(())
    }
}

#[allow(clippy::needless_pass_by_value, reason = "as map_err gives it")]
fn failed(error: reqwest::Error) -> ModelError {
    if error.is_connect() || error.is_timeout() {
        tracing::warn!(%error, "Ollama is not answering");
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
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or_default();
    let message = body["error"].as_str().map_or_else(|| status.to_string(), str::to_owned);
    match status {
        StatusCode::BAD_REQUEST if message.contains("context length") => ModelError::ContextOverflow,
        StatusCode::NOT_FOUND => ModelError::Missing(model.to_owned()),
        _ => ModelError::Upstream(message),
    }
}

fn interpret(tag: &Tag, show: &Show) -> Option<Described> {
    let text = |key: &str| show.model_info.get(key).and_then(Value::as_str);
    let architecture = text("general.architecture")?;
    let dialect = match architecture {
        "qwen3moe" => Dialect::Coder,
        "qwen3next" => Dialect::CoderNext,
        _ => return None,
    };
    let title = text("general.base_model.0.name").or_else(|| text("general.name")).unwrap_or(&tag.name);
    if !title.to_lowercase().contains("coder") && !tag.name.to_lowercase().contains("coder") {
        return None;
    }
    let context_window = show
        .parameters
        .lines()
        .find_map(|line| line.trim().strip_prefix("num_ctx")?.trim().parse().ok())
        .unwrap_or(DEFAULT_CONTEXT);
    let number = |key: &str| show.model_info.get(&format!("{architecture}.{key}")).and_then(Value::as_u64);
    // Keys and values of every attention layer, at 16 bits each. In the hybrid
    // models only one layer in four keeps them.
    let layers = number("block_count").unwrap_or(0) / if dialect == Dialect::CoderNext { 4 } else { 1 };
    let sizes = number("attention.key_length").unwrap_or(0) + number("attention.value_length").unwrap_or(0);
    let context_bytes_per_token = layers * number("attention.head_count_kv").unwrap_or(0) * sizes * 2;
    let max_context_window =
        number("context_length").and_then(|tokens| u32::try_from(tokens).ok()).unwrap_or(context_window);
    let model = Model {
        id: tag.name.clone(),
        label: title
            .split_whitespace()
            .filter(|w| !["Instruct", "A3B", "Abliterated"].contains(w))
            .collect::<Vec<_>>()
            .join(" "),
        parameters: show.details.parameter_size.clone(),
        quantization: show.details.quantization_level.clone(),
        size_bytes: tag.size,
        context_window,
        default_context_window: context_window,
        max_context_window,
        max_output_tokens: LONGEST_ANSWER,
        context_bytes_per_token,
        ..Model::default()
    };
    Some(Described { model, dialect })
}
