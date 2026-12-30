use std::{collections::HashMap, sync::Arc, time::Duration};

use crate::domain::{
    Kind, Problem,
    conversation::Effort,
    guardrails::Question,
    message::Defect,
    model::{LoadedModel, Model},
    prompt::{Block, Message, Refusal, StopReason, Tool, Usage},
    run::Phase,
    sorter::Sorter,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    /// With the name of whoever should have answered.
    #[error("{0} is not answering. Check that it is running.")]
    Unreachable(String),
    #[error("{0} does not accept the key that Astor has for it.")]
    Unauthorized(String),
    #[error("{0} is receiving more requests than it allows. Try again in a moment.")]
    Busy(String),
    #[error("The model {0} is not installed, or is not one that Astor can use.")]
    Missing(String),
    #[error("There is no model that can work with code and tools.")]
    NoneInstalled,
    #[error("The conversation no longer fits the context of the model.")]
    ContextOverflow,
    /// With the id of the model.
    #[error("There is not enough free memory for {0}. Close large programs, or use a smaller model.")]
    NoMemory(String),
    #[error("The model stopped before the end of the answer.")]
    Incomplete,
    /// Somebody is waiting for an answer, and this could wait.
    #[error("The model was needed for something more urgent.")]
    Preempted,
    /// The model is not in memory, and it is not worth loading it for this.
    #[error("The model is not loaded.")]
    NotLoaded,
    #[error("The model failed: {0}")]
    Upstream(String),
}

impl ModelError {
    pub fn problem(&self) -> Problem {
        let (kind, code) = match self {
            Self::Unreachable(_) => (Kind::Unavailable, "model_unreachable"),
            Self::Unauthorized(_) => (Kind::Upstream, "model_unauthorized"),
            Self::Busy(_) => (Kind::Unavailable, "model_rate_limited"),
            Self::Missing(_) => (Kind::NotFound, "model_missing"),
            Self::NoneInstalled => (Kind::NotFound, "no_model"),
            Self::ContextOverflow => (Kind::TooLarge, "context_overflow"),
            Self::NoMemory(_) => (Kind::Unavailable, "not_enough_memory"),
            Self::Incomplete => (Kind::Upstream, "answer_incomplete"),
            Self::Preempted | Self::NotLoaded => (Kind::Unavailable, "model_busy"),
            Self::Upstream(_) => (Kind::Upstream, "model_failed"),
        };
        let problem = Problem::new(kind, code, self.to_string());
        match self {
            Self::Unreachable(provider) | Self::Unauthorized(provider) | Self::Busy(provider) => {
                problem.with("provider", provider.as_str())
            }
            Self::Missing(model) | Self::NoMemory(model) => problem.with("model", model.as_str()),
            Self::Upstream(reason) => problem.with("reason", reason.as_str()),
            _ => problem,
        }
    }
}

impl From<ModelError> for Problem {
    fn from(error: ModelError) -> Self {
        error.problem()
    }
}

/// Who is waiting for an answer of the model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Urgency {
    /// Somebody, right now.
    #[default]
    Interactive,
    /// Somebody who is about to ask. It is only worth something until they do.
    Soon,
    /// Nobody: it runs when the model is loaded and idle, and gives way when it
    /// is not.
    Background,
}

/// Why a model is asked for something, which says how that has to be judged.
#[derive(Debug, Clone, Default)]
pub enum Purpose {
    /// To reply to the last message, whoever sent it.
    #[default]
    Reply,
    /// To go on with a conversation. The user may have asked for less than what
    /// the model reads.
    Answer(Question),
    /// Something that Astor needs for itself, such as a title, about what was
    /// judged when it was said.
    Chore,
    /// Nothing yet. The last message is not all there: the model reads up to where
    /// the words of the user go, and writes nothing.
    Reading,
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub model: String,
    pub context_window: u32,
    pub system: Option<String>,
    pub tools: Arc<[Tool]>,
    pub messages: Vec<Message>,
    /// The longest answer, along with the thinking that goes before it.
    pub max_tokens: u32,
    /// How much of that may be thinking, for the models that need to be told when
    /// to stop.
    pub thinking_tokens: u32,
    /// For the models that can decide how much to think.
    pub effort: Option<Effort>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    /// A voice reads the answer aloud as it is written, and wants a place on the
    /// graphics card too.
    pub aloud: bool,
    pub stop: Vec<String>,
    /// A JSON schema that the answer must follow.
    pub format: Option<serde_json::Value>,
    pub urgency: Urgency,
    pub purpose: Purpose,
    /// How long the model stays in memory after this, for the next request. When
    /// it is zero, whoever serves the models decides.
    pub linger: Duration,
}

impl Request {
    /// Has the same model, just as it is in memory, sort a message that is still
    /// to be added. With another window, it would load again.
    #[must_use]
    pub fn sorting(&self, sorter: &Sorter) -> Self {
        Self {
            model: self.model.clone(),
            context_window: self.context_window,
            system: Some(sorter.system.to_owned()),
            max_tokens: 32,
            temperature: Some(0.0),
            format: Some(sorter.format()),
            urgency: self.urgency,
            purpose: Purpose::Chore,
            aloud: self.aloud,
            linger: self.linger,
            ..Self::default()
        }
    }
}

/// The answer as it is being written.
#[derive(Debug, Clone, PartialEq)]
pub enum Written {
    Phase(Phase),
    Start { index: usize, block: Block },
    Thinking { index: usize, text: String },
    Text { index: usize, text: String },
    Input { index: usize, json: String },
    Stop { index: usize },
}

#[derive(Debug)]
pub struct Completion {
    pub blocks: Vec<Block>,
    /// Calls that must not be trusted as written, by id.
    pub defects: HashMap<String, Defect>,
    /// Exact output, present only when it was well formed and worth replaying.
    pub raw: Option<String>,
    pub stop_reason: StopReason,
    /// Which one of [`Request::stop`] it stopped at, when the provider says so.
    pub stop_sequence: Option<String>,
    pub refusal: Option<Refusal>,
    pub usage: Usage,
}

impl Completion {
    /// Stopped before a single word.
    pub fn cancelled() -> Self {
        Self {
            blocks: Vec::new(),
            defects: HashMap::new(),
            raw: None,
            stop_reason: StopReason::Cancelled,
            stop_sequence: None,
            refusal: None,
            usage: Usage::default(),
        }
    }
}

pub type OnWritten<'a> = &'a mut (dyn FnMut(Written) + Send);

/// Writes an answer. Cancelling is not an error: it gives what was written.
#[async_trait]
pub trait LanguageModel: Send + Sync {
    async fn complete(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError>;
}

/// The models that a provider has.
#[async_trait]
pub trait Models: Send + Sync {
    /// The ones that can do the work, the most capable first.
    async fn installed(&self) -> Result<Vec<Model>, ModelError>;
    async fn find(&self, id: &str) -> Result<Model, ModelError>;
    async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError>;
    /// Frees the graphics card right away instead of waiting for the idle timeout.
    async fn unload(&self, id: &str) -> Result<(), ModelError>;
}
