//! Small models sort a message well when they have a few kinds to choose from,
//! and nothing else to think about.

use serde::Deserialize;
use serde_json::{Value, json};

pub struct Sorter {
    /// Tells what each kind is for. It does not change, so it is only read once.
    pub system: &'static str,
    pub kinds: &'static [&'static str],
}

impl Sorter {
    /// The form of the reply, which leaves no room for anything but a kind.
    pub fn format(&self) -> Value {
        let kind = json!({ "type": "string", "enum": self.kinds });
        json!({ "type": "object", "properties": { "kind": kind }, "required": ["kind"] })
    }

    /// What was chosen. A reply that was cut short says nothing.
    pub fn kind(&self, reply: &str) -> Option<&'static str> {
        #[derive(Deserialize)]
        struct Reply {
            kind: String,
        }
        let chosen: Reply = serde_json::from_str(reply).ok()?;
        self.kinds.iter().find(|kind| **kind == chosen.kind).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reply_is_one_of_the_kinds_or_nothing() {
        let sorter = Sorter { system: "Reply with fruit or tool.", kinds: &["fruit", "tool"] };
        assert_eq!(sorter.format()["properties"]["kind"]["enum"], json!(["fruit", "tool"]));
        assert_eq!(sorter.kind(r#"{ "kind": "tool" }"#), Some("tool"));
        for reply in [r#"{ "kind": "too"#, r#"{ "kind": "stone" }"#, "tool", ""] {
            assert_eq!(sorter.kind(reply), None, "{reply}");
        }
    }
}
