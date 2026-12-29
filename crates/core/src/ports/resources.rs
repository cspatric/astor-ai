use async_trait::async_trait;

use crate::domain::computer::Computer;

/// Tells what this computer has, and what is left of it.
#[async_trait]
pub trait Resources: Send + Sync {
    async fn look(&self) -> Computer;
}
