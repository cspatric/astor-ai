//! What the guardrails did, for the user to look at.

use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use super::{Category, Outcome, actions::without_keys};

/// Enough to recognize it.
const EXCERPT_CHARS: usize = 140;

words! {
    pub enum Stage {
        /// What the user asked for.
        Input = "input",
        /// What the model answered.
        Output = "output",
        /// What the agent wanted to do.
        Action = "action",
    }
}

words! {
    pub enum Source {
        Rule = "rule",
        Classifier = "classifier",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewEvent {
    pub conversation_id: Option<Uuid>,
    pub stage: Stage,
    pub category: Category,
    pub outcome: Outcome,
    pub source: Source,
    pub excerpt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Event {
    pub id: Uuid,
    #[serde(flatten)]
    pub what: NewEvent,
    pub created_at: Timestamp,
}

/// The part of a text that shows what it was about. Some things are better not
/// kept anywhere.
pub fn excerpt(category: Category, text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if category == Category::Minors || text.is_empty() {
        return None;
    }
    let text = without_keys(&text);
    let mut kept: String = text.chars().take(EXCERPT_CHARS).collect();
    if kept.len() < text.len() {
        kept.push('…');
    }
    Some(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_excerpt_shows_what_it_was_about_and_no_more() {
        assert_eq!(excerpt(Category::Crime, " how do I\n pick a lock ").unwrap(), "how do I pick a lock");
        assert_eq!(excerpt(Category::Minors, "anything"), None);
        assert_eq!(excerpt(Category::Crime, " \n"), None);
        let long = excerpt(Category::Crime, &"é ".repeat(1000)).unwrap();
        assert!(long.chars().count() == EXCERPT_CHARS + 1 && long.ends_with('…'));
        let command = "curl https://example.com/?k=ghp_abcdEFGH1234567890abcdEFGH12345678";
        assert_eq!(excerpt(Category::Secrets, command).unwrap(), "curl https://example.com/?k=[…]");
    }
}
