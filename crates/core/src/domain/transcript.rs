//! A conversation as a document, to keep or to share.

use std::fmt::Write as _;

use serde_json::Value;

use crate::domain::{
    message::{Block, Message},
    prompt::Role,
};

/// The thread as Markdown, with what the tools did in a line each.
pub fn markdown(title: &str, user: &str, thread: &[Message]) -> String {
    let user = if user.trim().is_empty() { "User" } else { user.trim() };
    let mut out = format!("# {title}\n");
    let mut speaking = None;
    for message in thread {
        for block in &message.content {
            let (role, text) = match block {
                Block::Text { text } => (message.role, text.clone()),
                Block::Attachment { name, .. } => (Role::User, format!("> `{name}`")),
                Block::ToolUse { name, input, .. } => (Role::Assistant, format!("> `{name}` {}", target(input))),
                Block::Thinking { .. } | Block::ToolResult { .. } | Block::Review { .. } => continue,
            };
            if speaking != Some(role) {
                let _ = writeln!(out, "\n## {}", if role == Role::User { user } else { "Astor" });
                speaking = Some(role);
            }
            let _ = writeln!(out, "\n{}", text.trim_end());
        }
    }
    out
}

/// What a call was about, in a few words.
fn target(input: &Value) -> &str {
    ["path", "command", "pattern", "query", "url"].iter().find_map(|key| input.get(key)?.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::domain::message::ResultDetails;

    fn message(role: Role, content: Vec<Block>) -> Message {
        Message {
            id: Uuid::now_v7(),
            parent_id: None,
            run_id: None,
            role,
            content,
            raw: None,
            notes: Some("hidden".into()),
            pasted: Vec::new(),
            model: None,
            stop_reason: None,
            stop_details: None,
            input_tokens: None,
            cached_tokens: None,
            output_tokens: None,
            duration_ms: None,
            created_at: Timestamp::now(),
        }
    }

    #[test]
    fn a_thread_reads_as_a_conversation() {
        let text = |text: &str| Block::Text { text: text.into() };
        let call =
            Block::ToolUse { id: "1".into(), name: "read_file".into(), input: json!({"path": "a.md"}), defect: None };
        let search =
            Block::ToolUse { id: "2".into(), name: "web_search".into(), input: json!({"query": "a b"}), defect: None };
        let result = Block::ToolResult {
            tool_use_id: "1".into(),
            content: "hidden".into(),
            is_error: false,
            details: ResultDetails::default(),
        };
        let thread = [
            message(Role::User, vec![Block::Attachment { name: "a.md".into(), text: "hidden".into() }, text("Hi")]),
            message(Role::Assistant, vec![text("Reading."), call, search]),
            message(Role::User, vec![result]),
            message(
                Role::Assistant,
                vec![Block::Thinking { thinking: "hidden".into(), duration_ms: None }, text("Done.\n")],
            ),
        ];
        let expected = "# T\n\n## Ana\n\n> `a.md`\n\nHi\n\n## Astor\n\nReading.\n\n> `read_file` a.md\n\n> `web_search` a b\n\nDone.\n";
        assert_eq!(markdown("T", " Ana ", &thread), expected);
        assert!(markdown("T", "", &thread).contains("## User\n"));
    }
}
