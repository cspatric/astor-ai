use std::time::Duration;

use async_trait::async_trait;

use super::ModelError;
use crate::domain::guardrails::Opinion;

/// Tells harm from the mere mention of it. It is a model too, a small one that
/// does nothing else, so it can be wrong.
#[async_trait]
pub trait Judge: Send + Sync {
    /// For the user to know who it is.
    fn name(&self) -> &str;

    async fn is_installed(&self) -> bool;

    /// What there is against a question or, if it is given, against its answer.
    /// `linger` is how long it should stay ready for the next one.
    async fn judge(
        &self,
        question: &str,
        answer: Option<&str>,
        linger: Duration,
    ) -> Result<Option<Opinion>, ModelError>;
}
