use std::time::Duration;

use async_trait::async_trait;

use super::ModelError;

/// Reads a question together with each text that may answer it. That tells more than
/// comparing their vectors and takes a lot longer, so it is for the few that are left.
#[async_trait]
pub trait Reranker: Send + Sync {
    fn name(&self) -> &str;

    /// How likely each text is to be what the task looks for, from 0 to 1, in the same
    /// order. `linger` is how long the model should stay ready for more.
    async fn rate(
        &self,
        task: &str,
        question: &str,
        texts: &[String],
        linger: Duration,
    ) -> Result<Vec<f32>, ModelError>;
}
