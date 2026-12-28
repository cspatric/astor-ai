use std::{collections::HashMap, sync::Arc, time::Duration};

use crate::domain::{
    Kind, Problem,
    message::Defect,
    model::{LoadedModel, Model},
    prompt::{Block, Message, StopReason, Tool, Usage},
    run::Phase,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("Ollama is not answering. Check that it is running.")]
    Unreachable,
    #[error("The model {0} is not installed in Ollama, or is not one that Astor can use.")]
    Missing(String),
    #[error("The conversation no longer fits the context of the model.")]
    ContextOverflow,
    #[error("The model stopped before the end of the answer.")]
    Incomplete,
    /// Somebody is waiting for an answer, and this could wait.
    #[error("The model was needed for something more urgent.")]
    Preempted,
    /// The model is not in memory, and it is not worth loading it for this.
    #[error("The model is not loaded.")]
    NotLoaded,
    #[error("Ollama answered with an error: {0}")]
    Upstream(String),
}

impl ModelError {
    pub fn problem(&self) -> Problem {
        let (kind, code) = match self {
            Self::Unreachable => (Kind::Unavailable, "model_unreachable"),
            Self::Missing(_) => (Kind::NotFound, "model_missing"),
            Self::ContextOverflow => (Kind::TooLarge, "context_overflow"),
            Self::Incomplete => (Kind::Upstream, "answer_incomplete"),
            Self::Preempted | Self::NotLoaded => (Kind::Unavailable, "model_busy"),
            Self::Upstream(_) => (Kind::Upstream, "model_failed"),
        };
        let problem = Problem::new(kind, code, self.to_string());
        match self {
            Self::Missing(model) => problem.with("model", model.as_str()),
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
    /// Nobody: it runs when the model is loaded and idle, and gives way when it
    /// is not.
    Background,
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub model: String,
    pub context_window: u32,
    pub system: Option<String>,
    pub tools: Arc<[Tool]>,
    pub messages: Vec<Message>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub stop: Vec<String>,
    /// A JSON schema that the answer must follow.
    pub format: Option<serde_json::Value>,
    pub urgency: Urgency,
    /// How long the model stays in memory after this, for the next request. When
    /// it is zero, whoever serves the models decides.
    pub linger: Duration,
}

/// The answer as it is being written.
#[derive(Debug, Clone, PartialEq)]
pub enum Written {
    Phase(Phase),
    Start { index: usize, block: Block },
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

/// The models of this computer.
#[async_trait]
pub trait Models: Send + Sync {
    /// The ones that can do the work, the most capable first.
    async fn installed(&self) -> Result<Vec<Model>, ModelError>;
    async fn find(&self, id: &str) -> Result<Model, ModelError>;
    async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError>;
    /// Frees the GPU right away instead of waiting for the idle timeout.
    async fn unload(&self, id: &str) -> Result<(), ModelError>;
}
