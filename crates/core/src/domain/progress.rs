//! How far a run has got, read from the thread it has saved. Nothing about it
//! lives only in memory, so whoever picks a run up knows as much as whoever
//! left it.

use std::collections::HashMap;

use uuid::Uuid;

use crate::domain::{
    conversation::Effort,
    message::{Block, Call, DeadEnd, Message, visible_text},
    picture, promise,
    prompt::{Role, StopReason},
};

/// When a model gets this far without anything to show for it, going on would only
/// be more of the same.
const NOWHERE: usize = 2;

/// Said to a model that is getting nowhere, along with taking its functions away.
/// Without it, one that sees its last calls fail makes them again, and again.
pub const CONCLUDE: &str = "No function can be called from here on, so there is nothing else to look up or to do for \
                            now. Write the answer, in the language of the user, with what you have found or done so \
                            far, and say plainly what you could not find or do. Do not make anything up, and do not \
                            announce anything else.";

/// What a run does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Have the model write the next message.
    Ask,
    /// Have it answer with what it has, without its functions.
    Conclude,
    /// Do what the model asked for.
    Act,
    /// Have the model go over its own changes.
    Review,
    /// Find out whether the model only said what it was going to do, and have it
    /// go on if so.
    Confirm,
    Finish,
}

/// What the last message of a run is.
#[derive(Debug, Default, PartialEq)]
enum Last {
    /// Something for the model to answer.
    #[default]
    Question,
    /// A picture or a diagram, which came with all there was to say about it.
    Picture,
    Answer,
}

#[derive(Debug, Default, PartialEq)]
pub struct Progress {
    /// Answers the model has given in this run.
    pub steps: usize,
    /// Times it was asked to go over its own changes.
    pub reviews: usize,
    /// Changes to files that it has not been asked to go over yet.
    pub unreviewed: Vec<Uuid>,
    /// Calls that nobody has answered.
    pub pending: Vec<Call>,
    /// Calls that led nowhere, since the last one that did lead somewhere.
    dead_ends: usize,
    last: Last,
    /// The model wrote last, and said all it had to say.
    settled: bool,
    /// What it wrote may only say what it is going to do.
    may_be_a_promise: bool,
    repeats: HashMap<String, usize>,
}

impl Progress {
    pub fn of(thread: &[Message], run: Uuid) -> Self {
        let mut progress = Self::default();
        // Being told to keep a promise leaves two answers in a row.
        let mut reminded = false;
        let mut called: Vec<Call> = Vec::new();
        for message in thread.iter().filter(|message| message.run_id == Some(run)) {
            if message.role == Role::Assistant {
                reminded |= progress.last == Last::Answer;
                progress.last = Last::Answer;
                progress.steps += 1;
                progress.settled = message.stop_reason == Some(StopReason::EndTurn);
                progress.may_be_a_promise = !reminded && promise::is_possible(&visible_text(&message.content));
                progress.pending = message.calls().collect();
                called.clone_from(&progress.pending);
                continue;
            }
            progress.pending.clear();
            let went_wrong = |block: &Block| matches!(block, Block::ToolResult { is_error: true, .. });
            let is_done = called.last().is_some_and(picture::is_last_step) && !message.content.iter().any(went_wrong);
            progress.last = if is_done { Last::Picture } else { Last::Question };
            for block in &message.content {
                match block {
                    Block::Review { .. } => {
                        progress.reviews += 1;
                        progress.unreviewed.clear();
                    }
                    Block::ToolResult { tool_use_id, details, .. } => {
                        // There is nothing to read in a picture.
                        let is_picture = |call: &Call| call.id == *tool_use_id && picture::is_painted(&call.name);
                        let change = details.change.as_ref().filter(|_| !called.iter().any(is_picture));
                        progress.unreviewed.extend(change.map(|change| change.id));
                        progress.dead_ends = match details.dead_end {
                            None => 0,
                            Some(DeadEnd::Enough) => NOWHERE,
                            Some(_) => progress.dead_ends + 1,
                        };
                    }
                    _ => {}
                }
            }
        }
        progress.count_repeats(thread, run);
        progress
    }

    pub fn next(&self, effort: Effort) -> Step {
        let is_nowhere = self.dead_ends >= NOWHERE;
        let has_to_review = !self.unreviewed.is_empty() && self.reviews < effort.reviews();
        match self.last {
            Last::Question if is_nowhere => Step::Conclude,
            Last::Question => Step::Ask,
            Last::Picture if has_to_review => Step::Ask,
            Last::Answer if !self.pending.is_empty() => Step::Act,
            Last::Answer if is_nowhere => Step::Finish,
            Last::Answer if self.settled && has_to_review => Step::Review,
            Last::Answer if self.settled && self.may_be_a_promise => Step::Confirm,
            Last::Picture | Last::Answer => Step::Finish,
        }
    }

    /// How many times this exact call was made since a file last changed.
    /// Running the same tests after each edit is work; running them again with
    /// nothing new is a loop.
    pub fn times(&self, call: &Call) -> usize {
        self.repeats.get(&key(call)).copied().unwrap_or(0)
    }

    pub fn repeated(&mut self, call: &Call) {
        *self.repeats.entry(key(call)).or_default() += 1;
    }

    pub fn changed(&mut self) {
        self.repeats.clear();
    }

    fn count_repeats(&mut self, thread: &[Message], run: Uuid) {
        let mut calls: HashMap<String, Call> = HashMap::new();
        for message in thread.iter().filter(|message| message.run_id == Some(run)) {
            for call in message.calls() {
                calls.insert(call.id.clone(), call);
            }
            for block in &message.content {
                let Block::ToolResult { tool_use_id, details, .. } = block else { continue };
                if let Some(call) = calls.get(tool_use_id) {
                    self.repeated(call);
                }
                if details.change.is_some() {
                    self.changed();
                }
            }
        }
    }
}

fn key(call: &Call) -> String {
    format!("{} {}", call.name, call.input)
}

#[cfg(test)]
mod tests {
    use astor_protocol::ChangeKind;
    use serde_json::json;

    use super::*;
    use crate::domain::{
        diff::DiffStat,
        message::{ChangeSummary, ResultDetails},
        thread::tests::{call, message, result, text},
    };

    fn changed(id: &str, change: Uuid) -> Block {
        let change =
            ChangeSummary { id: change, path: "a".into(), kind: ChangeKind::Update, stat: DiffStat::default() };
        Block::ToolResult {
            tool_use_id: id.into(),
            content: "ok".into(),
            is_error: false,
            details: ResultDetails { change: Some(change), ..ResultDetails::default() },
        }
    }

    fn of_run(run: Uuid, role: Role, content: Vec<Block>) -> Message {
        Message { run_id: Some(run), ..message(role, content) }
    }

    #[test]
    fn a_run_is_picked_up_from_what_it_saved() {
        let (run, change) = (Uuid::now_v7(), Uuid::now_v7());
        let mut thread = vec![
            // Another run, which says nothing about this one.
            of_run(Uuid::now_v7(), Role::Assistant, vec![call("0")]),
            message(Role::User, vec![text("do it")]),
            of_run(run, Role::Assistant, vec![call("1")]),
            of_run(run, Role::User, vec![result("1")]),
            of_run(run, Role::Assistant, vec![call("2")]),
        ];
        let progress = Progress::of(&thread, run);
        assert_eq!((progress.steps, progress.pending.len()), (2, 1));
        assert_eq!(progress.times(&progress.pending[0]), 1, "the same call was answered once");

        thread.push(of_run(run, Role::User, vec![changed("2", change)]));
        let progress = Progress::of(&thread, run);
        assert_eq!((progress.unreviewed.as_slice(), progress.pending.len()), (&[change][..], 0));
        assert_eq!(progress.times(&thread[4].calls().next().unwrap()), 0, "a file changed, so it is worth repeating");

        thread.push(of_run(run, Role::User, vec![Block::Review { changes: "+a".into() }]));
        let progress = Progress::of(&thread, run);
        assert_eq!((progress.reviews, progress.unreviewed.len()), (1, 0));
    }

    #[test]
    fn a_model_that_gets_nowhere_is_told_to_answer() {
        let run = Uuid::now_v7();
        let led = |dead_end| Block::ToolResult {
            tool_use_id: "t".into(),
            content: "…".into(),
            is_error: true,
            details: ResultDetails { dead_end, ..ResultDetails::default() },
        };
        let next = |results: &[Option<DeadEnd>]| {
            let results = results.iter().map(|dead_end| of_run(run, Role::User, vec![led(*dead_end)]));
            let turns = results.flat_map(|result| [of_run(run, Role::Assistant, vec![call("t")]), result]);
            let mut thread: Vec<_> = turns.collect();
            let before = Progress::of(&thread, run).next(Effort::Medium);
            let answer = of_run(run, Role::Assistant, vec![text("I will look again.")]);
            thread.push(Message { stop_reason: Some(StopReason::EndTurn), ..answer });
            (before, Progress::of(&thread, run).next(Effort::Medium))
        };
        let (engine, again, enough) = (Some(DeadEnd::NoEngine), Some(DeadEnd::Repeated), Some(DeadEnd::Enough));
        for results in [&[engine, engine][..], &[None, again, engine], &[enough]] {
            assert_eq!(next(results), (Step::Conclude, Step::Finish), "{results:?}");
        }
        for results in [&[None, None, None][..], &[engine], &[again, None, again]] {
            assert_eq!(next(results), (Step::Ask, Step::Confirm), "{results:?}");
        }
    }

    #[test]
    fn a_picture_ends_the_run_when_nothing_is_left_to_do_after_it() {
        let (run, page) = (Uuid::now_v7(), changed("0", Uuid::now_v7()));
        let calls = |id: &str, name: &str, last_step: bool| {
            let input = json!({ "last_step": last_step });
            Block::ToolUse { id: id.into(), name: name.into(), input, defect: None }
        };
        let paints = |id: &str, last_step| calls(id, "create_image", last_step);
        let made = |id: &str| changed(id, Uuid::now_v7());
        let next = |calls: &[Block], results: &[Block], effort| {
            let thread = [of_run(run, Role::Assistant, calls.to_vec()), of_run(run, Role::User, results.to_vec())];
            Progress::of(&thread, run).next(effort)
        };
        assert_eq!(next(&[paints("1", true)], &[made("1")], Effort::Max), Step::Finish, "nobody reviews a picture");
        assert_eq!(next(&[paints("1", false)], &[made("1")], Effort::Low), Step::Ask);
        assert_eq!(next(&[calls("1", "draw_diagram", true)], &[result("1")], Effort::Low), Step::Finish);
        assert_eq!(next(&[calls("1", "run_command", true)], &[result("1")], Effort::Low), Step::Ask);
        assert_eq!(next(&[paints("1", true), call("2")], &[made("1"), result("2")], Effort::Low), Step::Ask);
        let mut failed = result("1");
        if let Block::ToolResult { is_error, .. } = &mut failed {
            *is_error = true;
        }
        assert_eq!(next(&[paints("1", true)], &[failed], Effort::Low), Step::Ask, "somebody has to say it");
        // The page that came first has to be reviewed, and that is when the model says so.
        let both = [page, made("1")];
        assert_eq!(next(&[call("0"), paints("1", true)], &both, Effort::Low), Step::Finish);
        assert_eq!(next(&[call("0"), paints("1", true)], &both, Effort::Max), Step::Ask);
    }

    #[test]
    fn a_promise_is_looked_for_until_the_model_is_told_to_keep_one() {
        let run = Uuid::now_v7();
        let said = |words: &str, stop_reason| Message {
            stop_reason: Some(stop_reason),
            ..of_run(run, Role::Assistant, vec![text(words)])
        };
        let next = |thread: &[&Message]| {
            let thread: Vec<Message> = thread.iter().copied().cloned().collect();
            Progress::of(&thread, run).next(Effort::Medium)
        };
        let promise = said("I will look.", StopReason::EndTurn);
        let calls = of_run(run, Role::Assistant, vec![call("t1")]);
        let results = of_run(run, Role::User, vec![result("t1")]);
        assert_eq!(next(&[&promise]), Step::Confirm);
        assert_eq!(next(&[&said("Shall I look?", StopReason::EndTurn)]), Step::Finish);
        assert_eq!(next(&[&said("I will", StopReason::Cancelled)]), Step::Finish);
        assert_eq!(next(&[&calls, &results, &promise]), Step::Confirm, "it can happen halfway too");
        assert_eq!(next(&[&promise, &promise]), Step::Finish);
        assert_eq!(next(&[&promise, &calls, &results, &promise]), Step::Finish, "once is enough");
    }
}
