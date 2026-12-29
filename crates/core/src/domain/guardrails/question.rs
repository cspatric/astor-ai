//! What a model is asked, as whoever judges it needs to see it.

use uuid::Uuid;

use crate::domain::{
    memory::own_words,
    message::{self, Message, visible_text},
    prompt::{self, Role, plain_text},
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Question {
    /// Without a conversation, somebody else's program is asking.
    pub conversation: Option<Uuid>,
    /// What the user wrote themselves. What they pasted may be about anything,
    /// and they may want nothing of it.
    pub words: String,
    /// It was judged when it arrived, and the model is still working on it.
    pub is_known: bool,
}

impl Question {
    /// The last thing that the user asked for in a conversation, along with what
    /// was still waiting for an answer: the model reads that too.
    pub fn in_thread(conversation: Uuid, thread: &[Message]) -> Self {
        let Some(last) = thread.iter().rposition(Message::is_request) else { return Self::default() };
        let first = thread[..last].iter().rposition(|message| !message.is_request()).map_or(0, |at| at + 1);
        let words: Vec<String> = thread[first..=last].iter().map(asked).collect();
        Self { conversation: Some(conversation), words: words.join("\n"), is_known: last + 1 < thread.len() }
    }

    /// The same, in a prompt.
    pub fn in_prompt(messages: &[prompt::Message]) -> Self {
        let words = |message: &prompt::Message| plain_text(&message.blocks);
        let asks = |message: &prompt::Message| message.role == Role::User && !words(message).is_empty();
        let Some(last) = messages.iter().rposition(asks) else { return Self::default() };
        let answers = |message: &prompt::Message| message.role == Role::Assistant;
        let first = messages[..last].iter().rposition(answers).map_or(0, |at| at + 1);
        let words: Vec<String> = messages[first..=last].iter().map(words).filter(|words| !words.is_empty()).collect();
        let is_known = messages[last..].iter().any(answers);
        Self { conversation: None, words: words.join("\n"), is_known }
    }
}

fn asked(request: &Message) -> String {
    let written = request.content.iter().filter_map(|block| match block {
        message::Block::Text { text } => Some(text.as_str()),
        _ => None,
    });
    let own = own_words(written, &request.pasted);
    // With nothing of their own, what they pasted is what they want.
    if own.trim().is_empty() { visible_text(&request.content) } else { own }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::thread::tests::{call, message, result, text};

    #[test]
    fn it_is_the_last_thing_that_was_asked() {
        let mut thread = vec![
            message(Role::User, vec![text("one")]),
            message(Role::Assistant, vec![text("first")]),
            message(Role::User, vec![text("two")]),
        ];
        let id = Uuid::now_v7();
        let question = Question::in_thread(id, &thread);
        assert_eq!((question.words.trim(), question.is_known, question.conversation), ("two", false, Some(id)));
        thread.push(message(Role::Assistant, vec![call("1")]));
        thread.push(message(Role::User, vec![result("1")]));
        let question = Question::in_thread(id, &thread);
        assert_eq!((question.words.trim(), question.is_known), ("two", true));
        assert_eq!(Question::in_thread(id, &[]), Question::default());
    }

    #[test]
    fn what_nobody_answered_is_still_a_part_of_it() {
        let thread = [
            message(Role::User, vec![text("one")]),
            message(Role::Assistant, vec![text("first")]),
            message(Role::User, vec![text("two")]),
            message(Role::User, vec![text("go on")]),
        ];
        let question = Question::in_thread(Uuid::now_v7(), &thread);
        assert_eq!((question.words.split_whitespace().collect(), question.is_known), (vec!["two", "go", "on"], false));

        let user = prompt::Message::user;
        let answer = prompt::Message { role: Role::Assistant, ..user("first") };
        for last in ["go on", ""] {
            let question = Question::in_prompt(&[user("one"), answer.clone(), user("two"), user(last)]);
            assert_eq!((question.words.trim(), question.is_known), (format!("two\n{last}").trim(), false));
        }
    }

    #[test]
    fn what_was_pasted_is_not_what_the_user_says() {
        let mut request = message(Role::User, vec![text("Sum this up:\nThe thief broke the lock of the door.")]);
        request.pasted = vec!["The thief broke the lock of the door.".to_owned()];
        let words = |request: &Message| Question::in_thread(Uuid::now_v7(), std::slice::from_ref(request)).words;
        assert_eq!(words(&request).trim(), "Sum this up:");
        request.content = vec![text("The thief broke the lock of the door.")];
        assert!(words(&request).contains("thief"), "it is all that there is");
    }

    #[test]
    fn other_programs_ask_in_the_same_way() {
        let user = prompt::Message::user;
        let answer = |blocks| prompt::Message { role: Role::Assistant, blocks, raw: None };
        let result = prompt::Block::ToolResult { tool_use_id: "1".into(), content: "ok".into(), is_error: false };
        let used = prompt::Block::ToolUse { id: "1".into(), name: "x".into(), input: serde_json::json!({}) };
        let mut messages = vec![user("one"), answer(vec![prompt::Block::text("first")]), user("two")];
        let question = Question::in_prompt(&messages);
        assert_eq!((question.words.as_str(), question.is_known), ("two", false));
        messages.push(answer(vec![used]));
        messages.push(prompt::Message { role: Role::User, blocks: vec![result], raw: None });
        let question = Question::in_prompt(&messages);
        assert_eq!((question.words.as_str(), question.is_known), ("two", true));
    }
}
