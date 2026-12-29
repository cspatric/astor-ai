//! Takes turns in a conversation: notices when someone starts to speak, what
//! they are saying, and when they are done, as opposed to pausing to think.

use serde::Serialize;

use crate::ears::{RATE, join};

/// What the voice detector reads at a time.
pub const FRAME: usize = 512;

/// Chances, from 0 to 1, that there is a voice in a frame. In between, nothing
/// changes, so that a voice fading out does not flicker.
const VOICE: f32 = 0.5;
const SILENCE: f32 = 0.35;

/// How long a voice must last to count, so that a click does not.
const START: usize = ms(90);
/// Kept from before that, because speech is noticed a little late.
const LEAD: usize = ms(320);
const FIRST_CAPTION: usize = ms(480);
const NEXT_CAPTION: usize = ms(800);
/// Worth finding out whether the sentence is over.
const BREATH: usize = ms(250);
/// Time to answer, if the sentence sounds and reads like it is over.
const PAUSE: usize = ms(640);
/// Time to answer, if it does not.
const PATIENCE: usize = ms(1600);
/// Longer speech is read in parts, cut at a pause if there is one.
const LONG: usize = ms(20_000);
const LONGEST: usize = ms(30_000);

const fn ms(duration: usize) -> usize {
    duration * RATE / 1000
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Heard {
    Ready,
    SpeechStart,
    /// What was understood so far, which may still change.
    Partial {
        text: String,
    },
    /// The end of someone's turn. Empty when it was only noise.
    Final {
        text: String,
    },
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Report(Heard),
    /// This has to be read, and the result given to [`Listener::understood`].
    Read {
        audio: Vec<f32>,
        /// The speaker went quiet: find out whether they are done.
        paused: bool,
    },
}

pub struct Listener {
    /// See [`Language::links`](crate::language::Language::links).
    links: &'static [&'static str],
    /// The last moments of silence, or everything since someone began to speak.
    audio: Vec<f32>,
    speaking: bool,
    voiced: usize,
    quiet: usize,
    next_caption: usize,
    /// How much of the audio is being read right now.
    reading: Option<usize>,
    read: Reading,
    /// The beginning of a long speech, whose audio is no longer needed.
    before: String,
}

#[derive(Default)]
struct Reading {
    until: usize,
    text: String,
    /// Known only when the speaker had gone quiet.
    done: Option<bool>,
}

impl Listener {
    pub fn new(links: &'static [&'static str]) -> Self {
        Self {
            links,
            audio: Vec::new(),
            speaking: false,
            voiced: 0,
            quiet: 0,
            next_caption: 0,
            reading: None,
            read: Reading::default(),
            before: String::new(),
        }
    }

    /// Takes one frame, and the chance that there is a voice in it.
    pub fn hear(&mut self, frame: &[f32], voice: f32) -> Vec<Step> {
        self.audio.extend_from_slice(frame);
        if !self.speaking {
            self.voiced = if voice >= VOICE { self.voiced + frame.len() } else { 0 };
            let old = self.audio.len().saturating_sub(LEAD + self.voiced);
            self.audio.drain(..old);
            if self.voiced < START {
                return Vec::new();
            }
            self.speaking = true;
            self.next_caption = self.audio.len() + FIRST_CAPTION;
            return vec![Step::Report(Heard::SpeechStart)];
        }
        if voice >= VOICE {
            self.quiet = 0;
        } else if voice < SILENCE || self.quiet > 0 {
            self.quiet += frame.len();
        }
        self.advance().into_iter().collect()
    }

    /// Takes the text of the last [`Step::Read`], and whether the speaker
    /// sounded done, if that was asked.
    pub fn understood(&mut self, text: &str, done: Option<bool>) -> Vec<Step> {
        let Some(until) = self.reading.take() else { return Vec::new() };
        // Further apart as the speech grows, since each one reads everything again,
        // and when that is slow, since the end of the turn waits for the last one.
        let took = self.audio.len() - until;
        self.next_caption = (until + NEXT_CAPTION.max(until / 4).max(3 * took)).min(LONGEST);
        self.read = Reading { until, text: text.trim().to_owned(), done };
        let mut steps = Vec::new();
        let said = self.said();
        if !said.is_empty() {
            steps.push(Step::Report(Heard::Partial { text: said }));
        }
        if until >= if done.is_some() { LONG } else { LONGEST } {
            self.before = self.said();
            self.audio.drain(..until);
            self.read = Reading { until: 0, text: String::new(), done };
            self.next_caption = self.audio.len() + NEXT_CAPTION;
        }
        steps.extend(self.advance());
        steps
    }

    fn advance(&mut self) -> Option<Step> {
        // Where a voice was last heard.
        let end = self.audio.len().saturating_sub(self.quiet);
        if let Reading { until, done: Some(done), ref text } = self.read
            && until >= end
        {
            let enough = if text.is_empty() && self.before.is_empty() {
                BREATH
            } else if done && !left_hanging(&self.said(), self.links) {
                PAUSE
            } else {
                PATIENCE
            };
            return (self.quiet >= enough).then(|| self.close());
        }
        if self.reading.is_some() {
            return None;
        }
        let paused = self.quiet >= BREATH;
        if !paused && self.audio.len() < self.next_caption {
            return None;
        }
        self.reading = Some(self.audio.len());
        Some(Step::Read { audio: self.audio.clone(), paused })
    }

    fn close(&mut self) -> Step {
        let text = self.said();
        let audio = self.audio.split_off(self.audio.len().saturating_sub(LEAD));
        *self = Self { audio, ..Self::new(self.links) };
        Step::Report(Heard::Final { text })
    }

    fn said(&self) -> String {
        join(&self.before, &self.read.text)
    }
}

/// Nobody ends a sentence like "create a file with".
fn left_hanging(text: &str, links: &[&str]) -> bool {
    if text.trim_end().ends_with(['?', '!']) {
        return false;
    }
    let mut words = text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
    let last = words.next_back().unwrap_or_default().to_lowercase();
    // A single word can be an answer: "Is it from or to?" "From."
    words.count() >= 2 && links.contains(&last.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::{English, Language as _};

    /// Plays frames of voice (`#`) and silence (`.`), about 32 ms each, and
    /// answers each read with the text and verdict given.
    struct Talk {
        listener: Listener,
        text: &'static str,
        done: bool,
        /// How many frames a read takes.
        delay: usize,
        due: Option<(usize, bool)>,
        clock: usize,
        reads: Vec<usize>,
        log: Vec<(usize, Heard)>,
    }

    impl Talk {
        fn new(text: &'static str, done: bool) -> Self {
            Self {
                listener: Listener::new(English.links()),
                text,
                done,
                delay: 6,
                due: None,
                clock: 0,
                reads: Vec::new(),
                log: Vec::new(),
            }
        }

        fn play(&mut self, voice: bool, duration_ms: usize) -> &mut Self {
            for _ in 0..duration_ms.div_ceil(32) {
                self.clock += 1;
                let steps = self.listener.hear(&[0.0; FRAME], if voice { 0.9 } else { 0.02 });
                self.follow(steps);
                if let Some((at, paused)) = self.due
                    && at <= self.clock
                {
                    self.due = None;
                    let steps = self.listener.understood(self.text, paused.then_some(self.done));
                    self.follow(steps);
                }
            }
            self
        }

        fn follow(&mut self, steps: Vec<Step>) {
            for step in steps {
                match step {
                    Step::Report(heard) => self.log.push((self.clock * 32, heard)),
                    Step::Read { audio, paused } => {
                        assert!(self.due.is_none(), "two reads at the same time");
                        self.reads.push(audio.len() * 1000 / RATE);
                        self.due = Some((self.clock + self.delay, paused));
                    }
                }
            }
        }

        fn finals(&self) -> Vec<(usize, &str)> {
            let text = |(at, heard): &'_ (usize, Heard)| match heard {
                Heard::Final { .. } => Some(*at),
                _ => None,
            };
            let at: Vec<usize> = self.log.iter().filter_map(text).collect();
            let said = self.log.iter().filter_map(|(_, heard)| match heard {
                Heard::Final { text } => Some(text.as_str()),
                _ => None,
            });
            at.into_iter().zip(said).collect()
        }
    }

    #[test]
    fn a_finished_sentence_is_answered_soon() {
        // Without spaces, a whole sentence looks like a single word.
        for text in ["Create a file.", "ファイルを作って"] {
            let mut talk = Talk::new(text, true);
            talk.play(false, 1000).play(true, 2000).play(false, 3000);
            assert_eq!(talk.log[0].1, Heard::SpeechStart);
            assert!(matches!(talk.log[1].1, Heard::Partial { .. }), "a caption while speaking");
            let [(at, said)] = talk.finals()[..] else { panic!("{:?}", talk.log) };
            assert_eq!(said, text);
            assert!((3600..3750).contains(&at), "{text} closed at {at} ms");
        }
    }

    #[test]
    fn a_pause_to_think_does_not_end_the_turn() {
        let mut talk = Talk::new("Create a file called", false);
        talk.play(false, 500).play(true, 1500).play(false, 1200);
        assert_eq!(talk.finals(), []);
        talk.text = "Create a file called test.";
        talk.done = true;
        talk.play(true, 700).play(false, 2000);
        assert_eq!(talk.finals().len(), 1);
        assert_eq!(talk.finals()[0].1, "Create a file called test.");
    }

    #[test]
    fn a_sentence_left_hanging_gets_more_time() {
        let mut talk = Talk::new("Create a file with", true);
        talk.play(true, 1500).play(false, 1400);
        assert_eq!(talk.finals(), []);
        talk.play(false, 400);
        assert_eq!(talk.finals().len(), 1);

        // So long that all of it was already read, and only silence is left.
        let mut talk = Talk::new("Create a file with", true);
        talk.play(true, 21_000).play(false, 1400);
        assert_eq!(talk.finals(), []);

        let hanging = |text| left_hanging(text, English.links());
        assert!(hanging("Change the background to"));
        assert!(!hanging("From"));
        assert!(!hanging("What is it for?"));
        assert!(!hanging("Change the background."));
    }

    #[test]
    fn a_click_is_ignored_and_a_noise_ends_quickly() {
        let mut talk = Talk::new("", false);
        talk.play(false, 500).play(true, 64).play(false, 1000);
        assert_eq!(talk.log, []);
        talk.play(true, 400).play(false, 640);
        assert_eq!(talk.log[0].1, Heard::SpeechStart);
        assert_eq!(talk.finals().len(), 1, "{:?}", talk.log);
        assert_eq!(talk.finals()[0].1, "");
    }

    #[test]
    fn the_beginning_is_not_lost() {
        let mut talk = Talk::new("Hi.", true);
        talk.play(false, 5000).play(true, 200).play(false, 1000);
        // The voice, what came just before it, and the pause that ended it.
        let [read] = talk.reads[..] else { panic!("{:?}", talk.reads) };
        assert!((700..850).contains(&read), "read {read} ms");
    }

    #[test]
    fn a_slow_read_only_delays_the_answer() {
        let mut talk = Talk::new("Hi, how are you?", true);
        talk.delay = 40;
        talk.play(true, 1000).play(false, 4000).play(true, 1000).play(false, 4000);
        assert_eq!(talk.finals().len(), 2);
    }

    #[test]
    fn captions_wait_longer_for_a_slow_reader() {
        let closest = |delay| {
            let mut talk = Talk::new("part", false);
            talk.delay = delay;
            talk.play(true, 12_000);
            talk.reads.windows(2).map(|reads| reads[1] - reads[0]).min().unwrap()
        };
        assert!((800..850).contains(&closest(3)), "{} ms", closest(3));
        assert!(closest(40) >= 3 * 40 * 32, "{} ms", closest(40));
    }

    #[test]
    fn a_long_speech_is_read_in_parts() {
        let mut talk = Talk::new("part", false);
        for _ in 0..12 {
            talk.play(true, 4700).play(false, 300);
        }
        talk.done = true;
        talk.play(false, 2000);
        let longest = talk.reads.iter().max().unwrap();
        assert!(*longest <= 31_000, "read {longest} ms at once");
        let [(_, text)] = talk.finals()[..] else { panic!("{:?}", talk.log) };
        assert_eq!(text, "part part part");

        // Without any pause it still has to be cut somewhere.
        let mut talk = Talk::new("part", true);
        talk.play(true, 70_000).play(false, 2000);
        assert!(talk.reads.iter().all(|read| *read <= 32_000), "{:?}", talk.reads);
        assert_eq!(talk.finals()[0].1, "part part part");

        let mut talk = Talk::new("部分", true);
        talk.play(true, 70_000).play(false, 2000);
        assert_eq!(talk.finals()[0].1, "部分部分部分", "Japanese has no spaces");
    }
}
