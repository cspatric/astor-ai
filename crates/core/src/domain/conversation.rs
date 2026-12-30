//! A conversation: its choices, and how it is listed.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::routing::Skill;

/// What a conversation has in the place of a model when Astor chooses for each
/// message: see `routing.rs`.
pub const AUTO: &str = "auto";
/// The same when the user wants whoever does one kind of work, whichever model that
/// is by then. The id of a model is never one of these.
pub const THINKING: &str = "thinking";
pub const CODER: &str = "coder";

/// Whether this is for Astor to find a model, and not the id of one.
pub fn is_for_astor(model: &str) -> bool {
    [AUTO, THINKING, CODER].contains(&model)
}

words! {
    /// How much the agent may do without asking.
    #[derive(Default)]
    pub enum Mode {
        /// Look, but change nothing.
        Plan = "plan",
        /// Ask before every edit and command.
        #[default]
        Ask = "ask",
        /// Edit freely, ask before commands.
        AcceptEdits = "accept_edits",
        Auto = "auto",
    }
}

words! {
    /// How hard the agent works on an answer: see `effort.rs`.
    #[derive(Default)]
    pub enum Effort {
        Low = "low",
        #[default]
        Medium = "medium",
        High = "high",
        Max = "max",
    }
}

/// Stands in for the start of a thread that no longer fits the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compaction {
    /// Last message covered by the summary.
    pub upto: Uuid,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Conversation {
    pub id: Uuid,
    pub title: String,
    pub titled_by_user: bool,
    /// The id of one, [`AUTO`], [`THINKING`], or [`CODER`].
    pub model: String,
    pub workspace: String,
    pub mode: Mode,
    pub effort: Effort,
    /// Commands the user said yes to for good, in this conversation only.
    #[serde(skip)]
    pub allowed_commands: Vec<String>,
    pub active_leaf_id: Option<Uuid>,
    pub compaction: Option<Compaction>,
    /// Unguessable path segment for previews, so no other site can read them.
    pub preview_token: Uuid,
    pub pinned: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// The run waiting or in progress, if any, so a reloaded page can rejoin it.
    pub run_id: Option<Uuid>,
}

impl Conversation {
    /// Whether Astor finds who answers. A model that the user named is never replaced.
    pub fn is_automatic(&self) -> bool {
        is_for_astor(&self.model)
    }

    /// The one kind of work that all of its messages are for, if the user said so.
    pub fn skill(&self) -> Option<Skill> {
        match self.model.as_str() {
            THINKING => Some(Skill::Thinking),
            CODER => Some(Skill::Code),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConversationSummary {
    pub id: Uuid,
    pub title: String,
    pub workspace: String,
    pub pinned: bool,
    pub updated_at: Timestamp,
    pub running: bool,
    /// Text around the match, when listing search results.
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewConversation {
    pub title: String,
    pub model: String,
    pub workspace: String,
    pub mode: Mode,
    pub effort: Effort,
}

/// Only what is present changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ConversationPatch {
    pub title: Option<String>,
    pub model: Option<String>,
    pub workspace: Option<String>,
    pub mode: Option<Mode>,
    pub effort: Option<Effort>,
    pub pinned: Option<bool>,
    pub active_leaf_id: Option<Uuid>,
}
