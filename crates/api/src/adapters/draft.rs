use std::collections::HashMap;

use astor_core::{
    domain::{
        message::Defect,
        prompt::{Block, StopReason},
        run::Phase,
    },
    ports::{Completion, OnWritten, Written},
};
use serde_json::{Value, json};

/// An answer coming from a provider that already tells text from calls.
#[derive(Default)]
pub struct Draft(Vec<Open>);

struct Open {
    /// What the provider calls this block.
    key: i64,
    block: Block,
    json: String,
    is_closed: bool,
}

impl Draft {
    pub fn has(&self, key: i64) -> bool {
        self.0.iter().any(|open| open.key == key)
    }

    pub fn start(&mut self, key: i64, block: Block, on_written: OnWritten<'_>) {
        if self.0.is_empty() {
            on_written(Written::Phase(Phase::Writing));
        }
        on_written(Written::Start { index: self.0.len(), block: block.clone() });
        self.0.push(Open { key, block, json: String::new(), is_closed: false });
    }

    /// More of the text, or of the JSON that a call takes.
    pub fn push(&mut self, key: i64, more: String, on_written: OnWritten<'_>) {
        let found = self.0.iter_mut().enumerate().find(|(_, open)| open.key == key);
        let Some((index, open)) = found.filter(|_| !more.is_empty()) else { return };
        match &mut open.block {
            Block::Text { text } => {
                text.push_str(&more);
                on_written(Written::Text { index, text: more });
            }
            Block::ToolUse { .. } => {
                open.json.push_str(&more);
                on_written(Written::Input { index, json: more });
            }
            Block::Thinking { .. } | Block::ToolResult { .. } | Block::Image { .. } => {}
        }
    }

    pub fn stop(&mut self, key: i64, on_written: OnWritten<'_>) {
        let found = self.0.iter_mut().enumerate().find(|(_, open)| open.key == key && !open.is_closed);
        if let Some((index, open)) = found {
            open.is_closed = true;
            on_written(Written::Stop { index });
        }
    }

    pub fn stop_all(&mut self, on_written: OnWritten<'_>) {
        let keys: Vec<i64> = self.0.iter().map(|open| open.key).collect();
        for key in keys {
            self.stop(key, on_written);
        }
    }

    /// `raw` is kept only if there is nothing wrong with the answer.
    pub fn finish(mut self, stop_reason: StopReason, raw: Option<String>, on_written: OnWritten<'_>) -> Completion {
        self.stop_all(on_written);
        // What was cut in the middle, or declined, must not be carried out.
        let calls_count = !matches!(stop_reason, StopReason::Cancelled | StopReason::Refusal);
        let was_cut = stop_reason == StopReason::MaxTokens;
        let (mut blocks, mut defects) = (Vec::new(), HashMap::new());
        for Open { block, json, .. } in self.0 {
            let Block::ToolUse { id, name, .. } = block else {
                blocks.push(block);
                continue;
            };
            if !calls_count {
                continue;
            }
            let input = match serde_json::from_str(&json) {
                Ok(input @ Value::Object(_)) => input,
                // A call without parameters.
                _ if json.trim().is_empty() && !was_cut => json!({}),
                _ => {
                    defects.insert(id.clone(), if was_cut { Defect::CutOff } else { Defect::Unreadable });
                    json!({})
                }
            };
            blocks.push(Block::ToolUse { id, name, input });
        }
        let is_whole = matches!(stop_reason, StopReason::EndTurn | StopReason::ToolUse) && defects.is_empty();
        Completion { blocks, defects, raw: raw.filter(|_| is_whole), stop_reason, ..Completion::cancelled() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(json: &str, stop: StopReason) -> (Vec<Written>, Completion) {
        let (mut draft, mut shown) = (Draft::default(), Vec::new());
        let on_written: OnWritten<'_> = &mut |written| shown.push(written);
        draft.start(7, Block::text(""), on_written);
        draft.push(7, "Let me see.".into(), on_written);
        draft.stop(7, on_written);
        let call = Block::ToolUse { id: "t1".into(), name: "read_file".into(), input: json!({}) };
        draft.start(9, call, on_written);
        draft.push(9, json.into(), on_written);
        let done = draft.finish(stop, Some("raw".into()), on_written);
        (shown, done)
    }

    #[test]
    fn blocks_are_numbered_as_they_are_shown() {
        let (shown, done) = after(r#"{"path":"a"}"#, StopReason::ToolUse);
        let read = Block::ToolUse { id: "t1".into(), name: "read_file".into(), input: json!({ "path": "a" }) };
        assert_eq!(done.blocks, [Block::text("Let me see."), read]);
        assert_eq!((done.raw.as_deref(), done.defects.len()), (Some("raw"), 0));
        assert_eq!(shown[2], Written::Text { index: 0, text: "Let me see.".into() });
        assert_eq!(shown[3..].iter().filter(|written| matches!(written, Written::Stop { index: 1 })).count(), 1);
    }

    #[test]
    fn a_call_that_cannot_be_trusted_is_marked() {
        let defect = |json: &str, stop| {
            let done = after(json, stop).1;
            (done.defects.get("t1").copied(), done.raw)
        };
        assert_eq!(defect(r#"{"path":"a"#, StopReason::MaxTokens), (Some(Defect::CutOff), None));
        assert_eq!(defect("", StopReason::MaxTokens), (Some(Defect::CutOff), None));
        assert_eq!(defect(r#"{"path":"a"#, StopReason::ToolUse), (Some(Defect::Unreadable), None));
        assert_eq!(defect(r#"["a"]"#, StopReason::ToolUse), (Some(Defect::Unreadable), None));
        assert_eq!(defect("", StopReason::ToolUse), (None, Some("raw".into())));
    }

    #[test]
    fn nothing_runs_after_a_refusal() {
        for stop in [StopReason::Refusal, StopReason::Cancelled] {
            assert_eq!(after(r#"{"path":"a"}"#, stop).1.blocks, [Block::text("Let me see.")]);
        }
    }
}
