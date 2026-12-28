use crate::domain::{Kind, Problem, output::Ending};
use astor_protocol::{CommandRequest, FileChange, FolderListing, ToolOutcome, ToolRequest, WorkspaceSummary};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, thiserror::Error)]
pub enum WorkspaceError {
    /// About the request itself.
    #[error("{0}")]
    Refused(String),
    #[error("This folder no longer exists or is outside the allowed area. Choose another one.")]
    Gone,
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    TooLarge(String),
    #[error("The runner, which works with your files, is not answering.")]
    Unreachable,
}

impl WorkspaceError {
    pub fn problem(&self) -> Problem {
        let (kind, code) = match self {
            Self::Refused(reason) => {
                return Problem::invalid("workspace_refused", reason).with("reason", reason.as_str());
            }
            Self::Gone => (Kind::Invalid, "workspace_gone"),
            Self::NotFound(_) => (Kind::NotFound, "file_not_found"),
            Self::TooLarge(_) => (Kind::TooLarge, "file_too_large"),
            Self::Unreachable => (Kind::Unavailable, "runner_unreachable"),
        };
        Problem::new(kind, code, self.to_string())
    }
}

impl From<WorkspaceError> for Problem {
    fn from(error: WorkspaceError) -> Self {
        error.problem()
    }
}

pub type WorkspaceResult<T> = Result<T, WorkspaceError>;

/// The user's folders, seen through the only process allowed to touch them.
#[async_trait]
pub trait Workspace: Send + Sync {
    async fn healthy(&self) -> bool;
    async fn call(&self, request: &ToolRequest) -> WorkspaceResult<ToolOutcome>;
    /// What a call would change, without changing it.
    async fn preview(&self, request: &ToolRequest) -> WorkspaceResult<ToolOutcome>;
    async fn revert(&self, workspace: String, change: FileChange) -> WorkspaceResult<ToolOutcome>;
    /// Runs a command, passing its output along as it arrives.
    async fn command(
        &self,
        request: &CommandRequest,
        cancel: &CancellationToken,
        on_output: &mut (dyn FnMut(&str) + Send),
    ) -> WorkspaceResult<(String, Ending)>;
    async fn folders(&self, path: &str) -> WorkspaceResult<FolderListing>;
    async fn summary(&self, workspace: &str) -> WorkspaceResult<WorkspaceSummary>;
    async fn suggest(&self, workspace: &str, query: &str) -> WorkspaceResult<Vec<String>>;
    async fn file(&self, workspace: &str, path: &str) -> WorkspaceResult<Vec<u8>>;
}
