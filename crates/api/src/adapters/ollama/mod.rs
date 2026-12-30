//! The models that Ollama serves.
//!
//! Prompts are rendered here instead of by Ollama, which would drop the start
//! of a long conversation without a word and does not know how these models
//! slip. Rendering them the same way every time also lets it reuse what it has
//! already read.

mod answer;
mod assembler;
mod card;
mod dialect;
mod eyes;
mod parser;
mod prompt;
mod repetition;
mod thought;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use astor_core::{
    domain::{
        model::{LoadedModel, Model},
        prompt::{StopReason, Usage},
        run::Phase,
    },
    ports::{Completion, LanguageModel, ModelError, Models, OnWritten, Purpose, Request, Resources, Written},
};
use async_trait::async_trait;
use futures_util::future::OptionFuture;
use reqwest::{Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use self::{
    answer::{Answer, End},
    card::{Described, Tag},
    prompt::pictures,
};
use super::{
    Easel, Endpoint, Seat,
    lines::{LineError, Lines},
};

const NAME: &str = "Ollama";
const QUICK: Duration = Duration::from_secs(10);
/// How long until a model that did not fit on the graphics card is tried there
/// again: what took the room may be gone.
const SECOND_CHANCE: Duration = Duration::from_mins(10);
/// How Ollama, and what it runs, say that something does not fit in memory.
const NO_MEMORY: [&str; 3] = ["out of memory", "requires more system memory", "unable to allocate"];

pub struct Ollama {
    endpoint: Endpoint,
    /// What each model is like, by digest: under the same one it never changes.
    /// `None` marks a model whose format this project does not speak.
    known: Mutex<HashMap<String, Option<Described>>>,
    resources: Arc<dyn Resources>,
    /// The models that did not fit on the graphics card with a window, and when.
    too_large: Mutex<HashMap<(String, u32), Instant>>,
    /// Shares the graphics card. A model takes all the room it finds there, so
    /// the voice has to go in first. The room is then kept, even if it leaves.
    voice: Option<Seat>,
    /// Takes the whole card, and most of the memory, while it paints.
    easel: Option<Easel>,
    /// Served by the same program, but they are not among the models: they take no
    /// room on the graphics card, and nobody can talk to them.
    helpers: Vec<String>,
}

#[derive(Debug, Serialize)]
#[allow(clippy::struct_excessive_bools, reason = "as Ollama has it")]
struct Generate<'a> {
    model: &'a str,
    prompt: &'a str,
    /// What there is to see, each one in base64.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    images: Vec<&'a str>,
    raw: bool,
    /// Whether Ollama takes the thoughts out of the answer, which it does even to a raw
    /// one unless told not to. They are read here, along with all the rest.
    think: bool,
    stream: bool,
    /// Fail loudly on overflow instead of silently dropping the conversation.
    truncate: bool,
    shift: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keep_alive: Option<u64>,
    options: Options<'a>,
}

/// What a model is loaded with. Asked for with anything else later, it would be loaded
/// again.
#[derive(Debug, Serialize)]
struct Shape {
    #[serde(rename = "num_ctx")]
    window: u32,
    /// How many tokens it reads at once.
    #[serde(rename = "num_batch", skip_serializing_if = "Option::is_none")]
    batch: Option<u32>,
    /// How many layers go to the graphics card. Without it, Ollama decides, and
    /// leaves a model that is in memory where it is.
    #[serde(rename = "num_gpu", skip_serializing_if = "Option::is_none")]
    layers: Option<u32>,
}

#[derive(Debug, Serialize)]
struct Options<'a> {
    #[serde(flatten)]
    shape: Shape,
    num_predict: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u32>,
    repeat_penalty: f32,
    presence_penalty: f32,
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
struct Running {
    models: Vec<LoadedModel>,
}

impl Ollama {
    pub fn new(
        endpoint: Endpoint,
        resources: Arc<dyn Resources>,
        voice: Option<Seat>,
        easel: Option<Easel>,
        helpers: Vec<String>,
    ) -> Self {
        let (known, too_large) = (Mutex::default(), Mutex::default());
        Self { endpoint, known, resources, too_large, voice, easel, helpers }
    }

    async fn tags(&self) -> Result<Vec<Tag>, ModelError> {
        Ok(self.ask::<Tags>(self.endpoint.get("/api/tags")).await?.models)
    }

    /// Installed models whose tool-call format this project speaks.
    async fn described(&self) -> Result<Vec<Described>, ModelError> {
        let tags = self.tags().await?;
        let mut found = Vec::new();
        for tag in &tags {
            if !eyes::are_closed(&tag.name) {
                found.extend(self.describe(tag).await?);
            } else if !tags.iter().any(|other| other.name == eyes::owner(&tag.name)) {
                // The user has removed the model, and wants the room on the disk.
                self.forget(&tag.name).await;
            }
        }
        found.sort_by_key(|described| std::cmp::Reverse(described.model.size_bytes));
        Ok(found)
    }

    async fn describe(&self, tag: &Tag) -> Result<Option<Described>, ModelError> {
        // The same model may be there under two names.
        let named = |described: Option<Described>| {
            described.map(|mut described| {
                described.model.id.clone_from(&tag.name);
                described.name.clone_from(&tag.name);
                described
            })
        };
        if let Some(known) = self.known().get(&tag.digest) {
            return Ok(named(known.clone()));
        }
        let show = self.ask(self.endpoint.post("/api/show").json(&json!({ "model": tag.name }))).await?;
        let described = Described::read(tag, &show);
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

    /// What to load for a request: with its eyes closed if there is nothing to see,
    /// unless it is there with them open. Also what is in memory now.
    async fn choose(&self, request: &Request) -> Result<(Described, Vec<LoadedModel>), ModelError> {
        let (mut found, running) = (self.lookup(&request.model).await?, self.running().await?);
        let is_here = |name: &str| running.iter().any(|loaded| loaded.name == name);
        if let Some(rest) = &found.blind
            && pictures(&request.messages).is_empty()
            && !is_here(&found.name)
        {
            let closed = eyes::closed(&found.name);
            let done = if is_here(&closed) { Ok(()) } else { self.close_the_eyes(&closed, rest).await };
            match done {
                Ok(()) => found.name = closed,
                Err(error) => tracing::warn!(%error, model = found.name, "it keeps its eyes open"),
            }
        }
        Ok((found, running))
    }

    /// Gives a name to a model without its eyes, if there is none for that file yet.
    async fn close_the_eyes(&self, name: &str, rest: &str) -> Result<(), ModelError> {
        // It says where a name comes from, once the model itself has been replaced.
        let file = format!("{rest}.gguf");
        if self.tags().await?.iter().any(|tag| tag.name == name && tag.details.parent_model == file) {
            return Ok(());
        }
        let body = json!({ "model": name, "files": { file: format!("sha256:{rest}") }, "stream": false });
        self.ask::<Value>(self.endpoint.post("/api/create").json(&body)).await?;
        tracing::info!(name, "a model can do without its eyes");
        Ok(())
    }

    async fn forget(&self, name: &str) {
        let request = self.endpoint.delete("/api/delete").json(&json!({ "model": name }));
        match request.timeout(QUICK).send().await {
            Ok(_) => tracing::info!(name, "the model that this was for is gone"),
            Err(error) => tracing::warn!(%error, name, "a name for a model that is gone was left"),
        }
    }

    /// What is in memory, by the names that Ollama has.
    async fn running(&self) -> Result<Vec<LoadedModel>, ModelError> {
        let mut running = self.ask::<Running>(self.endpoint.get("/api/ps")).await?.models;
        running.retain(|model| !self.helpers.iter().any(|helper| is_called(&model.name, helper)));
        Ok(running)
    }

    async fn send_away(&self, name: &str) -> Result<(), ModelError> {
        let body = json!({ "model": name, "keep_alive": 0 });
        self.ask::<Value>(self.endpoint.post("/api/generate").json(&body)).await?;
        Ok(())
    }

    async fn ask<T: serde::de::DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T, ModelError> {
        let response = request.timeout(QUICK).send().await.map_err(failed)?;
        response.error_for_status().map_err(failed)?.json().await.map_err(failed)
    }

    /// Asks for an answer, and again for as long as there is more to come.
    async fn stream(
        &self,
        found: &Described,
        request: &Request,
        answer: &mut Answer,
        on_written: OnWritten<'_>,
    ) -> Result<StopReason, ModelError> {
        let prompt = found.dialect.render(request.system.as_deref(), &request.tools, &request.messages);
        loop {
            let end = match self.write(found, request, &prompt, answer, on_written).await {
                // It was not the prompt, but all that came after it.
                Err(ModelError::ContextOverflow) if answer.has_begun() => return Ok(StopReason::MaxTokens),
                end => end?,
            };
            if let Some(stop) = answer.settle(end, on_written) {
                return Ok(stop);
            }
        }
    }

    /// Has the model read up to where the words that are still to come go. When they
    /// have, it goes on from there.
    async fn read_ahead(&self, found: &Described, request: &Request) -> Result<(), ModelError> {
        let prompt = found.dialect.render_open(request.system.as_deref(), &request.tools, &request.messages);
        // It cannot be asked for less than a word.
        self.ask_for(found, request, &prompt, 1, false).await?.bytes().await.map_err(failed)?;
        Ok(())
    }

    /// Has the model for a request in memory, if it is not there already, and makes room
    /// for it. It is asked for nothing else: once this is over, all that is left is to
    /// read.
    async fn load(&self, request: &Request, on_written: OnWritten<'_>) -> Result<Described, ModelError> {
        let (found, running) = self.choose(request).await?;
        let here = running.iter().find(|loaded| loaded.name == found.name);
        let is_ready = match here {
            Some(here) => !(request.aloud && self.is_in_the_way(here).await),
            None => false,
        };
        if !is_ready {
            on_written(Written::Phase(Phase::LoadingModel));
            OptionFuture::from(self.easel.as_ref().map(Easel::idle)).await;
            // Ollama may leave the new model waiting until the old one times out,
            // minutes later. A request still using the old one finishes.
            for other in running {
                self.send_away(&other.name).await?;
            }
            self.place(&found, request).await?;
        }
        on_written(Written::Phase(Phase::ReadingPrompt));
        Ok(found)
    }

    /// Loads a model where it works best.
    async fn place(&self, found: &Described, request: &Request) -> Result<(), ModelError> {
        if !request.aloud && self.may_have_it_all(found, request.context_window).await {
            match self.start(found, request, Some(found.layers)).await {
                // It was worth a try.
                Err(ModelError::NoMemory(_)) => {
                    tracing::info!(model = found.name, "it does not fit on the graphics card");
                    self.too_large().insert((found.name.clone(), request.context_window), Instant::now());
                }
                done => return done,
            }
        }
        self.seat_the_voice().await;
        self.start(found, request, None).await
    }

    /// `layers` is how many of them go to the graphics card, or nothing for Ollama to
    /// decide.
    async fn start(&self, found: &Described, request: &Request, layers: Option<u32>) -> Result<(), ModelError> {
        let shape = Shape { layers, ..shape(found, request) };
        let body = json!({
            "model": found.name,
            // Without any, it is only loaded.
            "prompt": "",
            "raw": true,
            "think": false,
            "keep_alive": stay(request),
            "options": shape,
        });
        self.generate(&found.model.id, &body).await?.bytes().await.map_err(failed)?;
        Ok(())
    }

    /// Whether a voice that is about to speak finds no place because of this one.
    async fn is_in_the_way(&self, loaded: &LoadedModel) -> bool {
        loaded.is_on_the_card() && self.resources.look().await.card.is_some_and(|card| card.is_taken_by(loaded))
    }

    /// Whether to try a model with nothing outside of the graphics card, where it
    /// writes about twice as fast. Ollama is more careful than it has to be, and
    /// whether it fits is only known by trying. With its eyes open it would only do so
    /// without them on the card, and take five times as long to look at a picture.
    async fn may_have_it_all(&self, found: &Described, window: u32) -> bool {
        if found.blind.is_some() && !eyes::are_closed(&found.name) {
            return false;
        }
        let tried = self.too_large().get(&(found.name.clone(), window)).copied();
        if tried.is_some_and(|when| when.elapsed() < SECOND_CHANCE) {
            return false;
        }
        let card = self.resources.look().await.card;
        card.is_some_and(|card| !card.voice && card.is_just_enough_for(found.model.size_bytes))
    }

    fn too_large(&self) -> std::sync::MutexGuard<'_, HashMap<(String, u32), Instant>> {
        self.too_large.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn seat_the_voice(&self) {
        if let Some(Err(problem)) = OptionFuture::from(self.voice.as_ref().map(Seat::take)).await {
            tracing::warn!("the voice gets no place on the graphics card: {problem}");
        }
    }

    async fn generate(&self, model: &str, body: &(impl Serialize + Sync)) -> Result<Response, ModelError> {
        let response = self.endpoint.post("/api/generate").json(body).send().await.map_err(failed)?;
        if response.status().is_success() { Ok(response) } else { Err(refused(response, model).await) }
    }

    /// Has a model that is loaded write up to `room` tokens after a prompt.
    async fn ask_for(
        &self,
        found: &Described,
        request: &Request,
        prompt: &str,
        room: u32,
        thinks: bool,
    ) -> Result<Response, ModelError> {
        let sampling = found.sampling(thinks);
        let mut stop = found.dialect.stops().to_vec();
        stop.extend(request.stop.iter().map(String::as_str));
        let body = Generate {
            model: &found.name,
            prompt,
            images: if found.model.sees { pictures(&request.messages) } else { Vec::new() },
            raw: true,
            think: false,
            stream: true,
            truncate: false,
            shift: false,
            format: request.format.as_ref(),
            keep_alive: stay(request),
            options: Options {
                shape: shape(found, request),
                num_predict: room,
                temperature: request.temperature.or(sampling.temperature),
                top_p: request.top_p.or(sampling.top_p),
                top_k: sampling.top_k,
                // Editing means copying text verbatim, which a penalty works against.
                // A model that gets stuck is stopped here instead.
                repeat_penalty: 1.0,
                presence_penalty: 0.0,
                stop,
            },
        };
        self.generate(&found.model.id, &body).await
    }

    /// One request, which goes on from what the answer already has.
    async fn write(
        &self,
        found: &Described,
        request: &Request,
        prompt: &str,
        answer: &mut Answer,
        on_written: OnWritten<'_>,
    ) -> Result<End, ModelError> {
        let prompt = format!("{prompt}{}", answer.raw());
        let response = self.ask_for(found, request, &prompt, answer.room(), answer.thinks()).await?;
        let mut lines = Lines::new(Box::pin(response.bytes_stream()));
        while let Some(line) = lines.next::<Chunk>().await {
            let chunk = line.map_err(broken)?;
            if let Some(error) = chunk.error {
                if error.contains("token repeat limit") {
                    tracing::info!("Ollama took an answer for a loop");
                    return Ok(End::Interrupted);
                }
                return Err(ModelError::Upstream(error));
            }
            if !chunk.response.is_empty()
                && let Some(stop) = answer.push(&chunk.response, on_written)
            {
                return Ok(End::Stopped(stop));
            }
            if chunk.done {
                answer.count(Usage {
                    input_tokens: chunk.prompt_eval_count,
                    cached_tokens: chunk.prompt_eval_cached_count,
                    output_tokens: chunk.eval_count,
                });
                return Ok(End::Stopped(match chunk.done_reason.as_deref() {
                    Some("length") => StopReason::MaxTokens,
                    _ => StopReason::EndTurn,
                }));
            }
        }
        Err(ModelError::Incomplete)
    }
}

fn shape(found: &Described, request: &Request) -> Shape {
    Shape { window: request.context_window, batch: found.batch, layers: None }
}

/// How many seconds a model stays in memory after this. Without them, Ollama has an
/// idea of its own.
fn stay(request: &Request) -> Option<u64> {
    Some(request.linger.as_secs()).filter(|seconds| *seconds > 0)
}

/// Whether a model answers to this, since the latest version needs no name.
fn is_called(model: &str, name: &str) -> bool {
    model == name || model.strip_suffix(":latest") == Some(name)
}

#[async_trait]
impl LanguageModel for Ollama {
    async fn complete(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let found = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(Completion::cancelled()),
            found = self.load(&request, on_written) => found?,
        };
        if matches!(request.purpose, Purpose::Reading) {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                read = self.read_ahead(&found, &request) => read?,
            }
            return Ok(Completion { stop_reason: StopReason::EndTurn, ..Completion::cancelled() });
        }
        let mut answer = Answer::new(found.dialect, &request);
        let stop = tokio::select! {
            biased;
            () = cancel.cancelled() => StopReason::Cancelled,
            stop = self.stream(&found, &request, &mut answer, on_written) => stop?,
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
        let mut running = self.running().await?;
        if running.is_empty() {
            return Ok(running);
        }
        // Ollama leaves out what is read from the file as needed, which is most of a
        // large model.
        let tags = self.tags().await?;
        for model in &mut running {
            let file = tags.iter().find(|tag| tag.name == model.name).map_or(0, |tag| tag.size);
            model.size = model.size.max(file);
            model.name.truncate(eyes::owner(&model.name).len());
        }
        Ok(running)
    }

    async fn unload(&self, id: &str) -> Result<(), ModelError> {
        for model in self.running().await? {
            if is_called(eyes::owner(&model.name), id) {
                self.send_away(&model.name).await?;
            }
        }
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
        _ if NO_MEMORY.iter().any(|sign| message.contains(sign)) => {
            tracing::info!(model, message, "there is not enough memory");
            ModelError::NoMemory(model.to_owned())
        }
        _ => ModelError::Upstream(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_lack_of_memory_is_told_apart_from_other_failures() {
        let said = async |status: u16, error: &str| {
            let body = serde_json::json!({ "error": error }).to_string();
            let response = axum::http::Response::builder().status(status).body(body).unwrap();
            refused(response.into(), "coder").await.problem().code
        };
        let needs_more = "model requires more system memory (21.4 GiB) than is available (9.1 GiB)";
        assert_eq!(said(500, needs_more).await, "not_enough_memory");
        assert_eq!(
            said(500, "llama-server startup failed: cudaMalloc failed: out of memory").await,
            "not_enough_memory"
        );
        assert_eq!(said(500, "unexpected EOF").await, "model_failed");
        assert_eq!(said(404, "model 'coder' not found").await, "model_missing");
        assert_eq!(said(400, "the prompt exceeds the context length").await, "context_overflow");
    }
}
