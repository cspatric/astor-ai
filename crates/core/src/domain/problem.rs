use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What went wrong, said in a way that a page can translate: a code that never
/// changes, the values in the sentence, and the sentence itself in English.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Problem {
    #[serde(skip)]
    pub kind: Kind,
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub params: Map<String, Value>,
    /// What is behind it, for the log and never for the user.
    #[serde(skip)]
    pub cause: Option<String>,
}

/// What sort of trouble it is, for whoever has to answer the request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    /// The request makes no sense as it is.
    Invalid,
    Forbidden,
    NotFound,
    /// It cannot be done now, or not any more.
    Conflict,
    TooLarge,
    /// Something that this needs is not running.
    Unavailable,
    /// Something that this needs is running and failed.
    Upstream,
    #[default]
    Internal,
}

impl Problem {
    pub fn new(kind: Kind, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { kind, code: code.into(), message: message.into(), params: Map::new(), cause: None }
    }

    pub fn invalid(code: &str, message: impl Into<String>) -> Self {
        Self::new(Kind::Invalid, code, message)
    }

    pub fn conflict(code: &str, message: impl Into<String>) -> Self {
        Self::new(Kind::Conflict, code, message)
    }

    /// For what should never happen. The details go to the log, not to the user.
    pub fn internal() -> Self {
        Self::new(Kind::Internal, "internal", "Something went wrong inside Astor. Try again.")
    }

    #[must_use]
    pub fn because(self, cause: impl std::fmt::Display) -> Self {
        Self { cause: Some(cause.to_string()), ..self }
    }

    #[must_use]
    pub fn with(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.params.insert(name.to_owned(), value.into());
        self
    }
}
