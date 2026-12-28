//! Notices when a model is stuck writing the same thing over and over.

const WINDOW: usize = 3000;
const MAX_PERIOD: usize = 160;
const CHECK_EVERY: usize = 400;

#[derive(Default)]
pub struct Watch {
    tail: Vec<u8>,
    unchecked: usize,
}

impl Watch {
    /// Returns true once the last [`WINDOW`] bytes are one short cycle.
    pub fn push(&mut self, text: &str) -> bool {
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
}
