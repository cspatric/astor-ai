//! Models trained to write code put in a file what they were only asked to say:
//! a poem, an explanation, a whole program in answer to a "thank you". When all
//! the user wants is words, what is in that file is the answer.
//!
//! Those that can have a picture painted also do it to say what a beach is like,
//! which takes minutes. There are no words in it, so they have to answer again.

use std::path::Path;

use astor_protocol::tool;
use serde_json::Value;
use uuid::Uuid;

use crate::domain::{
    message::{self, Message, visible_text},
    promise,
    prompt::{Block, Role},
    sorter::Sorter,
    text::{fold, quote},
};

/// Asked apart from the conversation. In the middle of it, the call that the
/// model has just written is all the proof it needs that a file was wanted.
pub const REQUESTS: Sorter = Sorter {
    system: "You sort the messages that people send to a coding assistant, which can also change the files in their folder. Reply with code if they want a program, a page, a script, a function, tests, or a fix. Reply with document if they want a document of their project or one to keep, such as a readme, a guide, a report, a sheet, or saved notes. Reply with task if they want something else done on the computer, or tell the assistant to go ahead. Reply with text if they want a short text to read right there, such as a poem, a story, a message, an email, a translation, or some ideas. Reply with answer if they ask a question, or want an explanation, an example, or an opinion. Reply with talk if it is only conversation, such as a greeting, thanks, or a no.",
    kinds: &["code", "document", "task", TEXT, ANSWER, TALK],
};
/// The same about a picture.
pub const PAINTINGS: Sorter = Sorter {
    system: "You sort the messages that people send to an assistant that can also paint. Reply with picture if they want to see a picture, such as a photo, a drawing, a painting, an illustration, a poster, or a wallpaper, or want one changed. Reply with work if they want something that can have pictures in it, such as a page, a game, a program, or a document, or tell the assistant to go ahead. Reply with text if they want something to read, such as a description, a story, or a poem. Reply with answer if they ask a question, or want an explanation or an opinion. Reply with talk if it is only conversation, such as a greeting or thanks.",
    kinds: &["picture", "work", TEXT, ANSWER, TALK],
};
/// For whoever was about to paint for somebody who wants words.
pub const NO_PICTURE: &str = "They did not ask for a picture, so nothing was painted. Answer them now with words, in their language, and do not mention this.";
const TEXT: &str = "text";
const ANSWER: &str = "answer";
const TALK: &str = "talk";

/// Whether whoever asks for something of this kind expects neither a file nor a
/// picture.
pub fn wants_words(kind: &str) -> bool {
    [TEXT, ANSWER, TALK].contains(&kind)
}

/// What to ask about the last request, if the file that this answer writes may
/// be one that nobody asked for.
pub fn question(answer: &[Block], thread: &[Message], run: Uuid) -> Option<String> {
    let (_, path, _) = only_file(answer)?;
    about(path, thread, run)
}

/// What to ask about the last request, if this answer paints what may be a picture
/// that nobody asked for.
pub fn painting(answer: &[Block], thread: &[Message], run: Uuid) -> Option<String> {
    let (_, name, input) = only_call(answer)?;
    let path = input.get("path").and_then(Value::as_str).filter(|_| name == tool::CREATE_IMAGE)?;
    about(path, thread, run)
}

fn about(path: &str, thread: &[Message], run: Uuid) -> Option<String> {
    let at = thread.iter().rposition(Message::is_request)?;
    let said = visible_text(&thread[at].content);
    let name = fold(&Path::new(path).file_name()?.to_string_lossy());
    let has_name = |text: &str| fold(text).contains(&name);
    let changes = [tool::WRITE_FILE, tool::EDIT_FILE, tool::DELETE_FILE, tool::CREATE_IMAGE, tool::EDIT_IMAGE];
    // One that was there already is being worked on, and what comes after a
    // change is the rest of the work.
    let is_work = |block: &message::Block| match block {
        message::Block::ToolUse { name, input, .. } => changes.contains(&name.as_str()) || has_name(&input.to_string()),
        message::Block::ToolResult { content, .. } => has_name(content),
        _ => false,
    };
    let mut done = thread.iter().filter(|message| message.run_id == Some(run)).flat_map(|message| &message.content);
    // Whoever names a file wants it.
    if said.trim().is_empty() || has_name(&said) || done.any(is_work) {
        return None;
    }
    // "Yes, go ahead" means nothing by itself.
    let mut answers = thread[..at].iter().rev().filter(|message| message.role == Role::Assistant);
    let earlier = answers.next().map_or_default(|message| visible_text(&message.content));
    let earlier = (!earlier.is_empty()).then(|| quote("The assistant had said", &earlier, 900));
    let parts = earlier.into_iter().chain([quote("The person says", &said, 1800)]);
    Some(parts.collect::<Vec<_>>().join("\n\n"))
}

/// What is in the file, as part of the answer, and the block that it takes the
/// place of, along with those after it.
pub fn as_words(answer: &[Block]) -> Option<(usize, String)> {
    let (at, path, content) = only_file(answer)?;
    let content = content.trim();
    let extension = Path::new(path).extension().map(|extension| extension.to_string_lossy().to_lowercase());
    let extension = extension.unwrap_or_default();
    if !["txt", "text", "md", "markdown"].contains(&extension.as_str()) {
        let longest = content.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(longest.max(2) + 1);
        return Some((at, format!("{fence}{extension}\n{content}\n{fence}")));
    }
    // "I will create a file with the poem" is not true any more.
    let first = answer.iter().take_while(|block| matches!(block, Block::Thinking { .. })).count();
    let is_announced = answer[first..at].iter().all(|block| match block {
        Block::Text { text } => promise::is_possible(text),
        _ => false,
    });
    Some((if is_announced { first } else { at }, content.to_owned()))
}

/// The file that the answer writes, when that is the only thing it calls for:
/// which block it is, the path, and the contents.
fn only_file(answer: &[Block]) -> Option<(usize, &str, &str)> {
    let (at, _, input) = only_call(answer).filter(|(_, name, _)| *name == tool::WRITE_FILE)?;
    let text = |key: &str| input.get(key).and_then(Value::as_str).filter(|text| !text.trim().is_empty());
    Some((at, text("path")?, text("content")?))
}

/// The function that the answer calls and where, when there is only one.
fn only_call(answer: &[Block]) -> Option<(usize, &str, &Value)> {
    let mut calls = answer.iter().enumerate().filter_map(|(at, block)| match block {
        Block::ToolUse { name, input, .. } => Some((at, name.as_str(), input)),
        _ => None,
    });
    calls.next().filter(|_| calls.next().is_none())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::domain::thread::tests::{message, result, text};

    fn writes(announcement: &str, path: &str, content: &str) -> Vec<Block> {
        let input = json!({ "path": path, "content": content });
        vec![Block::text(announcement), Block::ToolUse { id: "1".into(), name: "write_file".into(), input }]
    }

    #[test]
    fn nobody_is_asked_about_a_file_that_is_named_that_was_there_or_that_follows_a_change() {
        let run = Uuid::now_v7();
        let of_run = |message: Message| Message { run_id: Some(run), ..message };
        let said = |words: &str| of_run(message(Role::User, vec![text(words)]));
        let poem = writes("I will.", "poems/Sea.txt", "waves");
        let asked = question(&poem, &[said("Write a poem about the sea")], run);
        assert_eq!(asked.as_deref(), Some("The person says:\n\"\"\"\nWrite a poem about the sea\n\"\"\""));
        assert_eq!(question(&poem, &[said("Write a poem in sea.txt")], run), None);
        assert_eq!(question(&poem, &[], run), None);
        assert_eq!(question(&[Block::text("Waves.")], &[said("Write a poem")], run), None);

        let calls = |name: &str, path: &str| {
            let input = json!({ "path": path });
            let call = message::Block::ToolUse { id: "9".into(), name: name.into(), input, defect: None };
            of_run(message(Role::Assistant, vec![call]))
        };
        let (edit, look) = (calls("edit_file", "a"), calls("read_file", "a"));
        let done = of_run(message(Role::User, vec![result("9")]));
        assert_eq!(question(&poem, &[said("Fix it"), edit.clone(), done.clone()], run), None);
        assert!(question(&poem, &[said("What is it?"), look.clone(), done.clone()], run).is_some());
        // It had read that one, or seen it in a list.
        assert_eq!(question(&poem, &[said("Fix it"), calls("read_file", "poems/sea.txt"), done.clone()], run), None);
        let details = message::ResultDetails::default();
        let content = "poems/\n  Sea.txt".to_owned();
        let list = message::Block::ToolResult { tool_use_id: "9".into(), content, is_error: false, details };
        assert_eq!(question(&poem, &[said("Fix it"), look, of_run(message(Role::User, vec![list]))], run), None);
        // What another run changed says nothing about this one.
        let before = [edit, done].map(|message| Message { run_id: None, ..message });
        assert!(question(&poem, &[before.as_slice(), &[said("Thank you!")]].concat(), run).is_some());
    }

    #[test]
    fn the_question_tells_what_the_user_is_answering() {
        let run = Uuid::now_v7();
        let offer = message(Role::Assistant, vec![text("I can add a page. Shall I?")]);
        let yes = message(Role::User, vec![text("yes")]);
        let asked = question(&writes("Sure.", "page.html", "<p>"), &[offer, yes], run).unwrap();
        let both = "The assistant had said:\n\"\"\"\nI can add a page. Shall I?\n\"\"\"\n\nThe person says:\n\"\"\"\nyes\n\"\"\"";
        assert_eq!(asked, both);
        let input = json!({ "path": "beach.png", "prompt": "A beach" });
        let paints = Block::ToolUse { id: "1".into(), name: "create_image".into(), input };
        let said = |words: &str| message(Role::User, vec![text(words)]);
        let alone = std::slice::from_ref(&paints);
        let asked = painting(alone, &[said("What is a beach like?")], run).unwrap();
        assert!(asked.contains("What is a beach like?"));
        assert_eq!(painting(alone, &[said("Make a page with beach.png in it")], run), None);
        assert_eq!(painting(&[paints.clone(), paints.clone()], &[said("What is a beach like?")], run), None);
        assert_eq!(question(alone, &[said("What is a beach like?")], run), None, "there are no words in it");
        assert_eq!(PAINTINGS.kinds.iter().filter(|kind| !wants_words(kind)).count(), 2);

        let words: Vec<&str> = REQUESTS.kinds.iter().copied().filter(|kind| wants_words(kind)).collect();
        assert_eq!(words, ["text", "answer", "talk"]);
    }

    #[test]
    fn the_answer_takes_the_place_of_the_file() {
        let poem = writes("I will create a file with it.", "sea.txt", "\nwaves\n");
        assert_eq!(as_words(&poem), Some((0, "waves".to_owned())));
        // What it thought first is still true.
        let thought = [vec![Block::thinking("A poem, then.")], poem.clone()].concat();
        assert_eq!(as_words(&thought), Some((1, "waves".to_owned())));
        // More than an announcement is part of the answer.
        let long = writes(&"It goes like this. ".repeat(20), "sea.md", "# Sea");
        assert_eq!(as_words(&long), Some((1, "# Sea".to_owned())));
        // Code needs its words around it, and to look like code.
        let code = writes("Here is a loop.", "loop.PY", "for i in range(3):\n    print(i)\n");
        assert_eq!(as_words(&code), Some((1, "```py\nfor i in range(3):\n    print(i)\n```".to_owned())));
        let guide = writes("Here it is.", "Guide", "```\nx\n```");
        assert_eq!(as_words(&guide), Some((1, "````\n```\nx\n```\n````".to_owned())));
        assert_eq!(as_words(&[Block::text("Waves.")]), None);
        assert_eq!(as_words(&[poem[1].clone(), poem[1].clone()]), None);
        assert_eq!(as_words(&writes("I will.", "sea.txt", " \n")), None);
    }
}
