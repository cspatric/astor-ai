//! The models that can answer, as the user chooses among them.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub parameters: String,
    pub quantization: String,
    pub size_bytes: u64,
    /// The window in use: the user's choice, or the model's own.
    pub context_window: u32,
    pub default_context_window: u32,
    pub max_context_window: u32,
    /// Memory that each token of context takes, usually on the GPU.
    pub context_bytes_per_token: u64,
}

impl Model {
    pub const SMALLEST_CONTEXT: u32 = 4096;

    #[must_use]
    pub fn with_context(mut self, chosen: Option<u32>) -> Self {
        let largest = self.max_context_window.max(Self::SMALLEST_CONTEXT);
        self.context_window = chosen.unwrap_or(self.default_context_window).clamp(Self::SMALLEST_CONTEXT, largest);
        self
    }
}

/// A model taking up memory right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedModel {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub size_vram: u64,
    pub expires_at: Option<String>,
}
