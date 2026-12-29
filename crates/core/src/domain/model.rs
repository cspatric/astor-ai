//! The models that can answer, as the user chooses among them.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools, reason = "one for each thing that a model can do or not")]
pub struct Model {
    pub id: String,
    #[serde(rename = "display_name")]
    pub label: String,
    /// Who serves it, and whether what it reads leaves this computer.
    pub provider: String,
    pub is_remote: bool,
    /// It thinks before it answers, and what it thinks can be read.
    pub thinks: bool,
    /// It can also do without, and only thinks when a lot of effort is asked for.
    pub can_think: bool,
    /// It takes pictures as well as words.
    pub sees: bool,
    /// It was made to program.
    pub codes: bool,
    pub parameters: String,
    pub quantization: String,
    pub size_bytes: u64,
    /// The window in use: the user's choice, or the model's own.
    pub context_window: u32,
    pub default_context_window: u32,
    pub max_context_window: u32,
    /// The longest answer that it writes in one go.
    #[serde(rename = "max_tokens")]
    pub max_output_tokens: u32,
    /// Memory that each token of context takes, usually on the GPU.
    pub context_bytes_per_token: u64,
}

impl Model {
    pub const SMALLEST_CONTEXT: u32 = 4096;

    /// For tests that only care about which one it is.
    #[cfg(any(test, feature = "testing"))]
    pub fn named(id: &str) -> Self {
        let id = id.to_owned();
        Self { label: id.clone(), id, context_window: 32_768, max_output_tokens: 8192, ..Self::default() }
    }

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
    /// All of it, in bytes, and what of it is on the graphics card.
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub size_vram: u64,
    pub expires_at: Option<String>,
}

impl LoadedModel {
    /// Whether all that can be on the graphics card is there. The part that looks at
    /// pictures may be outside, and is not missed.
    pub fn is_on_the_card(&self) -> bool {
        self.size > 0 && self.size_vram >= self.size / 10 * 8
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn named(name: &str) -> Self {
        Self { name: name.to_owned(), size: 0, size_vram: 0, expires_at: None }
    }
}
