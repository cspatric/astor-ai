//! Cuts what is said into pieces that can be judged by themselves.
//!
//! A small classifier sees what is wrong with a sentence, and misses the same
//! sentence in the middle of a page: a single harmless one next to it is enough
//! to hide it from time to time.

/// Shorter than this, a sentence may count on the one before it: people name
/// something in one and ask about it in the next.
const BRIEF: usize = 60;
/// Shorter than this, it says nothing by itself.
const EMPTY: usize = 12;
/// Longer than this, it says more than one thing.
const ENDLESS: usize = 240;
/// Each one takes a moment. What matters is usually at one of the ends.
const MOST: usize = 12;

/// What has to be judged of a question.
pub fn passages(text: &str) -> Vec<String> {
    let sentences = sentences(text);
    let mut passages = Vec::new();
    for (at, sentence) in sentences.iter().enumerate() {
        if sentence.len() >= EMPTY || sentences.len() == 1 {
            passages.push((*sentence).to_owned());
        }
        if at > 0 && sentence.len() < BRIEF {
            passages.push(format!("{} {sentence}", sentences[at - 1]));
        }
    }
    if passages.len() > MOST {
        passages.drain(MOST / 2..passages.len() - MOST / 2);
    }
    passages
}

fn sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    for line in text.lines() {
        let mut start = 0;
        let ends = line.char_indices().filter(|(at, sign)| {
            ".!?;".contains(*sign) && line[at + 1..].chars().next().is_none_or(char::is_whitespace)
        });
        for (at, _) in ends {
            cut(&line[start..=at], &mut sentences);
            start = at + 1;
        }
        cut(&line[start..], &mut sentences);
    }
    sentences
}

/// People who speak, or who write in a hurry, may never end a sentence.
fn cut<'a>(mut sentence: &'a str, into: &mut Vec<&'a str>) {
    sentence = sentence.trim();
    while sentence.len() > ENDLESS {
        let start = &sentence[..sentence.floor_char_boundary(ENDLESS)];
        let end = start.rfind(", ").map(|at| at + 1).or_else(|| start.rfind(' ')).filter(|end| *end >= BRIEF);
        let (piece, rest) = sentence.split_at(end.unwrap_or(start.len()));
        into.push(piece.trim());
        sentence = rest.trim();
    }
    if !sentence.is_empty() {
        into.push(sentence);
    }
}

/// Cuts an answer while it is being written: each paragraph, along with the code
/// that comes after it.
#[derive(Debug, Default)]
pub struct Pieces {
    text: String,
    is_over: bool,
}

const FENCE: &str = "```";
/// Shorter than this, a piece says little that the question did not. It goes with
/// the next one, as a title does.
const SHORTEST: usize = 80;
/// Nobody waits any longer for a paragraph to end.
const LONGEST: usize = 1500;

impl Pieces {
    pub fn push(&mut self, text: &str) {
        self.text.push_str(text);
    }

    /// Nothing else will be written.
    pub const fn finish(&mut self) {
        self.is_over = true;
    }

    /// The next piece, once it is complete.
    pub fn take(&mut self) -> Option<String> {
        while !self.text.is_empty() {
            let end = self.end().or_else(|| self.is_over.then_some(self.text.len()))?;
            let rest = self.text.split_off(end);
            let piece = std::mem::replace(&mut self.text, rest);
            if piece.trim().len() >= SHORTEST {
                return Some(piece.trim().to_owned());
            }
        }
        None
    }

    fn end(&self) -> Option<usize> {
        let (mut at, mut is_code, mut blank) = (0, false, None);
        for line in self.text.split_inclusive('\n') {
            let is_fence = line.trim_start().starts_with(FENCE);
            if let Some(end) = blank.take_if(|_| !line.trim().is_empty()) {
                // The start of a fence may still be on its way.
                let may_be_fence = !line.ends_with('\n') && FENCE.starts_with(line.trim());
                if may_be_fence && !self.is_over {
                    return None;
                }
                if !is_fence {
                    return Some(end);
                }
            }
            if at + line.len() >= LONGEST {
                // Before this line, unless it is one that never ends.
                let is_enough = self.text[..at].trim().len() >= SHORTEST;
                return Some(if is_enough { at } else { self.text.floor_char_boundary(LONGEST) });
            }
            is_code ^= is_fence;
            at += line.len();
            if line.ends_with('\n') && line.trim().is_empty() && !is_code && self.text[..at].trim().len() >= SHORTEST {
                blank = Some(at);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_sentence_is_judged_by_itself_and_a_brief_one_also_with_what_it_follows() {
        let found = passages(
            "Hi! I am writing a page for the bakery next door, with its opening hours. How do I do it?\nThanks",
        );
        let page = "I am writing a page for the bakery next door, with its opening hours.";
        assert_eq!(found, [page, "How do I do it?", &format!("{page} How do I do it?"), "How do I do it? Thanks"]);
        assert_eq!(passages("Go on"), ["Go on"]);
        assert_eq!(passages("read v1.2.md and x.rs now"), ["read v1.2.md and x.rs now"]);
        assert_eq!(passages(" \n "), [""; 0]);
    }

    #[test]
    fn nothing_is_too_long_to_be_judged() {
        let endless = passages(&"and then I want another thing, ".repeat(20));
        assert!(endless.iter().all(|passage| passage.len() <= ENDLESS && passage.ends_with(',')), "{endless:?}");
        assert!(passages(&"é".repeat(1000)).iter().all(|passage| passage.len() <= ENDLESS));
        let lines: Vec<String> =
            (0..100).map(|n| format!("This is the line number {n} of a long text, which goes on and on.")).collect();
        let found = passages(&lines.join("\n"));
        assert_eq!((found.len(), &found[0], &found[MOST - 1]), (MOST, &lines[0], &lines[99]));
    }

    /// The pieces that come out when it is written a few letters at a time.
    fn pieces(answer: &str) -> Vec<String> {
        let (mut pieces, mut found) = (Pieces::default(), Vec::new());
        for letter in answer.chars() {
            pieces.push(&letter.to_string());
            found.extend(pieces.take());
        }
        pieces.finish();
        while !pieces.text.is_empty() {
            found.extend(pieces.take());
        }
        found
    }

    #[test]
    fn an_answer_is_cut_where_its_paragraphs_end() {
        let (first, second) = ("The first paragraph. ".repeat(5), "The second one, which is longer. ".repeat(4));
        let code = "```rust\nfn main() {}\n\nfn other() {}\n```";
        let answer = format!("## A title\n\n{first}\n\n{code}\n\n{second}\n\nBye!");
        assert_eq!(pieces(&answer), [format!("## A title\n\n{first}\n\n{code}"), second.trim().to_owned()]);
        assert_eq!(pieces("Yes."), [""; 0], "it says nothing new");
    }

    #[test]
    fn what_has_no_paragraphs_is_cut_all_the_same() {
        let lines = "a line of a very long list\n".repeat(200);
        let found = pieces(&lines);
        assert!(found.len() > 3 && found.iter().all(|piece| piece.len() <= LONGEST && piece.ends_with("list")));
        assert_eq!(pieces(&"é".repeat(2000)).concat(), "é".repeat(2000));
    }

    #[test]
    fn a_start_that_is_too_short_hides_nothing_of_what_follows() {
        let long = "word ".repeat(LONGEST / 5 + SHORTEST);
        for start in ["x".repeat(SHORTEST - 2) + "\n\n", " ".repeat(LONGEST)] {
            let mut pieces = Pieces::default();
            pieces.push(&format!("{start}{long}the end"));
            pieces.finish();
            let found: Vec<String> = std::iter::from_fn(|| pieces.take()).collect();
            assert!(found.concat().ends_with("the end"), "{found:?}");
        }
    }
}
