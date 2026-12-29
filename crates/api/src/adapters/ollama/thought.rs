//! Tells what a model thinks from what it says.
//!
//! The models that think do it between two tags, at the start of each answer. The
//! first one is already in the prompt, and so are both when it has to answer
//! without thinking. It may still do something else.

use super::{
    parser::{could_become, held_back},
    prompt::Restorer,
};

pub const OPEN: &str = "<think>";
pub const CLOSE: &str = "</think>";

/// How an answer begins when the model may think.
pub const BEGUN: &str = "<think>\n";
/// How it begins when it may not, which is having thought of nothing.
pub const SKIPPED: &str = "<think>\n\n</think>\n\n";
/// The same for a model that knows no other way. It does not take an empty thought
/// for one, and would go on to have it aloud.
pub const DONE: &str = "<think>\nOkay, I think I have finished thinking.\n</think>\n\n";
/// What to think last, when it has gone on for too long. These are the words that Qwen
/// gives for it in its documentation. The tag that the model did not get to comes next.
pub const ENOUGH: &str =
    "\n\nConsidering the limited time by the user, I have to give the solution based on the thinking directly now.";

/// A thought as it is written before an answer.
pub fn closed(thinking: &str) -> String {
    format!("{OPEN}\n{thinking}\n{CLOSE}\n\n")
}

/// An answer without what the model thought before it. Not having thought takes no
/// room, and leaving it in is what the server has already read.
pub fn without(raw: &str) -> &str {
    let has_thought = raw.starts_with(OPEN) && ![SKIPPED, DONE].iter().any(|nothing| raw.starts_with(nothing));
    match raw.split_once(CLOSE) {
        Some((_, said)) if has_thought => said.trim_start_matches('\n'),
        _ => raw,
    }
}

/// What came in, told apart. Nobody thinks after having spoken.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub thought: String,
    pub said: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// It was told not to think, and it may do so nonetheless.
    Start,
    Thinking {
        has_begun: bool,
    },
    Speaking,
}

pub struct Splitter {
    state: State,
    held: String,
    restorer: Restorer,
}

impl Splitter {
    /// For an answer that begins like this in the prompt.
    pub fn after(opening: &str) -> Self {
        let state = match opening {
            "" => State::Speaking,
            _ if opening.contains(CLOSE) => State::Start,
            _ => State::Thinking { has_begun: false },
        };
        Self { state, held: String::new(), restorer: Restorer::default() }
    }

    pub fn is_thinking(&self) -> bool {
        matches!(self.state, State::Thinking { .. })
    }

    pub fn push(&mut self, chunk: &str) -> Parts {
        self.held.push_str(chunk);
        if self.state == State::Start && !could_become(self.held.trim_start(), &[OPEN]) {
            let thinks = self.held.trim_start().starts_with(OPEN);
            self.state = if thinks { State::Thinking { has_begun: false } } else { State::Speaking };
        }
        let thought = if self.is_thinking() { self.think() } else { String::new() };
        let said = if self.state == State::Speaking { std::mem::take(&mut self.held) } else { String::new() };
        Parts { thought, said }
    }

    /// Nothing more comes, or it is not to be thought any longer. From here on, it
    /// speaks.
    pub fn stop(&mut self) -> Parts {
        let was_thinking = self.is_thinking();
        self.state = State::Speaking;
        let held = std::mem::take(&mut self.held);
        if was_thinking {
            let thought = self.restorer.push(held.trim_end()) + &self.restorer.finish();
            Parts { thought, said: String::new() }
        } else {
            Parts { thought: String::new(), said: held }
        }
    }

    /// Gives what is sure to be part of the thought. The space at the end is only
    /// that when something comes after it.
    fn think(&mut self) -> String {
        if self.state == (State::Thinking { has_begun: false }) {
            let start = self.held.trim_start();
            if could_become(start, &[OPEN]) {
                return String::new();
            }
            // Some write the tag again.
            self.held = start.strip_prefix(OPEN).unwrap_or(start).trim_start().to_owned();
            self.state = State::Thinking { has_begun: !self.held.is_empty() };
        }
        let end = self.held.find(CLOSE);
        let sure = end.unwrap_or(self.held.len() - held_back(&self.held, &[CLOSE]));
        let rest = self.held.split_off(self.held[..sure].trim_end().len());
        let thought = std::mem::replace(&mut self.held, rest);
        let mut thought = self.restorer.push(&thought);
        if end.is_some() {
            thought.push_str(&self.restorer.finish());
            let rest = self.held.split_once(CLOSE).map_or("", |(_, rest)| rest);
            self.held = rest.to_owned();
            self.state = State::Speaking;
        }
        thought
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads an answer in pieces of any size, and gives what it thought and said.
    fn split(opening: &str, answer: &str) -> (String, String) {
        let in_pieces = |size: usize| {
            let mut splitter = Splitter::after(opening);
            let (mut thought, mut said) = (String::new(), String::new());
            let letters: Vec<char> = answer.chars().collect();
            let mut add = |parts: Parts| {
                assert!(parts.thought.is_empty() || said.is_empty(), "it thinks first");
                thought += &parts.thought;
                said += &parts.said;
            };
            letters.chunks(size).for_each(|piece| add(splitter.push(&piece.iter().collect::<String>())));
            add(splitter.stop());
            (thought, said)
        };
        let whole = in_pieces(usize::MAX);
        for size in [1, 2, 3, 7] {
            assert_eq!(in_pieces(size), whole, "in pieces of {size}: {answer}");
        }
        whole
    }

    #[test]
    fn what_it_thinks_ends_with_the_tag() {
        let both = |thought: &str, said: &str| (thought.to_owned(), said.to_owned());
        assert_eq!(
            split(BEGUN, "a < b,\n\nso </b> it is.\n</think>\n\nYes."),
            both("a < b,\n\nso </b> it is.", "\n\nYes.")
        );
        assert_eq!(split(BEGUN, "\n\n</think>\n\nYes."), both("", "\n\nYes."));
        assert_eq!(split(OPEN, "hm</think>Yes."), both("hm", "Yes."));
        assert_eq!(split(BEGUN, "<think>\nhm\n</think>Yes."), both("hm", "Yes."), "the tag again");
        assert_eq!(split(BEGUN, "hm </thin"), both("hm </thin", ""), "it was stopped");
        assert_eq!(split(BEGUN, "it says <\u{200b}/think>."), both("it says </think>.", ""), "a quote");
        assert_eq!(split(BEGUN, "a\n</think>\nb</think>"), both("a", "\nb</think>"));
    }

    #[test]
    fn without_being_asked_to_it_may_think_as_well() {
        let both = |thought: &str, said: &str| (thought.to_owned(), said.to_owned());
        assert_eq!(split(SKIPPED, " <b>Yes.</b>"), both("", " <b>Yes.</b>"));
        assert_eq!(split(SKIPPED, "\n<think>\nhm\n</think>\nYes."), both("hm", "\nYes."));
        assert_eq!(split(SKIPPED, "<th"), both("", "<th"));
        assert_eq!(split(DONE, "<think>\nhm\n</think>\nYes."), both("hm", "\nYes."));
        assert_eq!(split(CLOSE, "Yes."), both("", "Yes."));
        // The other models do not, and may write about it.
        assert_eq!(split("", "<think> is a tag"), both("", "<think> is a tag"));
    }

    #[test]
    fn what_it_thought_is_left_out_of_what_it_said() {
        let raw = |thinking: &str| format!("{}Yes.", closed(thinking));
        assert_eq!((without(&raw("hm")), without("Yes.\n</think>")), ("Yes.", "Yes.\n</think>"));
        for given in [SKIPPED, DONE] {
            let raw = format!("{given}Yes.");
            assert_eq!(without(&raw), raw, "it is what the model was given");
        }
    }
}
