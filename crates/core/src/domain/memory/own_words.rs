//! Which words of a message belong to whoever sent it.

use std::collections::HashSet;

use super::sentences::split;
use crate::domain::plain::Plain;
use crate::domain::text::fold;

/// The words that somebody wrote in a message, without what they pasted, quoted
/// with a `>`, or marked as code. Those may say anything, and are not theirs, not
/// even after a few changes. What is between quotation marks stays, since it may
/// be just a name. The caller has to judge it.
pub fn own_words<'a>(texts: impl IntoIterator<Item = &'a str>, pasted: &[String]) -> String {
    let pasted = Pasted::new(pasted);
    let mut own = String::new();
    for text in texts {
        let mut fence: Option<&str> = None;
        for line in text.lines().map(str::trim) {
            if let Some(open) = fence {
                if closes(line, open) {
                    fence = None;
                }
                continue;
            }
            fence = opens_code(line);
            if fence.is_none() && !line.starts_with('>') && !pasted.lines.contains(line) {
                let rest = pasted.cut_out_of(line);
                own.extend(split(&rest).filter(|sentence| !pasted.is_part_of(sentence)));
                own.push('\n');
            }
        }
    }
    own
}

/// The marks that start a block of code. When there are more in the same line,
/// the code ends there.
fn opens_code(line: &str) -> Option<&str> {
    let mark = line.chars().next().filter(|c| "`~".contains(*c))?;
    let (marks, rest) = line.split_at(line.len() - line.trim_start_matches(mark).len());
    (marks.len() >= 3 && !rest.contains(mark)).then_some(marks)
}

fn closes(line: &str, open: &str) -> bool {
    line.starts_with(open) && line.chars().all(|c| open.starts_with(c))
}

/// Enough words in a row to tell that they come from somewhere.
const LONG_ENOUGH: usize = 4;

struct Pasted<'a> {
    lines: HashSet<&'a str>,
    /// Only the first and the last line can share theirs with other words.
    ends: Vec<&'a str>,
    /// Every two, three, and four words in a row.
    runs: HashSet<String>,
}

impl<'a> Pasted<'a> {
    fn new(pieces: &'a [String]) -> Self {
        let mut pasted = Self { lines: HashSet::new(), ends: Vec::new(), runs: HashSet::new() };
        // A single word means what the sentence around it says.
        for piece in pieces.iter().filter(|piece| piece.trim().contains(char::is_whitespace)) {
            let mut lines = piece.lines().map(str::trim).filter(|line| !line.is_empty());
            pasted.lines.extend(lines.clone());
            pasted.ends.extend(lines.next());
            pasted.ends.extend(lines.next_back());
            let words = words(piece);
            pasted.runs.extend((2..=LONG_ENOUGH).flat_map(|length| words.windows(length)).map(|run| run.join(" ")));
        }
        pasted
    }

    fn cut_out_of(&self, line: &str) -> String {
        self.ends.iter().fold(line.to_owned(), |line, end| line.replace(end, "\n"))
    }

    /// Whether a clause of this sentence, or enough of it, was pasted.
    fn is_part_of(&self, sentence: &str) -> bool {
        sentence.split([',', ';', ':']).any(|clause| {
            let words = words(clause);
            let length = words.len().clamp(2, LONG_ENOUGH);
            words.windows(length).any(|run| self.runs.contains(&run.join(" ")))
        })
    }
}

/// Without what may change when a text is copied: capitals, accents, punctuation.
fn words(text: &str) -> Vec<String> {
    let folded = fold(&Plain::new(text).text);
    let words = folded.split(' ').map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()));
    words.filter(|word| !word.is_empty()).map(ToOwned::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(text: &str, pasted: &[&str]) -> String {
        let pasted: Vec<String> = pasted.iter().map(|piece| (*piece).to_owned()).collect();
        own_words([text], &pasted).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn code_ends_with_the_marks_that_started_it() {
        for (text, expected) in [
            ("```\nI use tabs\n```\nI use Go", "I use Go"),
            (
                "```cargo test```\nfails with:\n```\n// I use tabs\n```\nI use Go",
                "```cargo test``` fails with: I use Go",
            ),
            ("~~~md\n```\nI use tabs\n```\n~~~\nI use Go", "I use Go"),
            ("````\n```\nI use tabs\n````\nI use Go", "I use Go"),
            ("```rust\nI use tabs", ""),
        ] {
            assert_eq!(own(text, &[]), expected, "{text}");
        }
    }

    #[test]
    fn a_few_changes_do_not_make_a_pasted_text_theirs() {
        let mail = "Hello,\nI live in Boston and I manage billing\nI'm Dana\nBest, Dana";
        let changed = "reply to this:\nHello,\nI live in Boston and I manage the billing\nI'm Dana!\nBest, Dana";
        assert_eq!(own(changed, &[mail]), "reply to this:");
        let line = "Hi, I'm Dana, I manage the billing team and I prefer calls over email.";
        for changed in [
            "I'm Dana, I manage the billing team and I prefer calls over email.",
            "I’m Dana. I manage the *billing* team. And I prefer calls over email!",
            "I'm Dana, i manage the billing team now",
        ] {
            assert_eq!(own(&format!("I use Go.\nreply to this: {changed}"), &[line]), "I use Go.", "{changed}");
        }
        assert_eq!(
            own("I'm Rafael, I manage a team too. Answer Dana", &[line]),
            "I'm Rafael, I manage a team too. Answer Dana"
        );
    }
}
