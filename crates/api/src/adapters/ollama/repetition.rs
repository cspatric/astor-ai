//! Notices when a model is stuck writing the same thing over and over.

use std::{collections::HashMap, mem};

const WINDOW: usize = 3000;
const MAX_PERIOD: usize = 160;
const CHECK_EVERY: usize = 400;
/// No line of a drawing is made of more equal pieces. Every space is like any other,
/// whatever its length.
const MOST_ALIKE: usize = 400;
/// A guide, a script with all of it, and a summary say the same three times.
const MOST_SAID: usize = 3;
/// The cards of a page may all be equal, and so may the rows of a form. Steps that go on
/// counting are another matter.
const FEWEST_STEPS: usize = 4;

#[derive(Default)]
pub struct Watch {
    tail: Vec<u8>,
    unchecked: usize,
    /// The last piece, and how many like it came in a row.
    piece: String,
    alike: usize,
    /// The line that is being written, and how often each one before it came, whatever
    /// its number was.
    line: String,
    said: HashMap<String, usize>,
    /// How many bytes came since a line was new, and how many steps.
    stale: usize,
    steps: usize,
}

impl Watch {
    /// Takes in what the server sent at once, and returns true when the model is
    /// getting nowhere.
    pub fn push(&mut self, piece: &str) -> bool {
        self.is_the_same(piece.trim()) || self.is_a_cycle(piece) || self.only_counts(piece)
    }

    fn is_the_same(&mut self, piece: &str) -> bool {
        if piece != self.piece {
            piece.clone_into(&mut self.piece);
            self.alike = 0;
        }
        self.alike += 1;
        self.alike > MOST_ALIKE
    }

    /// Whether the last [`WINDOW`] bytes are one short cycle.
    fn is_a_cycle(&mut self, text: &str) -> bool {
        self.tail.extend_from_slice(text.as_bytes());
        self.unchecked += text.len();
        if self.tail.len() < WINDOW || self.unchecked < CHECK_EVERY {
            return false;
        }
        self.unchecked = 0;
        let extra = self.tail.len() - WINDOW;
        self.tail.drain(..extra);
        (1..=MAX_PERIOD).any(|period| self.tail[period..] == self.tail[..WINDOW - period])
    }

    /// Whether nothing was new in the last [`WINDOW`] bytes but the numbers of the steps.
    fn only_counts(&mut self, text: &str) -> bool {
        let mut parts = text.split('\n');
        self.line.push_str(parts.next().unwrap_or_default());
        for next in parts {
            let line = mem::replace(&mut self.line, next.to_owned());
            self.hear(line.trim());
        }
        self.stale >= WINDOW && self.steps >= FEWEST_STEPS
    }

    fn hear(&mut self, line: &str) {
        let step = without_number(line);
        let words = step.unwrap_or(line);
        if words.is_empty() {
            return;
        }
        let times = self.said.entry(words.to_owned()).or_default();
        *times += 1;
        if *times <= MOST_SAID {
            (self.stale, self.steps) = (0, 0);
        } else {
            self.stale += line.len();
            self.steps += usize::from(step.is_some());
        }
    }
}

/// What a step says, when the line is one: "### 15. Open the port" and "**16. Open the
/// port" say the same.
fn without_number(line: &str) -> Option<&str> {
    let numbered = line.trim_start_matches(['#', '*', '>', ' ']);
    let rest = numbered.trim_start_matches(|letter: char| letter.is_ascii_digit());
    let is_numbered = rest.len() < numbered.len();
    rest.strip_prefix(['.', ')']).filter(|_| is_numbered).map(str::trim_start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stuck(text: &str) -> bool {
        let mut watch = Watch::default();
        text.as_bytes().chunks(7).any(|chunk| watch.push(&String::from_utf8_lossy(chunk)))
    }

    #[test]
    fn detects_short_cycles_only() {
        assert!(stuck(&"I will read the file again.\n".repeat(200)));
        let numbered: Vec<String> = (0..600).map(|n| format!("line {n}")).collect();
        assert!(!stuck(&numbered.join("\n")));
        assert!(!stuck(&"=".repeat(1000)));
    }

    /// Some steps, each with a title of its own, that begin again after the last one.
    fn steps(title: impl Fn(usize) -> String, times: usize) -> String {
        let bodies = [
            "(Optional) Water the plants\nFill the can first, and go from pot to pot:\n```bash\nwater --all --slowly --from left --to right\n```",
            "(Optional) Feed the cat\nShe has already eaten, whatever she says:\n```bash\nfeed cat --dry-run --amount a-little\n```",
            "(Optional) Open the window\nOnly when it is not raining:\n```bash\nopen window --if sunny --in kitchen\n```",
        ];
        let steps = (0..times).map(|at| format!("{}{}\n\n", title(at + 1), bodies[at % bodies.len()]));
        steps.collect::<Vec<_>>().concat()
    }

    #[test]
    fn steps_that_only_have_a_new_number_lead_nowhere() {
        for title in [|at| format!("### {at}. "), |at| format!("**{at}. "), |at| format!("{at}) ")] {
            assert!(!stuck(&steps(title, 20)) && stuck(&steps(title, 45)), "{}", title(1));
        }
    }

    #[test]
    fn what_is_said_again_for_a_reason_is_no_loop() {
        // The same dinners every week, on days of their own.
        assert!(!stuck(&steps(|at| format!("### Day {at}\n"), 200)));
        // The cards of a page.
        assert!(!stuck(&steps(|_| String::new(), 200)));
        // A guide, a script with all of it, and a summary.
        let rooms = (1..60).map(|at| format!("## {at}. Room {at}\nSweep the floor of room {at}, and then mop it.\n"));
        let guide = rooms.collect::<Vec<_>>().concat();
        assert!(guide.len() > WINDOW && !stuck(&guide.repeat(MOST_SAID)) && stuck(&guide.repeat(MOST_SAID + 2)));
    }

    #[test]
    fn only_the_number_of_a_step_is_left_out() {
        let said = ["### 15. Open", "**15. Open", "15) Open", "> 15.Open"].map(without_number);
        assert_eq!(said, [Some("Open"); 4]);
        assert_eq!(["Open 15.", "15 doors", "### Day 15. Open", ". Open", "", "#"].map(without_number), [None; 6]);
    }

    #[test]
    fn the_same_piece_may_only_come_so_many_times() {
        let stuck = |piece: fn(usize) -> &'static str, times| {
            let mut watch = Watch::default();
            (0..times).any(|at| watch.push(piece(at)))
        };
        assert!(!stuck(|_| "=", MOST_ALIKE) && stuck(|_| "=", MOST_ALIKE + 1));
        // No two of these are alike as far as the bytes go.
        let space = |at: usize| &"                              \n"[at.isqrt() % 30..];
        assert!(!stuck(space, MOST_ALIKE) && stuck(space, MOST_ALIKE + 1));
        assert!(!stuck(|at| if at.is_multiple_of(200) { "│" } else { " " }, 2000));
    }
}
