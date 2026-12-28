use super::RATE;
use crate::samples::from_bytes;

/// 10 ms of 16-bit samples.
const STEP: usize = RATE as usize / 100 * 2;
/// Kept before the voice, so that it does not start with a click.
const LEAD: usize = 5 * STEP;
/// Kept after it: the usual pause between two sentences.
const TAIL: usize = 40 * STEP;
/// Lower than any breath, such as the one before the first word.
const SILENCE: f32 = 0.0008;
/// Anything lower, once the voice has started, only matters if there is more of
/// it to come: some sentences end in a long hiss.
const VOICE: f32 = 0.003;

/// Shortens the silence around a sentence. In a conversation, the one before it
/// is only delay.
#[derive(Default)]
pub struct Trim {
    /// Less than a step, waiting for the rest of it.
    rest: Vec<u8>,
    /// What is only worth hearing if something comes after it.
    quiet: Vec<u8>,
    started: bool,
}

impl Trim {
    /// Takes what was just made, and gives what can be heard by now.
    pub fn pass(&mut self, piece: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(piece.len());
        self.rest.extend_from_slice(piece);
        let whole = self.rest.len() / STEP * STEP;
        for step in self.rest.drain(..whole).as_slice().chunks(STEP) {
            if loudness(step) < if self.started { VOICE } else { SILENCE } {
                self.quiet.extend_from_slice(step);
                continue;
            }
            let from = if self.started { 0 } else { self.quiet.len().saturating_sub(LEAD) };
            self.started = true;
            out.extend(self.quiet.drain(..).skip(from));
            out.extend_from_slice(step);
        }
        out
    }

    /// What is left, once nothing else is coming. Nothing at all, if there was
    /// only silence.
    pub fn end(mut self) -> Option<Vec<u8>> {
        self.quiet.append(&mut self.rest);
        self.quiet.truncate(TAIL);
        self.started.then_some(self.quiet)
    }
}

#[allow(clippy::cast_precision_loss, reason = "a step is short")]
fn loudness(step: &[u8]) -> f32 {
    let power: f32 = from_bytes(step).map(|sample| sample * sample).sum();
    (power / (step.len() / 2) as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::to_bytes;

    /// Voice (`#`), breath (`:`), and silence (`.`), 10 ms each.
    fn sound(score: &str) -> Vec<u8> {
        let level = |mark| match mark {
            '#' => 0.2,
            ':' => 0.002,
            _ => 0.0,
        };
        score.chars().flat_map(|mark| to_bytes(&[level(mark); STEP / 2]).to_vec()).collect()
    }

    /// The length of what is heard, in steps, whatever the size of the pieces.
    #[track_caller]
    fn check(score: &str, heard: usize) {
        for size in [1, 7, STEP, 100_000] {
            let mut trim = Trim::default();
            let mut out: Vec<u8> = sound(score).chunks(size).flat_map(|piece| trim.pass(piece)).collect();
            out.extend(trim.end().unwrap_or_default());
            assert_eq!(out.len() / STEP, heard, "{score} in pieces of {size}");
        }
    }

    #[test]
    fn only_the_silence_around_the_voice_is_shortened() {
        let long = ".".repeat(80);
        check("##", 2);
        check(&format!("{long}##"), 7);
        check(&format!("##{long}"), 42);
        check(&format!("..##{long}##.."), 88);
        check(&format!("{long}::....##"), 13);
        check("##..::..##", 10);
        check(&format!("##{long}::.."), 42);
        check(&long, 0);
        check("", 0);
    }

    #[test]
    fn sound_is_not_held_back() {
        let mut trim = Trim::default();
        assert_eq!(trim.pass(&sound("....")).len(), 0);
        assert_eq!(trim.pass(&sound("#")).len(), 5 * STEP);
        assert_eq!(trim.pass(&sound("#")).len(), STEP);
    }
}
