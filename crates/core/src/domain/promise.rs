//! Small models sometimes say what they are going to do and stop right there.
//! There is no telling from the words, which can be in any language, so the
//! model itself is asked.

use crate::domain::{
    message::{Message, visible_text},
    sorter::Sorter,
    text::quote,
};

/// Asked apart from the conversation. In the middle of it, with every function
/// at hand, a small model finds one to call after any answer. And with only two
/// kinds to choose from, a larger one took instructions for plans of its own.
pub const ANSWERS: Sorter = Sorter {
    system: "You sort the last message of an assistant's turn. Reply with announcement if it says that the assistant itself is about to do something now, such as looking something up, reading a file, or making something, even if it begins with a courtesy or asks for a moment. Reply with answer if it answers, explains, or tells the person what to do. Reply with report if it tells what was done, or what cannot be done. Reply with request if it first asks the person for something, such as a choice, an approval, or more details, or if it makes an offer. Reply with courtesy if there is nothing in it but thanks, a greeting, or a goodbye.",
    kinds: &[ANNOUNCEMENT, "answer", "report", "request", "courtesy"],
};
const ANNOUNCEMENT: &str = "announcement";

pub const REMINDER: &str = "You said what you were going to do, and your turn ended before you did it. Do it now by calling the function. Do not say it again.";

/// Whether an answer that called nothing is worth asking about. Announcements
/// are short, and a question leaves the turn to the user.
pub fn is_possible(answer: &str) -> bool {
    const LONGEST: usize = 300;
    let marks = ['?', '\u{ff1f}', '\u{61f}'];
    let end = answer.trim_end_matches(|c: char| !c.is_alphanumeric() && !marks.contains(&c));
    !end.is_empty() && !end.ends_with(marks) && answer.chars().count() <= LONGEST
}

/// What the model has to judge: the last request, and how the turn ended.
pub fn question(thread: &[Message]) -> Option<String> {
    let request = thread.iter().rfind(|message| message.is_request())?;
    let (said, answered) = (visible_text(&request.content), visible_text(&thread.last()?.content));
    Some(format!("{}\n\n{}", quote("The person says", &said, 1800), quote("The assistant replies", &answered, 1800)))
}

/// Whether something is still to be done after an answer of this kind.
pub fn is_pending(kind: &str) -> bool {
    kind == ANNOUNCEMENT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        prompt::Role,
        thread::tests::{message, text},
    };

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
    fn the_question_has_what_was_asked_and_how_the_turn_ended() {
        let thread = [
            message(Role::User, vec![text("hi")]),
            message(Role::Assistant, vec![text("Hello.")]),
            message(Role::User, vec![text("what is in it?")]),
            message(Role::Assistant, vec![text("Let me look.")]),
        ];
        let asked =
            "The person says:\n\"\"\"\nwhat is in it?\n\"\"\"\n\nThe assistant replies:\n\"\"\"\nLet me look.\n\"\"\"";
        assert_eq!(question(&thread).as_deref(), Some(asked));
        assert_eq!(question(&thread[1..2]), None);
        assert_eq!(ANSWERS.kinds.iter().filter(|kind| is_pending(kind)).count(), 1);
    }
}
