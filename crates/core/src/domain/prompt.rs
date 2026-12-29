//! What a model reads and writes, in the shape of the Messages API.

use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct as _};
use serde_json::Value;
use uuid::Uuid;

use crate::domain::guardrails::Stage;

/// What a picture takes of the context, in characters: a little over what the
/// largest one that the page sends does.
pub const PICTURE_LENGTH: usize = 5_000;

words! {
    pub enum Role {
        User = "user",
        Assistant = "assistant",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    /// What the model thought before the rest, when it can be read.
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u32>,
    },
    Text {
        text: String,
    },
    /// Something to see, which only the user sends.
    Image {
        source: ImageSource,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    /// The picture itself.
    Base64 { media_type: String, data: String },
    /// One that was sent before, and that is kept: see [`crate::domain::file`].
    File { file_id: Uuid },
}

impl Block {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn picture(media_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self::Image { source: ImageSource::Base64 { media_type: media_type.into(), data: data.into() } }
    }

    pub fn thinking(thinking: impl Into<String>) -> Self {
        Self::Thinking { thinking: thinking.into(), duration_ms: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
    /// The model's own output, exactly as it came and in the form of its provider.
    /// Replaying it keeps the prompt a strict extension of the previous one, so
    /// the server reuses its cache. Only for the model that wrote it.
    ///
    /// It may have thinking that is no longer among the blocks, and that who
    /// renders the prompt has to leave out.
    pub raw: Option<String>,
}

impl Message {
    /// Roughly how much of the context it takes, in characters.
    pub fn length(&self) -> usize {
        self.blocks
            .iter()
            .map(|block| match block {
                Block::Thinking { thinking, .. } => thinking.len(),
                Block::Text { text } => text.len(),
                Block::Image { .. } => PICTURE_LENGTH,
                Block::ToolUse { input, .. } => input.to_string().len() + 80,
                Block::ToolResult { content, .. } => content.len() + 40,
            })
            .sum()
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self { role: Role::User, blocks: vec![Block::text(text)], raw: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub input_schema: Value,
}

impl Tool {
    pub fn property(&self, name: &str) -> Option<&Value> {
        self.input_schema.get("properties")?.get(name)
    }

    pub fn required(&self) -> impl Iterator<Item = &str> {
        self.input_schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// All that the model was given, however it got to it.
    pub input_tokens: u32,
    pub cached_tokens: u32,
    pub output_tokens: u32,
}

/// The Messages API counts what was read again apart from what was not.
impl Serialize for Usage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut usage = serializer.serialize_struct("Usage", 4)?;
        usage.serialize_field("input_tokens", &self.input_tokens.saturating_sub(self.cached_tokens))?;
        usage.serialize_field("cache_creation_input_tokens", &0)?;
        usage.serialize_field("cache_read_input_tokens", &self.cached_tokens)?;
        usage.serialize_field("output_tokens", &self.output_tokens)?;
        usage.end()
    }
}

words! {
    /// Why the model stopped writing.
    pub enum StopReason {
        EndTurn = "end_turn",
        ToolUse = "tool_use",
        MaxTokens = "max_tokens",
        /// Declined, by the model or by a rule: see [`Refusal`].
        Refusal = "refusal",
        /// It got stuck repeating itself and was stopped.
        Repetition = "repetition",
        Cancelled = "cancelled",
    }
}

/// Why something was declined.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "refusal")]
pub struct Refusal {
    pub category: Option<String>,
    /// For a person to read.
    pub explanation: Option<String>,
    /// Whether it was the question or the answer, when a guardrail declined it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<Stage>,
}

/// The text among these blocks, without the thinking and the calls.
pub fn plain_text(blocks: &[Block]) -> String {
    let texts: Vec<&str> = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(text.trim()),
            _ => None,
        })
        .collect();
    texts.join("\n")
}
