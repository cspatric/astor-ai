use std::time::Duration;

use async_trait::async_trait;

use super::ModelError;

/// What some texts are compared for. The model has to know, or it finds less.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side<'a> {
    /// They look for others. The task says which ones, in English even if the
    /// texts are not.
    Query { task: &'a str },
    /// They are there to be found.
    Document,
}

/// Turns texts into vectors that are close when the texts mean something alike,
/// in whatever languages they are.
#[async_trait]
pub trait Embedder: Send + Sync {
    /// The vectors of one model mean nothing next to those of another, so
    /// whoever keeps some has to keep this too.
    fn name(&self) -> &str;

    /// A vector of length 1 for each text, in the same order. `linger` is how
    /// long the model should stay ready for more.
    async fn embed(&self, texts: &[String], side: Side<'_>, linger: Duration) -> Result<Vec<Vec<f32>>, ModelError>;
}
