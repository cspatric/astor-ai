//! Notices when a model is stuck writing the same thing over and over.

const WINDOW: usize = 3000;
const MAX_PERIOD: usize = 160;
const CHECK_EVERY: usize = 400;
/// No line of a drawing is made of more equal pieces. Every space is like any other,
/// whatever its length.
const MOST_ALIKE: usize = 400;

#[derive(Default)]
pub struct Watch {
    tail: Vec<u8>,
    unchecked: usize,
    /// The last piece, and how many like it came in a row.
    piece: String,
    alike: usize,
}

impl Watch {
    /// Takes in what the server sent at once, and returns true when the model is
    /// getting nowhere.
    pub fn push(&mut self, piece: &str) -> bool {
        self.is_the_same(piece.trim()) || self.is_a_cycle(piece)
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
