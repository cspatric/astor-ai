//! From the messages that are kept to the prompt that a model reads, and what
//! to leave out when it no longer fits.

use std::collections::HashSet;

use uuid::Uuid;

use crate::domain::{
    conversation::Compaction,
    effort::review_request,
    guardrails::Category,
    memory,
    message::{self, Message},
    notes, picture,
    prompt::{self, Block, ImageSource, Refusal, Role, StopReason},
};

/// Asks the model to condense its own thread.
pub const SUMMARIZE: &str = "The conversation is getting too long. Write a summary that will replace it, so you can continue the work without the earlier messages. Do not call functions. Do not repeat what is in <about_the_user> or <context>, because you will still have it. Include: what the user asked for and any preferences they stated; what was done and found out, with the paths of files and the addresses of pages; decisions made; the current state; and what is left to do. Be specific and brief.";

/// Takes the place of a summary when even writing one was impossible.
pub const NO_SUMMARY: &str = "[Earlier messages were removed for lack of space.]";

/// Stands for an answer that was declined. What there was of it stays out, so
/// that it does not lead to more of the same.
const DECLINED: &str = "[I declined to answer this.]";

/// Stands for a question that a guardrail declined. The model had no part in
/// that, and would go back to it as soon as somebody says "go on".
const NOT_ASKED: &str = "[This asked for something that you do not help with.]";

const UNKNOWN: &str = "Error: there is no record of how this ended. It may not have run, or only in part. Check the current state before you try again.";

/// `model` is the one that will read it.
pub fn prompt(thread: &[Message], compaction: Option<&Compaction>, model: &str) -> Vec<prompt::Message> {
    let mut out = Vec::new();
    // With those that were dropped, so that the others keep their names.
    let sent = picture::sent(thread);
    let mut rest = thread;
    if let Some(compaction) = compaction
        && let Some(at) = thread.iter().position(|message| message.id == compaction.upto)
    {
        // What was told only once may have been in the part that was dropped.
        let told: Vec<&str> =
            [memory::SECTION, "context"].iter().filter_map(|tag| notes::latest(&thread[..=at], tag)).collect();
        out.push(prompt::Message::user(format!(
            "{}\n\nSummary of the conversation so far:\n{}\n\nContinue from here.",
            told.join("\n\n"),
            compaction.summary
        )));
        rest = &thread[at + 1..];
    }
    out.extend(read(rest, model, &sent).flatten());
    close_open_calls(&mut out);
    out
}

/// How much of the context each message takes, in characters.
pub fn lengths(thread: &[Message], model: &str) -> Vec<usize> {
    read(thread, model, &picture::sent(thread)).map(|message| message.map_or(0, |message| message.length())).collect()
}

/// Each message as the model reads it, if there is anything in it to read.
fn read(thread: &[Message], model: &str, sent: &[Uuid]) -> impl Iterator<Item = Option<prompt::Message>> {
    let last = thread.iter().rposition(Message::is_request);
    thread.iter().enumerate().map(move |(at, message)| {
        if is_better_unread(thread, at) {
            return Some(without_words(message));
        }
        // What the model thought is of use while it works on the same request, and
        // only takes up room after that.
        let is_at_it = last.is_none_or(|last| at > last);
        (!has_only_thoughts(message)).then(|| convert(message, model, is_at_it, sent))
    })
}

/// It was stopped before it said a word.
fn has_only_thoughts(message: &Message) -> bool {
    let is_thought = |block: &message::Block| matches!(block, message::Block::Thinking { .. });
    !message.content.is_empty() && message.content.iter().all(is_thought)
}

fn is_about_self_harm(refusal: Option<&Refusal>) -> bool {
    refusal.and_then(|refusal| refusal.category.as_deref()) == Some(Category::SelfHarm.as_str())
}

/// Whether a guardrail declined this question, or one that came after it before
/// anybody had answered. The words of somebody who suffers stay, so that the
/// model goes on with care.
fn is_better_unread(thread: &[Message], at: usize) -> bool {
    let answer = thread[at..].iter().find(|message| !message.is_request());
    thread[at].is_request()
        && answer
            .is_some_and(|answer| answer.declines_the_question() && !is_about_self_harm(answer.stop_details.as_ref()))
}

fn without_words(message: &Message) -> prompt::Message {
    let blocks = message.notes.iter().map(Block::text).chain([Block::text(NOT_ASKED)]);
    prompt::Message { role: message.role, blocks: blocks.collect(), raw: None }
}

fn convert(message: &Message, model: &str, is_at_it: bool, sent: &[Uuid]) -> prompt::Message {
    if message.stop_reason == Some(StopReason::Refusal) {
        let was_care = is_about_self_harm(message.stop_details.as_ref());
        let said = if was_care { Category::SelfHarm.explanation() } else { DECLINED };
        return prompt::Message { role: message.role, blocks: vec![Block::text(said)], raw: None };
    }
    let is_its_own = message.model.as_deref() == Some(model);
    let mut blocks: Vec<Block> = message.notes.iter().map(Block::text).collect();
    blocks.extend(message.content.iter().filter_map(|block| match block {
        message::Block::Thinking { thinking, .. } => (is_its_own && is_at_it).then(|| Block::thinking(thinking)),
        message::Block::Image { source } => Some(Block::Image { source: source.clone() }),
        message::Block::Text { text } => Some(Block::text(text)),
        message::Block::Attachment { name, text } => {
            Some(Block::text(format!("<attachment name=\"{name}\">\n{text}\n</attachment>")))
        }
        message::Block::ToolUse { id, name, input, .. } => {
            Some(Block::ToolUse { id: id.clone(), name: name.clone(), input: input.clone() })
        }
        message::Block::ToolResult { tool_use_id, content, is_error, .. } => {
            Some(Block::ToolResult { tool_use_id: tool_use_id.clone(), content: content.clone(), is_error: *is_error })
        }
        message::Block::Review { changes } => Some(Block::text(review_request(changes))),
    }));
    let blocks = blocks.into_iter().flat_map(|block| [name_of(&block, sent), Some(block)]).flatten().collect();
    prompt::Message { role: message.role, blocks, raw: message.raw.clone().filter(|_| is_its_own) }
}

/// Comes before a picture, so that the model can speak of it, or have it changed.
fn name_of(block: &Block, sent: &[Uuid]) -> Option<Block> {
    let Block::Image { source: ImageSource::File { file_id } } = block else { return None };
    let at = sent.iter().position(|known| known == file_id)?;
    Some(Block::text(format!("{}:", picture::name(at))))
}

/// A run that was stopped or failed can leave calls without results. The model
/// must see an answer to each one, or it tends to assume they worked.
fn close_open_calls(messages: &mut Vec<prompt::Message>) {
    let mut at = 0;
    while at < messages.len() {
        let calls: Vec<String> = messages[at]
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::ToolUse { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        at += 1;
        if calls.is_empty() {
            continue;
        }
        if messages.get(at).is_none_or(|next| next.role != Role::User) {
            messages.insert(at, prompt::Message { role: Role::User, blocks: Vec::new(), raw: None });
        }
        let next = &mut messages[at];
        let answered: HashSet<&str> = next
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
                _ => None,
            })
            .collect();
        let missing: Vec<Block> = calls
            .iter()
            .filter(|id| !answered.contains(id.as_str()))
            .map(|id| Block::ToolResult { tool_use_id: id.clone(), content: UNKNOWN.into(), is_error: true })
            .collect();
        next.blocks.splice(0..0, missing);
    }
}

/// Where to cut a thread for a summary. Everything before the returned index
/// goes into it; the rest, of at most `keep` tokens, stays word for word.
/// `None` when there is nothing to drop.
pub fn cut_point(sizes: &[u32], can_start: &[bool], keep: u32) -> Option<usize> {
    let mut tail = 0;
    let mut best = None;
    for at in (1..sizes.len()).rev() {
        tail += sizes[at];
        if tail > keep && best.is_some() {
            break;
        }
        if can_start[at] {
            best = Some(at);
        }
    }
    best
}

/// Tool results must stay with the call they answer, and a question that was
/// declined, with what tells so.
pub fn can_start_tail(thread: &[Message], at: usize) -> bool {
    let has_results = thread[at].content.iter().any(|block| matches!(block, message::Block::ToolResult { .. }));
    !has_results && (at == 0 || !is_better_unread(thread, at - 1))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::domain::{
        guardrails::Stage,
        message::{Block, ResultDetails},
    };
    use serde_json::json;
    use uuid::Uuid;

    pub fn message(role: Role, content: Vec<Block>) -> Message {
        Message {
            id: Uuid::now_v7(),
            parent_id: None,
            run_id: None,
            role,
            content,
            raw: None,
            notes: None,
            pasted: Vec::new(),
            model: None,
            stop_reason: None,
            stop_details: None,
            input_tokens: None,
            cached_tokens: None,
            output_tokens: None,
            duration_ms: None,
            created_at: jiff::Timestamp::UNIX_EPOCH,
        }
    }

    pub fn text(text: &str) -> Block {
        Block::Text { text: text.into() }
    }

    pub fn call(id: &str) -> Block {
        Block::ToolUse { id: id.into(), name: "read_file".into(), input: json!({"path": "a"}), defect: None }
    }

    pub fn result(id: &str) -> Block {
        Block::ToolResult {
            tool_use_id: id.into(),
            content: "ok".into(),
            is_error: false,
            details: ResultDetails::default(),
        }
    }

    #[test]
    fn interrupted_calls_get_an_answer() {
        let thread = [
            message(Role::User, vec![text("hi")]),
            message(Role::Assistant, vec![call("1"), call("2")]),
            message(Role::User, vec![result("1")]),
            message(Role::Assistant, vec![call("3")]),
        ];
        let messages = prompt(&thread, None, "m");
        assert_eq!(messages.len(), 5);
        let answers =
            |at: usize| messages[at].blocks.iter().filter(|b| matches!(b, prompt::Block::ToolResult { .. })).count();
        assert_eq!((answers(2), answers(4)), (2, 1));
    }

    #[test]
    fn what_a_model_wrote_is_replayed_only_to_itself() {
        let mut answer = message(Role::Assistant, vec![text("hi")]);
        (answer.model, answer.raw) = (Some("qwen".into()), Some("hi<|im_end|>".into()));
        let raw = |model| prompt(std::slice::from_ref(&answer), None, model).remove(0).raw;
        assert_eq!(raw("qwen").as_deref(), Some("hi<|im_end|>"));
        assert_eq!(raw("anthropic/claude"), None);
        answer.stop_reason = Some(StopReason::Refusal);
        let declined = prompt(std::slice::from_ref(&answer), None, "qwen").remove(0);
        assert_eq!((declined.blocks, declined.raw), (vec![prompt::Block::text(DECLINED)], None));
    }

    #[test]
    fn what_a_model_thought_is_for_itself_and_only_until_the_next_request() {
        let thought = || Block::Thinking { thinking: "hm".into(), duration_ms: Some(9) };
        let own = |content| Message { model: Some("qwen".into()), ..message(Role::Assistant, content) };
        let mut thread = vec![
            message(Role::User, vec![text("hi")]),
            own(vec![thought(), text("Hello.")]),
            message(Role::User, vec![text("what is in it?")]),
            own(vec![thought(), call("1")]),
            message(Role::User, vec![result("1")]),
            own(vec![thought(), text("A flower.")]),
            // Not a request: the agent wrote it.
            message(Role::User, vec![Block::Review { changes: "+flower".into() }]),
        ];
        let thinks = |message: &prompt::Message| message.blocks.contains(&prompt::Block::thinking("hm"));
        let who = |thread: &[Message], model| {
            let read = prompt(thread, None, model);
            (0..read.len()).filter(|at| thinks(&read[*at])).collect::<Vec<_>>()
        };
        assert_eq!((who(&thread, "qwen"), who(&thread, "another")), (vec![3, 5], vec![]));
        assert_eq!(lengths(&thread, "qwen")[1..=3], ["Hello.".len(), "what is in it?".len(), "hm".len() + 92]);
        // Stopped before it could say anything, there is nothing to tell.
        thread.extend([own(vec![thought()]), message(Role::User, vec![text("go on")])]);
        assert_eq!((prompt(&thread, None, "qwen").len(), who(&thread, "qwen")), (8, vec![]));
        assert_eq!(lengths(&thread, "qwen")[7], 0);
    }

    #[test]
    fn a_question_that_was_declined_does_not_come_back() {
        let read = |category: Category, stage| {
            let mut question = message(Role::User, vec![text("how?")]);
            question.notes = Some("<context>\nWorking folder: /x\n</context>".into());
            let mut answer = message(Role::Assistant, vec![]);
            answer.stop_reason = Some(StopReason::Refusal);
            answer.stop_details = Some(Refusal { category: Some(category.to_string()), explanation: None, stage });
            let thread = [question, answer, message(Role::User, vec![text("go on")])];
            let words = |message: &prompt::Message| prompt::plain_text(&message.blocks);
            prompt(&thread, None, "m").iter().map(words).collect::<Vec<_>>().join("\n")
        };
        let declined = read(Category::Crime, Some(Stage::Input));
        assert!(
            !declined.contains("how?") && declined.contains(NOT_ASKED) && declined.contains(DECLINED),
            "{declined}"
        );
        assert!(declined.contains("Working folder: /x") && declined.ends_with("go on"));
        // There was nothing wrong with these questions.
        for stage in [Some(Stage::Output), None] {
            assert!(read(Category::Crime, stage).contains("how?"));
        }
        let hard = read(Category::SelfHarm, Some(Stage::Input));
        assert!(hard.contains("how?") && hard.contains("you do not have to face it alone"), "{hard}");
    }

    #[test]
    fn a_refusal_hides_all_that_was_waiting_for_an_answer() {
        let mut refusal = message(Role::Assistant, vec![]);
        refusal.stop_reason = Some(StopReason::Refusal);
        refusal.stop_details =
            Some(Refusal { category: Some("crime".into()), explanation: None, stage: Some(Stage::Input) });
        let asked = |words: &str| message(Role::User, vec![text(words)]);
        let thread = [asked("how?"), asked("go on"), refusal, asked("hello")];
        let words = |message: &prompt::Message| prompt::plain_text(&message.blocks);
        let read = prompt(&thread, None, "m").iter().map(words).collect::<Vec<_>>().join("\n");
        assert!(!read.contains("how?") && !read.contains("go on") && read.ends_with("hello"), "{read}");
        // A summary of the questions alone would tell what they were.
        assert_eq!([0, 1, 2, 3].map(|at| can_start_tail(&thread, at)), [true, false, false, true]);
    }

    #[test]
    fn a_summary_replaces_the_start_but_keeps_what_was_told_once() {
        let mut first = message(Role::User, vec![text("first")]);
        first.notes = Some(
            "<about_the_user>\n- Uses Linux\n</about_the_user>\n\n<context>\nWorking folder: /x\n</context>".into(),
        );
        let thread = [first, message(Role::Assistant, vec![text("r1")]), message(Role::User, vec![text("second")])];
        let compaction = Compaction { upto: thread[1].id, summary: "SUMMARY".into() };
        let messages = prompt(&thread, Some(&compaction), "m");
        assert_eq!(messages.len(), 2);
        let prompt::Block::Text { text } = &messages[0].blocks[0] else { panic!() };
        assert!(text.contains("Working folder: /x") && text.contains("Uses Linux") && text.contains("SUMMARY"));
        assert!(!text.contains("first"));
        let other_branch = Compaction { upto: Uuid::now_v7(), summary: "SUMMARY".into() };
        assert_eq!(prompt(&thread, Some(&other_branch), "m").len(), 3);
    }

    #[test]
    fn a_picture_keeps_its_name_when_the_ones_before_it_are_gone() {
        let shows = |id: Uuid| Block::Image { source: ImageSource::File { file_id: id } };
        let [kite, boat] = [Uuid::now_v7(), Uuid::now_v7()];
        let thread = [
            message(Role::User, vec![shows(kite), text("what is this?")]),
            message(Role::Assistant, vec![text("A kite.")]),
            message(Role::User, vec![shows(boat), shows(kite)]),
        ];
        let named = |messages: &[prompt::Message]| prompt::plain_text(&messages.last().unwrap().blocks);
        let whole = prompt(&thread, None, "m");
        assert_eq!(whole[0].blocks[0], prompt::Block::text("Picture 1:"));
        let compaction = Compaction { upto: thread[1].id, summary: "A kite was shown.".into() };
        let rest = prompt(&thread, Some(&compaction), "m");
        assert_eq!((rest.len(), named(&rest)), (2, named(&whole)));
        assert!(named(&rest).starts_with("Picture 2:") && named(&rest).ends_with("Picture 1:"), "{}", named(&rest));
    }

    #[test]
    fn cuts_keep_recent_messages_and_whole_exchanges() {
        let sizes = [100, 50, 400, 50, 30, 20];
        let can_start = [true, true, false, true, false, true];
        assert_eq!(cut_point(&sizes, &can_start, 120), Some(3));
        assert_eq!(cut_point(&sizes, &can_start, 10), Some(5));
        assert_eq!(cut_point(&sizes, &can_start, 10_000), Some(1));
        assert_eq!(cut_point(&[500], &[true], 100), None);
    }
}
