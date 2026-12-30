//! `Qwen3-Embedding`, a small model that turns texts into vectors.

use std::time::Duration;

use astor_core::ports::{Embedder, ModelError, Side};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;

use super::{Endpoint, helper::Helper};

/// In tokens. The end of a longer text does not count.
const CONTEXT: u32 = 2048;
/// It writes 1024 numbers, the ones that say the most first. Half of them find
/// as much as all of them, and take half the room.
const DIMENSIONS: u32 = 512;
/// How many tokens it reads at once. More would take more memory, and no less time.
const BATCH: u32 = 512;

pub struct QwenEmbedding(Helper);

#[derive(Deserialize)]
struct Reply {
    embeddings: Vec<Vec<f32>>,
}

impl QwenEmbedding {
    pub const fn new(endpoint: Endpoint, model: String) -> Self {
        Self(Helper::new("The model that compares meanings", endpoint, model))
    }
}

#[async_trait]
impl Embedder for QwenEmbedding {
    fn name(&self) -> &str {
        self.0.model()
    }

    async fn embed(&self, texts: &[String], side: Side<'_>, linger: Duration) -> Result<Vec<Vec<f32>>, ModelError> {
        // The form that it was trained with. Documents go as they are.
        let input: Vec<String> = match side {
            Side::Query { task } => texts.iter().map(|text| format!("Instruct: {task}\nQuery:{text}")).collect(),
            Side::Document => texts.to_vec(),
        };
        let body = json!({
            "model": self.name(),
            "input": input,
            "dimensions": DIMENSIONS,
            "keep_alive": linger.as_secs(),
            // Mapped, its file is memory that the system can take back for a large model,
            // so that it can stay next to one. Ollama would not do so on the processor.
            "options": { "num_gpu": 0, "num_ctx": CONTEXT, "num_batch": BATCH, "use_mmap": true },
        });
        let Reply { embeddings } = self.0.ask("/api/embed", &body).await?;
        if embeddings.len() != texts.len() {
            return Err(ModelError::Upstream(format!("{} vectors for {} texts", embeddings.len(), texts.len())));
        }
        Ok(embeddings)
    }
}

#[cfg(test)]
mod tests {
    use axum::{Json, Router, http::StatusCode, routing::post};
    use serde_json::Value;
    use tokio::net::TcpListener;

    use super::*;

    /// Its vectors only say whether each text comes with a task.
    async fn embed(Json(body): Json<Value>) -> Result<Json<Value>, StatusCode> {
        if body["model"] != "installed" {
            return Err(StatusCode::NOT_FOUND);
        }
        let options = json!({ "num_gpu": 0, "num_ctx": 2048, "num_batch": 512, "use_mmap": true });
        assert_eq!((&body["options"], &body["keep_alive"]), (&options, &json!(30)));
        let vector = |text: &Value| match text.as_str().unwrap() {
            "one" | "two" => [0, 1],
            "Instruct: Find\nQuery:one" | "Instruct: Find\nQuery:two" => [1, 0],
            text => panic!("{text}"),
        };
        Ok(Json(json!({ "embeddings": body["input"].as_array().unwrap().iter().map(vector).collect::<Vec<_>>() })))
    }

    async fn ask(model: &str, side: Side<'_>) -> Result<Vec<Vec<f32>>, ModelError> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap()).parse().unwrap();
        tokio::spawn(async { axum::serve(listener, Router::new().route("/api/embed", post(embed))).await.unwrap() });
        let model = QwenEmbedding::new(Endpoint::new(&address).unwrap(), model.into());
        model.embed(&["one".into(), "two".into()], side, Duration::from_secs(30)).await
    }

    #[tokio::test]
    async fn only_what_looks_for_others_says_what_it_looks_for() {
        assert_eq!(ask("installed", Side::Document).await.unwrap(), [[0.0, 1.0]; 2]);
        assert_eq!(ask("installed", Side::Query { task: "Find" }).await.unwrap(), [[1.0, 0.0]; 2]);
    }

    #[tokio::test]
    async fn it_says_which_model_is_missing() {
        let error = ask("other", Side::Document).await.unwrap_err();
        assert!(matches!(&error, ModelError::Missing(name) if name == "other"), "{error}");
    }
}
