//! The small models that work for Astor, next to the one that answers.

use std::time::Duration;

use astor_core::ports::ModelError;
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::Endpoint;

/// One of them, served by Ollama. They run on the processor (`num_gpu` 0), so
/// that the graphics card stays with the model that answers. Each one has to be
/// asked with the same options every time, or Ollama would load it again.
pub struct Helper {
    /// What a person would call it.
    name: &'static str,
    endpoint: Endpoint,
    model: String,
}

impl Helper {
    pub const fn new(name: &'static str, endpoint: Endpoint, model: String) -> Self {
        Self { name, endpoint, model }
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub async fn is_installed(&self) -> bool {
        let asked = self.endpoint.post("/api/show").json(&json!({ "model": self.model }));
        asked.timeout(Duration::from_secs(5)).send().await.is_ok_and(|response| response.status().is_success())
    }

    pub async fn ask<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T, ModelError> {
        let failed = |error: reqwest::Error| match error.status() {
            Some(StatusCode::NOT_FOUND) => ModelError::Missing(self.model.clone()),
            Some(_) => ModelError::Upstream(error.to_string()),
            None => ModelError::Unreachable(self.name.to_owned()),
        };
        let sent = self.endpoint.post(path).json(body).send().await;
        sent.and_then(Response::error_for_status).map_err(failed)?.json().await.map_err(failed)
    }
}
