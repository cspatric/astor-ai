//! A run: everything the assistant does to answer one message.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{
    Problem,
    conversation::{Compaction, Mode},
    diff::Diff,
    guardrails::Warning,
    message::{self, Message},
    prompt::{self, Refusal, StopReason, Usage},
};

words! {
    pub enum RunKind {
        Answer = "answer",
        /// Summarize the conversation now, to free room in the context.
        Compact = "compact",
    }
}

words! {
    pub enum RunStatus {
        Queued = "queued",
        Running = "running",
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
        /// Astor stopped in the middle of it, or nobody worked on it for too long.
        Interrupted = "interrupted",
    }
}

impl RunStatus {
    /// Whether the run has nothing left to do.
    pub fn is_over(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

words! {
    /// What a run is doing right now, for whoever is waiting.
    pub enum Phase {
        Queued = "queued",
        LoadingModel = "loading_model",
        ReadingPrompt = "reading_prompt",
        /// At a picture, to tell a model that cannot see it what it shows.
        Looking = "looking",
        /// Before the first word of the answer.
        Thinking = "thinking",
        Writing = "writing",
        RunningTool = "running_tool",
        WaitingApproval = "waiting_approval",
        Compacting = "compacting",
    }
}

words! {
    /// Why a model cannot answer for now.
    pub enum Unfit {
        /// There is not enough of it free.
        Memory = "memory",
        /// The conversation is longer than what it can read.
        Context = "context",
        /// It is gone, or whoever serves it does not answer.
        Unavailable = "unavailable",
    }
}

/// Who should have answered, and could not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Instead {
    pub model: String,
    pub reason: Unfit,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub id: Uuid,
    pub conversation_id: Uuid,
    pub kind: RunKind,
    pub status: RunStatus,
    pub problem: Option<Problem>,
    /// Counts the workers that have taken it. Only the latest may write.
    pub attempt: i32,
}

/// Something that happened in a run. Pages follow these live, and can leave and
/// come back without missing any. Names follow the Messages API where the
/// meaning is the same.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    Status {
        phase: Phase,
    },
    /// Who answers, when the choice was left to Astor.
    ModelChosen {
        model: String,
        instead_of: Option<Instead>,
    },
    MessageStart {
        model: String,
    },
    ContentBlockStart {
        index: usize,
        content_block: prompt::Block,
    },
    ContentBlockDelta {
        index: usize,
        delta: Delta,
    },
    ContentBlockStop {
        index: usize,
    },
    MessageDelta {
        delta: Ending,
        usage: Usage,
    },
    MessageStop,
    /// A finished, saved message. Replaces whatever was streamed for it.
    Message {
        message: Box<Message>,
    },
    ApprovalRequested {
        tool_use_id: String,
        /// The file that would change, which is not the one that the model named
        /// when that one is a link.
        path: Option<String>,
        preview: Option<Diff>,
        /// Why it is asking, when a guardrail made it ask.
        warning: Option<Warning>,
    },
    ApprovalResolved {
        tool_use_id: String,
    },
    ToolStart {
        tool_use_id: String,
    },
    ToolOutput {
        tool_use_id: String,
        data: String,
    },
    /// How many of its steps a call has done, when it is one that takes minutes.
    ToolProgress {
        tool_use_id: String,
        step: u32,
        steps: u32,
    },
    ToolResult {
        result: Box<message::Block>,
    },
    Compacted {
        compaction: Compaction,
    },
    /// The user chose to stop being asked about edits.
    Mode {
        mode: Mode,
    },
    Done {
        status: RunStatus,
        error: Option<Problem>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delta {
    ThinkingDelta { thinking: String },
    TextDelta { text: String },
    InputJsonDelta { partial_json: String },
}

/// How a message ended.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ending {
    pub stop_reason: StopReason,
    pub stop_details: Option<Refusal>,
}

impl RunEvent {
    /// Joins `next` into this event when both only add text to the same place.
    /// Returns `next` when they do not.
    pub fn absorb(&mut self, next: Self) -> Option<Self> {
        match (self, next) {
            (
                Self::ContentBlockDelta { index, delta: Delta::ThinkingDelta { thinking } },
                Self::ContentBlockDelta { index: same, delta: Delta::ThinkingDelta { thinking: more } },
            ) if *index == same => thinking.push_str(&more),
            (
                Self::ContentBlockDelta { index, delta: Delta::TextDelta { text } },
                Self::ContentBlockDelta { index: same, delta: Delta::TextDelta { text: more } },
            ) if *index == same => text.push_str(&more),
            (
                Self::ContentBlockDelta { index, delta: Delta::InputJsonDelta { partial_json } },
                Self::ContentBlockDelta { index: same, delta: Delta::InputJsonDelta { partial_json: more } },
            ) if *index == same => partial_json.push_str(&more),
            (Self::ToolOutput { tool_use_id, data }, Self::ToolOutput { tool_use_id: same, data: more })
                if *tool_use_id == same =>
            {
                data.push_str(&more);
            }
            (_, next) => return Some(next),
        }
        None
    }

    /// Whether more of the same is likely to follow within moments.
    pub fn is_partial(&self) -> bool {
        matches!(self, Self::ContentBlockDelta { .. } | Self::ToolOutput { .. })
    }
}

/// The user's answer to a request for permission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    Allow,
    /// Allow, and stop asking in this conversation: about every edit, or about
    /// this exact command.
    AllowAlways,
    Deny {
        #[serde(default)]
        feedback: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(index: usize, text: &str) -> RunEvent {
        RunEvent::ContentBlockDelta { index, delta: Delta::TextDelta { text: text.into() } }
    }

    #[test]
    fn pieces_of_the_same_text_become_one_event() {
        let mut event = text(0, "a");
        assert_eq!(event.absorb(text(0, "b")), None);
        assert_eq!(event, text(0, "ab"));
        assert_eq!(event.absorb(text(1, "c")), Some(text(1, "c")), "another block");
        let thinking = |thinking: &str| RunEvent::ContentBlockDelta {
            index: 0,
            delta: Delta::ThinkingDelta { thinking: thinking.into() },
        };
        let mut thought = thinking("a");
        assert_eq!((thought.absorb(thinking("b")), &thought), (None, &thinking("ab")));
        assert_eq!(thought.absorb(text(0, "c")), Some(text(0, "c")), "not a thought");
        let output = |id: &str| RunEvent::ToolOutput { tool_use_id: id.into(), data: "x".into() };
        assert_eq!(event.absorb(output("1")), Some(output("1")));
        let mut event = output("1");
        assert_eq!(event.absorb(output("2")), Some(output("2")), "another command");
        assert_eq!(event.absorb(output("1")), None);
        assert_eq!(event, RunEvent::ToolOutput { tool_use_id: "1".into(), data: "xx".into() });
    }

    #[test]
    fn events_keep_the_names_that_pages_know() {
        let json = serde_json::to_value(text(0, "a")).unwrap();
        assert_eq!(json["type"], "content_block_delta");
        assert_eq!(json["delta"], serde_json::json!({"type": "text_delta", "text": "a"}));
        let start = RunEvent::ContentBlockStart {
            index: 0,
            content_block: prompt::Block::Thinking { thinking: String::new(), duration_ms: None },
        };
        assert_eq!(
            serde_json::to_value(start).unwrap()["content_block"],
            serde_json::json!({"type": "thinking", "thinking": ""})
        );
        let decision: Decision = serde_json::from_str(r#"{"decision":"deny"}"#).unwrap();
        assert_eq!(decision, Decision::Deny { feedback: String::new() });
    }
}
