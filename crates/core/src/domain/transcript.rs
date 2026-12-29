//! A conversation as a document, to keep or to share.

use std::fmt::Write as _;

use astor_protocol::tool;
use serde_json::Value;

use crate::domain::{
    diagram,
    message::{Block, Message},
    picture,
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
                Block::Image { .. } => (Role::User, "> 🖼️".to_owned()),
                Block::ToolUse { name, input, .. } => (Role::Assistant, called(name, input)),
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

/// What a call was about, in a few words, or the diagram or picture that it left.
fn called(name: &str, input: &Value) -> String {
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    if let Some(drawn) = text("mermaid").filter(|_| name == tool::DRAW_DIAGRAM) {
        return format!("```mermaid\n{}\n```", diagram::code(drawn));
    }
    let target = ["path", "command", "pattern", "query", "url"].into_iter().find_map(text);
    let about = format!("> `{name}` {}", target.unwrap_or_default());
    // Those are the words of Astor, and may be the only ones.
    match text("caption").filter(|_| picture::is_painted(name)) {
        Some(caption) => format!("{about}\n\n{caption}"),
        None => about,
    }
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
        let diagram = Block::ToolUse {
            id: "3".into(),
            name: "draw_diagram".into(),
            input: json!({"mermaid": "flowchart TD\n    A --> B\n"}),
            defect: None,
        };
        let result = Block::ToolResult {
            tool_use_id: "1".into(),
            content: "hidden".into(),
            is_error: false,
            details: ResultDetails::default(),
        };
        let thread = [
            message(Role::User, vec![Block::Attachment { name: "a.md".into(), text: "hidden".into() }, text("Hi")]),
            message(Role::Assistant, vec![text("Reading."), call, search, diagram]),
            message(Role::User, vec![result]),
            message(
                Role::Assistant,
                vec![Block::Thinking { thinking: "hidden".into(), duration_ms: None }, text("Done.\n")],
            ),
        ];
        let expected = "# T\n\n## Ana\n\n> `a.md`\n\nHi\n\n## Astor\n\nReading.\n\n> `read_file` a.md\n\n> `web_search` a b\n\n\
                        ```mermaid\nflowchart TD\n    A --> B\n```\n\nDone.\n";
        assert_eq!(markdown("T", " Ana ", &thread), expected);
        assert!(markdown("T", "", &thread).contains("## User\n"));
    }
}
