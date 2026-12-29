use std::collections::HashMap;

use async_trait::async_trait;

use super::StoreResult;

/// What the examples that messages are compared with mean to a small model, so
/// that it only has to read each of them once.
#[async_trait]
pub trait Examples: Send + Sync {
    /// The vectors, by the text of the example. A model finds other things in the
    /// same text when it is told another `task`.
    async fn known(&self, model: &str, task: &str) -> StoreResult<HashMap<String, Vec<f32>>>;

    async fn keep(&self, model: &str, task: &str, read: &[(String, Vec<f32>)]) -> StoreResult<()>;
}
