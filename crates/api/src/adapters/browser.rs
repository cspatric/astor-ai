//! Client for the browser, which reaches the internet so that this process never
//! has to.

use std::time::Duration;

use astor_core::ports::{Web, WebError};
use astor_protocol::{
    ErrorBody,
    web::{Page, ReadRequest, SearchRequest, SearchResults},
};
use async_trait::async_trait;
use reqwest::StatusCode;
use serde::{Serialize, de::DeserializeOwned};

use super::Endpoint;

/// The browser gives up on a slow site before this, and says so.
const TIMEOUT: Duration = Duration::from_secs(45);

pub struct Browser(Endpoint);

impl Browser {
    pub fn new(endpoint: Endpoint) -> Self {
        Self(endpoint)
    }

    async fn ask<T: DeserializeOwned>(&self, path: &str, request: &(impl Serialize + Sync)) -> Result<T, WebError> {
        let response = self.0.post(path).json(request).timeout(TIMEOUT).send().await.map_err(unreachable)?;
        let status = response.status();
        if status.is_success() {
            return response.json().await.map_err(unreachable);
        }
        // Whatever the status, it explains itself. Only something else on the way
        // would answer without a word for the model.
        let refusal: ErrorBody = response.json().await.map_err(|_| unreachable(status))?;
        let is_for_all = status == StatusCode::SERVICE_UNAVAILABLE;
        Err(if is_for_all { WebError::NoEngine(refusal.error) } else { WebError::Refused(refusal.error) })
    }
}

fn unreachable(error: impl std::fmt::Display) -> WebError {
    tracing::warn!(%error, "the browser failed");
    WebError::Unreachable
}

#[async_trait]
impl Web for Browser {
    async fn is_answering(&self) -> bool {
        let request = self.0.get("/health").timeout(Duration::from_secs(3));
        request.send().await.is_ok_and(|response| response.status().is_success())
    }

    async fn search(&self, request: &SearchRequest) -> Result<SearchResults, WebError> {
        self.ask("/v1/search", request).await
    }

    async fn read(&self, request: &ReadRequest) -> Result<Page, WebError> {
        self.ask("/v1/read", request).await
    }
}
