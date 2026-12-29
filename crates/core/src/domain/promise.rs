//! Small models sometimes say what they are going to do and stop right there.
//! There is no telling from the words, which can be in any language, so the
//! model itself is asked.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::domain::prompt::Tool;

/// Goes at the end of what the model has just read and written, which costs
/// little, and never becomes part of the conversation.
pub const QUESTION: &str = "Read your last message again. If all it does is announce what you are going to do now, reply with the name of the function that does it. If it answers, says what was done, or leaves the decision to the user, reply with none.";

pub const REMINDER: &str = "You said what you were going to do, and your turn ended before you did it. Do it now by calling the function. Do not say it again.";

const NOTHING: &str = "none";

/// Whether an answer that called nothing is worth asking about. Announcements
/// are short, and a question leaves the turn to the user.
pub fn is_possible(answer: &str) -> bool {
    const LONGEST: usize = 300;
    let marks = ['?', '\u{ff1f}', '\u{61f}'];
    let end = answer.trim_end_matches(|c: char| !c.is_alphanumeric() && !marks.contains(&c));
    !end.is_empty() && !end.ends_with(marks) && answer.chars().count() <= LONGEST
}

/// The form of the reply: the name of a function, or none.
pub fn format(tools: &[Tool]) -> Value {
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).chain([NOTHING]).collect();
    let function = json!({ "type": "string", "enum": names });
    json!({ "type": "object", "properties": { "function": function }, "required": ["function"] })
}

/// Whether the reply says that something is still to be done.
pub fn is_pending(reply: &str) -> bool {
    #[derive(Deserialize)]
    struct Reply {
        function: String,
    }
    serde_json::from_str(reply).is_ok_and(|Reply { function }| function != NOTHING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{conversation::Mode, tools::ToolRegistry};

    #[test]
    fn only_a_short_answer_that_asks_nothing_may_be_a_promise() {
        for answer in
            ["Claro! Vou pesquisar sobre isso.", "Let me look it up:", "**Voy a buscarlo…**", "調べてみますね。"]
        {
            assert!(is_possible(answer), "{answer}");
        }
        let long = "It goes like this. ".repeat(20);
        for answer in
            ["", "...", "Tudo bem, e com você? 😀", "**Shall I look it up?**", "調べましょうか？", "هل أبحث؟", &long]
        {
            assert!(!is_possible(answer), "{answer}");
        }
    }

    #[test]
    fn the_reply_names_a_function_or_none() {
        let format = format(&ToolRegistry::builtin().offered(Mode::Plan, true));
        let names = format["properties"]["function"]["enum"].as_array().unwrap();
        assert_eq!((names.first(), names.last()), (Some(&json!("read_file")), Some(&json!("none"))));
        assert!(is_pending(r#"{"function": "read_file"}"#));
        for reply in [r#"{"function": "none"}"#, r#"{"function": "read"#, "read_file", ""] {
            assert!(!is_pending(reply), "{reply}");
        }
    }
}
