use astor_protocol::web::{Page, ReadRequest, SearchRequest, SearchResults};
use async_trait::async_trait;

/// The words are for the model, which has to go on without what it asked for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebError {
    /// This search or this page did not work out, and why.
    #[error("{0}")]
    Refused(String),
    /// There is nobody to ask for a search, whatever it is about.
    #[error("{0}")]
    NoEngine(String),
    #[error(
        "the internet cannot be reached now, so do not try again. Tell the user that you could not look it up, and \
         that what you know may be out of date."
    )]
    Unreachable,
}

/// The internet. Another process reaches it, so that this one never opens an
/// address that a model chose.
#[async_trait]
pub trait Web: Send + Sync {
    async fn is_answering(&self) -> bool;
    async fn search(&self, request: &SearchRequest) -> Result<SearchResults, WebError>;
    async fn read(&self, request: &ReadRequest) -> Result<Page, WebError>;
}
