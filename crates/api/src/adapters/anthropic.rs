//! Claude, through the official SDK, or anybody else who speaks the Messages
//! API.
//!
//! What Astor keeps is already in the shape of that API, so there is little to
//! translate. The care goes into what these models want back: their thinking,
//! exactly as they wrote it.

use std::time::Duration;

use anthropic::{
    ApiErrorKind, CallError, Client, StreamError,
    streaming::BetaMessageStream,
    types::{
        beta::messages::{
            BetaContentBlockDelta, BetaContentBlockStartEventContentBlock, BetaMessageParam, BetaMessageStreamEvent,
            BetaStopDetails, BetaStopReason, MessageCountTokensParams, MessageCreateParams,
        },
        models::{ModelInfo, ModelInfoLifecycle, ModelListParams},
    },
};
use astor_core::{
    domain::{
        model::{LoadedModel, Model},
        prompt::{Block, Message, Refusal, StopReason, Usage},
        run::Phase,
    },
    ports::{Completion, LanguageModel, ModelError, Models, OnWritten, Request, Urgency, Written},
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{draft::Draft, lately::Lately};
use crate::config::Remote;

const NAME: &str = "Anthropic";

/// Astor shortens long conversations, and changes its instructions when the user
/// does. Thinking that no longer fits what comes before it is then dropped,
/// instead of failing the whole request.
const DROP_WHAT_NO_LONGER_FITS: &str = "thinking-binding-controls-2026-08-01";

/// These models take much more, and charge for it. The user can choose.
const DEFAULT_CONTEXT: u32 = 200_000;
/// Includes what they think before answering.
const LONGEST_ANSWER: u32 = 32_000;
/// The room for a short answer that needs some thought first.
const ROOM_TO_THINK: u32 = 4096;

pub struct Anthropic {
    client: Client,
    known: Lately<Vec<Known>>,
}

/// A model and what it accepts.
#[derive(Debug, Clone)]
struct Known {
    model: Model,
    thinks: bool,
    has_effort: bool,
}

impl Anthropic {
    pub fn new(remote: &Remote) -> anyhow::Result<Self> {
        let builder = match &remote.key {
            Some(key) => Client::builder().api_key(key.reveal()),
            None => Client::builder().without_auth(),
        };
        let builder = match remote.url.as_ref().map(super::Address::to_string) {
            Some(url) => builder.base_url(url),
            None => builder,
        };
        let client = builder.connect_timeout(Duration::from_secs(10)).build()?;
        Ok(Self { client, known: Lately::new() })
    }

    async fn known(&self) -> Result<Vec<Known>, ModelError> {
        let ask = async || {
            let mut pages = self.client.models().list(ModelListParams::new()).auto_pager();
            let mut found = Vec::new();
            while let Some(model) = pages.try_next().await.map_err(|error| failed(&error, ""))? {
                if model.lifecycle != ModelInfoLifecycle::Retired {
                    found.push(describe(&model));
                }
            }
            Ok(found)
        };
        self.known.get(ask, || ModelError::Unreachable(NAME.to_owned())).await
    }

    async fn lookup(&self, id: &str) -> Result<Known, ModelError> {
        let found = self.known().await?.into_iter().find(|known| known.model.id == id);
        found.ok_or_else(|| ModelError::Missing(id.to_owned()))
    }

    async fn stream(
        &self,
        request: &Request,
        answer: &mut Answer,
        on_written: OnWritten<'_>,
    ) -> Result<(), ModelError> {
        let known = self.lookup(&request.model).await?;
        on_written(Written::Phase(Phase::ReadingPrompt));
        let params = params(request, &known);
        let mut stream = match self.client.beta().messages().create_stream(params.clone()).accumulate().await {
            Ok(stream) => stream,
            Err(error) => return Err(self.explain(&error, &params, &known).await),
        };
        while let Some(event) = stream.try_next().await.map_err(|error| broken(&error))? {
            answer.read(event, on_written);
        }
        answer.raw = verbatim(&stream);
        if answer.stop.is_none() { Err(ModelError::Incomplete) } else { Ok(()) }
    }

    /// The API does not say in a code that a prompt is too long, so it is
    /// counted.
    async fn explain(&self, error: &CallError, params: &MessageCreateParams, known: &Known) -> ModelError {
        if matches!(error, CallError::Api(error) if error.kind() == ApiErrorKind::BadRequest) {
            let count = self.client.beta().messages().count_tokens(MessageCountTokensParams::from(params)).await;
            if count.is_ok_and(|count| count.input_tokens > i64::from(known.model.max_context_window)) {
                return ModelError::ContextOverflow;
            }
        }
        failed(error, &known.model.id)
    }
}

fn describe(info: &ModelInfo) -> Known {
    let number = |value: Option<i64>| value.and_then(|value| u32::try_from(value).ok());
    let max_context_window = number(info.max_input_tokens).unwrap_or(DEFAULT_CONTEXT);
    let context_window = max_context_window.min(DEFAULT_CONTEXT);
    let capabilities = info.capabilities.as_ref();
    let model = Model {
        id: info.id.clone(),
        label: info.display_name.clone(),
        context_window,
        default_context_window: context_window,
        max_context_window,
        max_output_tokens: number(info.max_tokens).unwrap_or(LONGEST_ANSWER).min(LONGEST_ANSWER),
        sees: capabilities.is_some_and(|can| can.image_input.supported),
        ..Model::default()
    };
    Known {
        model,
        thinks: capabilities.is_some_and(|can| can.thinking.types.adaptive.supported),
        has_effort: capabilities.is_some_and(|can| can.effort.supported),
    }
}

/// Nothing about how random the answer is: the current models decide that.
fn params(request: &Request, known: &Known) -> MessageCreateParams {
    // Any model may end a turn without a word, and the API refuses a message with
    // nothing in it.
    let messages = request.messages.iter().map(written_as).filter(|message| message["content"] != json!([]));
    let messages = messages.map(BetaMessageParam::from_raw);
    let max_tokens = match request.urgency {
        Urgency::Background if known.thinks => request.max_tokens.max(ROOM_TO_THINK),
        _ => request.max_tokens,
    };
    let mut params = MessageCreateParams::new(request.model.as_str(), messages, i64::from(max_tokens))
        // Each step of the agent repeats all that came before.
        .extra_field("cache_control", json!({ "type": "ephemeral" }));
    if let Some(system) = &request.system {
        params = params.extra_field("system", system.as_str());
    }
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name, "description": tool.description, "input_schema": tool.input_schema,
                    // Files are long, and the user watches them being written.
                    "eager_input_streaming": true,
                })
            })
            .collect();
        params = params.extra_field("tools", tools);
    }
    if !request.stop.is_empty() {
        params = params.stop_sequences(request.stop.clone());
    }
    if known.thinks {
        let binding = json!({ "prefix_mismatch_behavior": "drop_block" });
        params = params
            .add_beta(DROP_WHAT_NO_LONGER_FITS)
            .extra_field("thinking", json!({ "type": "adaptive", "block_binding": binding }));
    }
    let mut output = serde_json::Map::new();
    if let Some(effort) = request.effort.filter(|_| known.has_effort) {
        output.insert("effort".into(), effort.as_str().into());
    }
    if let Some(schema) = &request.format {
        output.insert("format".into(), json!({ "type": "json_schema", "schema": schema }));
    }
    if !output.is_empty() {
        params = params.extra_field("output_config", output);
    }
    params
}

/// What the model wrote goes back as it came, thinking included. The rest is in
/// the shape of the API already.
fn written_as(message: &Message) -> Value {
    let own = message.raw.as_deref().and_then(|raw| serde_json::from_str::<Value>(raw).ok()).filter(Value::is_array);
    let content = own.unwrap_or_else(|| {
        // The API refuses blocks of text with nothing in them, and thinking that it
        // has not signed.
        let is_welcome = |block: &&Block| match block {
            Block::Thinking { .. } => false,
            Block::Text { text } => !text.trim().is_empty(),
            _ => true,
        };
        message.blocks.iter().filter(is_welcome).map(accepted).collect()
    });
    json!({ "role": message.role, "content": content })
}

/// A block with the id of its call in the only signs that the API takes. The call
/// may be of another model, from before the user changed to this one.
fn accepted(block: &Block) -> Value {
    let mut block = json!(block);
    for name in ["id", "tool_use_id"] {
        if let Some(Value::String(id)) = block.get_mut(name) {
            *id = id.replace(|sign: char| !sign.is_ascii_alphanumeric() && !"_-".contains(sign), "_");
        }
    }
    block
}

fn verbatim(stream: &BetaMessageStream) -> Option<String> {
    let message = stream.message_so_far()?;
    serde_json::to_string(&message.content).ok()
}

/// What has been written so far.
#[derive(Default)]
struct Answer {
    draft: Draft,
    stop: Option<StopReason>,
    stop_sequence: Option<String>,
    refusal: Option<Refusal>,
    usage: Usage,
    raw: Option<String>,
}

impl Answer {
    fn read(&mut self, event: BetaMessageStreamEvent, on_written: OnWritten<'_>) {
        match event {
            BetaMessageStreamEvent::MessageStart(start) => {
                let usage = &start.message.usage;
                self.count(Some(usage.input_tokens), usage.cache_read_input_tokens, usage.cache_creation_input_tokens);
            }
            BetaMessageStreamEvent::ContentBlockStart(start) => {
                let block = match start.content_block {
                    BetaContentBlockStartEventContentBlock::Text(block) => Block::Text { text: block.text },
                    BetaContentBlockStartEventContentBlock::ToolUse(block) => {
                        Block::ToolUse { id: block.id, name: block.name, input: json!({}) }
                    }
                    // Thinking, above all. It goes back later, and is not for show.
                    _ => return,
                };
                self.draft.start(start.index, block, on_written);
            }
            BetaMessageStreamEvent::ContentBlockDelta(event) => match event.delta {
                BetaContentBlockDelta::Text(delta) => self.draft.push(event.index, delta.text, on_written),
                BetaContentBlockDelta::InputJson(delta) => {
                    self.draft.push(event.index, delta.partial_json, on_written);
                }
                _ => {}
            },
            BetaMessageStreamEvent::ContentBlockStop(stop) => self.draft.stop(stop.index, on_written),
            BetaMessageStreamEvent::MessageDelta(event) => {
                self.stop = event.delta.stop_reason.as_ref().map(why);
                self.stop_sequence = event.delta.stop_sequence;
                if let Some(BetaStopDetails::Refusal(details)) = event.delta.stop_details {
                    let category = details.category.map(|category| category.as_str().to_owned());
                    self.refusal = Some(Refusal { category, explanation: details.explanation, stage: None });
                }
                if let Some(usage) = event.usage {
                    self.count(usage.input_tokens, usage.cache_read_input_tokens, usage.cache_creation_input_tokens);
                    self.usage.output_tokens = tokens(Some(usage.output_tokens));
                }
            }
            _ => {}
        }
    }

    /// The API counts what comes from the cache, and what goes to it, apart.
    fn count(&mut self, fresh: Option<i64>, cached: Option<i64>, kept: Option<i64>) {
        if fresh.is_some() {
            self.usage.input_tokens = tokens(fresh) + tokens(cached) + tokens(kept);
            self.usage.cached_tokens = tokens(cached);
        }
    }

    fn finish(self, was_cancelled: bool, on_written: OnWritten<'_>) -> Completion {
        let stop = if was_cancelled { StopReason::Cancelled } else { self.stop.unwrap_or(StopReason::EndTurn) };
        let done = self.draft.finish(stop, self.raw, on_written);
        Completion { stop_sequence: self.stop_sequence, refusal: self.refusal, usage: self.usage, ..done }
    }
}

fn tokens(count: Option<i64>) -> u32 {
    count.and_then(|count| u32::try_from(count).ok()).unwrap_or(0)
}

fn why(reason: &BetaStopReason) -> StopReason {
    match reason {
        BetaStopReason::ToolUse => StopReason::ToolUse,
        BetaStopReason::MaxTokens | BetaStopReason::ModelContextWindowExceeded => StopReason::MaxTokens,
        BetaStopReason::Refusal => StopReason::Refusal,
        _ => StopReason::EndTurn,
    }
}

#[async_trait]
impl LanguageModel for Anthropic {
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
impl Models for Anthropic {
    async fn installed(&self) -> Result<Vec<Model>, ModelError> {
        Ok(self.known().await?.into_iter().map(|known| known.model).collect())
    }

    async fn find(&self, id: &str) -> Result<Model, ModelError> {
        Ok(self.lookup(id).await?.model)
    }

    async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError> {
        Ok(Vec::new())
    }

    async fn unload(&self, _: &str) -> Result<(), ModelError> {
        Ok(())
    }
}

fn failed(error: &CallError, model: &str) -> ModelError {
    let error = match error {
        CallError::Api(error) => error,
        CallError::Timeout(_) | CallError::Connection(_) => {
            tracing::warn!(%error, "{NAME} is not answering");
            return ModelError::Unreachable(NAME.to_owned());
        }
        other => return ModelError::Upstream(other.to_string()),
    };
    tracing::warn!(%error, request = error.request_id(), "{NAME} refused a request");
    sort(error.kind(), error.message(), model)
}

fn broken(error: &StreamError) -> ModelError {
    tracing::warn!(%error, "lost {NAME} in the middle of an answer");
    match error {
        StreamError::Event(error) => sort(error.kind(), error.message(), ""),
        _ => ModelError::Incomplete,
    }
}

fn sort(kind: ApiErrorKind, message: Option<&str>, model: &str) -> ModelError {
    match kind {
        ApiErrorKind::Authentication | ApiErrorKind::PermissionDenied | ApiErrorKind::PaymentRequired => {
            ModelError::Unauthorized(NAME.to_owned())
        }
        ApiErrorKind::RateLimit | ApiErrorKind::Overloaded | ApiErrorKind::ServiceUnavailable => {
            ModelError::Busy(NAME.to_owned())
        }
        ApiErrorKind::NotFound => ModelError::Missing(model.to_owned()),
        _ => ModelError::Upstream(message.unwrap_or("no reason was given").to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use astor_core::domain::{conversation::Effort, prompt::Role};

    use super::*;

    fn known(thinks: bool) -> Known {
        Known { model: Model::named("claude"), thinks, has_effort: thinks }
    }

    fn sent(request: &Request, known: &Known) -> Value {
        serde_json::to_value(params(request, known)).unwrap()
    }

    #[test]
    fn a_request_says_only_what_the_model_accepts() {
        let request = Request {
            model: "claude".into(),
            system: Some("Be brief.".into()),
            messages: vec![Message::user("hi"), Message { role: Role::Assistant, ..Message::user("\n") }],
            max_tokens: 32,
            effort: Some(Effort::High),
            temperature: Some(0.2),
            urgency: Urgency::Background,
            ..Request::default()
        };
        let body = sent(&request, &known(true));
        assert_eq!(body["output_config"], json!({ "effort": "high" }));
        assert_eq!(body["thinking"]["type"], "adaptive");
        assert_eq!((&body["max_tokens"], &body["system"]), (&json!(ROOM_TO_THINK), &json!("Be brief.")));
        let asked = json!([{ "role": "user", "content": [{ "type": "text", "text": "hi" }] }]);
        assert_eq!(body["messages"], asked, "without the empty one");
        let body = sent(&request, &known(false));
        assert_eq!(body["max_tokens"], 32);
        for absent in ["thinking", "output_config", "temperature", "tools", "stop_sequences"] {
            assert!(body.get(absent).is_none(), "{absent}");
        }
    }

    #[test]
    fn thinking_goes_back_as_it_came() {
        let own = json!([
            { "type": "thinking", "thinking": "", "signature": "abc" },
            { "type": "text", "text": "hi" }
        ]);
        let message = |raw| Message { role: Role::Assistant, blocks: vec![Block::text("hi")], raw };
        assert_eq!(written_as(&message(Some(own.to_string())))["content"], own);
        for other in [None, Some("hi<|im_end|>".to_owned()), Some("7".to_owned())] {
            assert_eq!(written_as(&message(other))["content"], json!([{ "type": "text", "text": "hi" }]));
        }
    }

    #[test]
    fn a_call_of_another_model_goes_with_an_id_that_is_accepted() {
        let id = "functions.read_file:0__1a2b3c4d".to_owned();
        let call = Block::ToolUse { id: id.clone(), name: "read_file".into(), input: json!({ "id": "a.b" }) };
        let result = Block::ToolResult { tool_use_id: id, content: "a.b:c".into(), is_error: false };
        let block =
            |block| written_as(&Message { role: Role::User, blocks: vec![block], raw: None })["content"][0].clone();
        let (call, result) = (block(call), block(result));
        assert_eq!((&call["id"], &call["id"]), (&json!("functions_read_file_0__1a2b3c4d"), &result["tool_use_id"]));
        assert_eq!((&call["input"]["id"], &result["content"]), (&json!("a.b"), &json!("a.b:c")));
    }

    /// Reads a stream, and tells what was shown and what came out.
    fn read(events: &[Value]) -> (Vec<Written>, Completion) {
        let (mut answer, mut shown) = (Answer::default(), Vec::new());
        for event in events {
            answer.read(serde_json::from_value(event.clone()).unwrap(), &mut |written| shown.push(written));
        }
        let done = answer.finish(false, &mut |written| shown.push(written));
        (shown, done)
    }

    fn call(json: &str) -> [Value; 2] {
        let block = json!({ "type": "tool_use", "id": "t1", "name": "read_file", "input": {} });
        [
            json!({ "type": "content_block_start", "index": 1, "content_block": block }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": json } }),
        ]
    }

    fn end(reason: &str) -> Value {
        let usage = json!({ "output_tokens": 9, "input_tokens": 2, "cache_read_input_tokens": 30, "cache_creation_input_tokens": 4 });
        json!({ "type": "message_delta", "delta": { "stop_reason": reason, "stop_sequence": null }, "usage": usage })
    }

    #[test]
    fn a_call_after_some_thinking_is_the_first_thing_to_show() {
        let thinking = json!({ "type": "thinking", "thinking": "", "signature": "" });
        let [start, delta] = call(r#"{"path":"a"}"#);
        let (shown, done) = read(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": thinking }),
            json!({ "type": "content_block_stop", "index": 0 }),
            start,
            delta,
            json!({ "type": "content_block_stop", "index": 1 }),
            end("tool_use"),
        ]);
        let call = Block::ToolUse { id: "t1".into(), name: "read_file".into(), input: json!({ "path": "a" }) };
        assert_eq!((done.blocks, done.stop_reason, done.defects.len()), (vec![call], StopReason::ToolUse, 0));
        assert_eq!(done.usage, Usage { input_tokens: 36, cached_tokens: 30, output_tokens: 9 });
        assert!(matches!(&shown[..], [_, Written::Start { index: 0, .. }, _, Written::Stop { index: 0 }]), "{shown:?}");
    }

    #[test]
    fn a_refusal_says_why() {
        let details = json!({ "type": "refusal", "category": "cyber", "explanation": "It could do harm." });
        let delta = json!({ "stop_reason": "refusal", "stop_sequence": null, "stop_details": details });
        let (_, done) = read(&[json!({ "type": "message_delta", "delta": delta, "usage": { "output_tokens": 0 } })]);
        let refusal =
            Refusal { category: Some("cyber".into()), explanation: Some("It could do harm.".into()), stage: None };
        assert_eq!((done.stop_reason, done.refusal), (StopReason::Refusal, Some(refusal)));
    }
}
