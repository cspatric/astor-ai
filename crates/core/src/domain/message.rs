//! Messages as they are kept: what the model reads and writes, plus what it
//! takes to show them.

use astor_protocol::ChangeKind;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::domain::{
    diff::DiffStat,
    guardrails::{Stage, Warning},
    prompt::{ImageSource, Refusal, Role, StopReason, Usage},
};

/// One message of the tree. Editing or asking again adds a sibling, so nothing
/// that was said is ever lost.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Message {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub role: Role,
    pub content: Vec<Block>,
    /// The model's own output, byte for byte: see `prompt::Message`.
    #[serde(skip)]
    pub raw: Option<String>,
    /// What the model is told along with it and the user does not see.
    #[serde(skip)]
    pub notes: Option<String>,
    /// Pieces of the text that came from somewhere else.
    #[serde(skip)]
    pub pasted: Vec<String>,
    pub model: Option<String>,
    pub stop_reason: Option<StopReason>,
    pub stop_details: Option<Refusal>,
    pub input_tokens: Option<u32>,
    pub cached_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub duration_ms: Option<u32>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    /// What the model thought before it answered. It is there to be read, and is no
    /// part of the answer.
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u32>,
    },
    Text {
        text: String,
    },
    Attachment {
        name: String,
        text: String,
    },
    Image {
        source: ImageSource,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        defect: Option<Defect>,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
        #[serde(flatten)]
        details: ResultDetails,
    },
    /// Asks the model to go over its own changes, given as a diff. Written by
    /// the agent, not by the user.
    Review {
        changes: String,
    },
}

words! {
    /// Why a call must not be trusted as written.
    pub enum Defect {
        /// The answer ended in the middle of it.
        CutOff = "cut_off",
        Unreadable = "unreadable",
        /// It may be only a quote, from a file for example: it came inside a
        /// block of code, or without the mark that calls start with and after
        /// something that looks like a call was read.
        Quoted = "quoted",
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResultDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<ChangeSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub denied: bool,
    /// A guardrail did not let it run, and nobody was asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<Warning>,
    /// The pages that it found or read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    /// The conversations where it found something.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conversations: Vec<Mention>,
    /// Why nothing came of it, when trying again would not change that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dead_end: Option<DeadEnd>,
    pub duration_ms: u64,
}

/// The result has the words for the model. This is for whoever shows it to a
/// person, and tells when a model is getting nowhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadEnd {
    /// No search engine is answering for now.
    NoEngine,
    /// The internet cannot be reached.
    Offline,
    /// Too much was looked up for one answer already.
    Enough,
    /// The same call was made before, with the same result.
    Repeated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub url: String,
    pub title: String,
}

/// Another conversation, for the page to lead there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    pub id: Uuid,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeSummary {
    pub id: Uuid,
    pub path: String,
    pub kind: ChangeKind,
    #[serde(flatten)]
    pub stat: DiffStat,
}

/// A message about to be kept. Who keeps it gives it an id and a date.
#[derive(Debug, Clone, PartialEq)]
pub struct NewMessage {
    pub role: Role,
    pub parent_id: Option<Uuid>,
    pub content: Vec<Block>,
    pub raw: Option<String>,
    pub notes: Option<String>,
    pub pasted: Vec<String>,
    pub model: Option<String>,
    pub stop_reason: Option<StopReason>,
    pub stop_details: Option<Refusal>,
    pub usage: Option<Usage>,
    pub duration_ms: Option<u32>,
}

impl NewMessage {
    pub fn from_user(parent_id: Option<Uuid>, content: Vec<Block>) -> Self {
        Self {
            role: Role::User,
            parent_id,
            content,
            raw: None,
            notes: None,
            pasted: Vec::new(),
            model: None,
            stop_reason: None,
            stop_details: None,
            usage: None,
            duration_ms: None,
        }
    }
}

impl Message {
    /// Whether the user wrote it, as opposed to the agent on their behalf.
    pub fn is_request(&self) -> bool {
        self.role == Role::User
            && self
                .content
                .iter()
                .any(|block| matches!(block, Block::Text { .. } | Block::Attachment { .. } | Block::Image { .. }))
    }

    /// Whether a guardrail stood between the message before it and the model.
    pub fn declines_the_question(&self) -> bool {
        self.stop_details.as_ref().is_some_and(|refusal| refusal.stage == Some(Stage::Input))
    }

    /// The calls it makes, in order.
    pub fn calls(&self) -> impl Iterator<Item = Call> + '_ {
        self.content.iter().filter_map(|block| match block {
            Block::ToolUse { id, name, input, defect } => {
                Some(Call { id: id.clone(), name: name.clone(), input: input.clone(), defect: *defect })
            }
            _ => None,
        })
    }
}

/// What the user has just written.
pub fn last_asked(thread: &[Message]) -> String {
    thread.iter().rfind(|message| message.is_request()).map_or_default(|message| visible_text(&message.content))
}

/// The text of a message, without thinking, attachments, or tools.
pub fn visible_text(blocks: &[Block]) -> String {
    let texts: Vec<&str> = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    texts.join(" ")
}

/// Something the model asked to be done.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub defect: Option<Defect>,
}
