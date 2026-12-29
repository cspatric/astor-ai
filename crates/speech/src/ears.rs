//! Understands speech. Everything runs on this computer's processor.

use std::{
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
};

use anyhow::Context as _;
use transcribe_cpp::{
    Model, RunOptions, Session, SessionOptions, TranscriptStyle, TurnOptions, TurnSession, VadOptions, VadSegment,
    VadSession,
};

/// Samples per second in everything heard.
pub const RATE: usize = 16_000;
const SAMPLES_PER_MS: i64 = 16;

const READER: &str = "cohere-transcribe-2.0-nano-Q8_0.gguf";
const DETECTOR: &str = "silero-vad-v6.2-F32.gguf";
const JUDGE: &str = "smart-turn-v3.2-Q8_0.gguf";

/// The most the reader takes at once, with some room.
const LONGEST_MS: i32 = 28_000;

pub struct Ears {
    reader: Mutex<Session>,
    /// The codes of the languages that the reader knows.
    languages: Vec<String>,
    judge: Mutex<TurnSession>,
    detector: Model,
}

impl Ears {
    pub fn are_in(folder: &Path) -> bool {
        [READER, DETECTOR, JUDGE].iter().all(|name| folder.join(name).is_file())
    }

    pub fn open(folder: &Path, threads: i32) -> anyhow::Result<Self> {
        let load = |name: &str| Model::load(folder.join(name)).with_context(|| format!("cannot load {name}"));
        let session = SessionOptions { n_threads: threads, ..SessionOptions::default() };
        let reader = load(READER)?;
        Ok(Self {
            languages: reader.capabilities()?.languages,
            reader: Mutex::new(reader.session_with(&session)?),
            judge: Mutex::new(load(JUDGE)?.turn_session()?),
            detector: load(DETECTOR)?,
        })
    }

    /// Tells voices from other sounds as they arrive.
    pub fn detector(&self) -> anyhow::Result<VadSession> {
        Ok(self.detector.vad_session()?)
    }

    /// What is said in up to half a minute of audio, in the language with this code.
    pub fn read(&self, audio: &[f32], language: &str) -> anyhow::Result<String> {
        let options = RunOptions {
            language: hint(&self.languages, language),
            transcript_style: TranscriptStyle::Clean,
            ..RunOptions::default()
        };
        let text = match lock(&self.reader).run(audio, &options) {
            Ok(read) => read.text,
            // Music and noise can make it ramble until it is cut off.
            Err(error) => match error.partial() {
                Some(read) => {
                    tracing::warn!("reading was cut short: {error}");
                    read.text.clone()
                }
                None => return Err(error.into()),
            },
        };
        // Noise can come out as a lone punctuation mark.
        Ok(if text.contains(char::is_alphanumeric) { text.trim().to_owned() } else { String::new() })
    }

    /// Whether the speaker sounds done, going by the intonation.
    pub fn sounds_done(&self, audio: &[f32]) -> anyhow::Result<bool> {
        Ok(lock(&self.judge).run(audio, &TurnOptions::default())?.ended)
    }

    /// What is said in a recording of any length.
    pub fn transcribe(&self, audio: &[f32], language: &str) -> anyhow::Result<String> {
        let options =
            VadOptions { min_silence_ms: 300, speech_pad_ms: 200, max_speech_ms: LONGEST_MS, ..VadOptions::default() };
        let speech = self.detector()?.run(audio, &options)?.segments;
        let mut said = String::new();
        for (start, end) in parts(&speech) {
            said = join(&said, &self.read(&audio[start.min(audio.len())..end.min(audio.len())], language)?);
        }
        Ok(said)
    }
}

/// What to tell the reader about the language. It refuses one that it does not
/// know, but when it is told nothing, it finds out which one it hears.
fn hint(known: &[String], language: &str) -> Option<String> {
    known.iter().find(|known| *known == language).cloned()
}

/// Joins stretches of speech into the longest parts that can be read at once:
/// the more context, the better the reading.
fn parts(speech: &[VadSegment]) -> Vec<(usize, usize)> {
    let longest = i64::from(LONGEST_MS) * SAMPLES_PER_MS;
    let mut parts: Vec<(i64, i64)> = Vec::new();
    for segment in speech {
        match parts.last_mut() {
            Some((start, end)) if segment.end_sample - *start <= longest => *end = segment.end_sample,
            _ => parts.push((segment.start_sample, segment.end_sample)),
        }
    }
    let position = |sample: i64| usize::try_from(sample).unwrap_or_default();
    parts.into_iter().map(|(start, end)| (position(start), position(end))).collect()
}

/// Puts together what was said in two parts. Chinese and Japanese have no spaces
/// between words, and the letters at the edges tell, as nobody may know the language.
pub fn join(before: &str, after: &str) -> String {
    let spaced = |edge: Option<char>| edge.is_some_and(|c| !stands_close(c));
    let space = if spaced(before.chars().next_back()) && spaced(after.chars().next()) { " " } else { "" };
    format!("{before}{space}{after}")
}

/// Kana, Chinese characters, and the wide marks that go with them.
fn stands_close(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{30FF}'
            | '\u{3400}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{20000}'..='\u{3FFFF}'
    )
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_recording_is_read_in_parts_cut_at_silences() {
        let second = 1000 * SAMPLES_PER_MS;
        let segment = |start: i64, end: i64| {
            let mut segment = VadSegment::default();
            (segment.start_sample, segment.end_sample) = (start * second, end * second);
            segment
        };
        let speech = [segment(1, 10), segment(11, 20), segment(22, 28), segment(30, 45), segment(46, 74)];
        let seconds: Vec<_> = parts(&speech).iter().map(|(from, to)| (from / RATE, to / RATE)).collect();
        assert_eq!(seconds, [(1, 28), (30, 45), (46, 74)]);
        assert_eq!(parts(&[]), []);
    }

    #[test]
    fn a_language_that_the_reader_does_not_know_is_left_for_it_to_find_out() {
        let known = ["en", "pt"].map(str::to_owned);
        assert_eq!((hint(&known, "pt").as_deref(), hint(&known, "uk")), (Some("pt"), None));
    }

    #[test]
    fn parts_are_joined_the_way_their_language_is_written() {
        for (before, after, whole) in [
            ("Create a file.", "Then run it.", "Create a file. Then run it."),
            ("파일을 만들고", "테스트해 줘.", "파일을 만들고 테스트해 줘."),
            ("ファイルを作って。", "テストして。", "ファイルを作って。テストして。"),
            ("创建一个文件,", "然后运行测试。", "创建一个文件,然后运行测试。"),
            // Names keep their spaces in any language.
            ("用 Docker", "Compose 运行。", "用 Docker Compose 运行。"),
            ("用 Docker", "运行。", "用 Docker运行。"),
            // Nothing was understood in one of them.
            ("", "Hi.", "Hi."),
            ("Hi.", "", "Hi."),
        ] {
            assert_eq!(join(before, after), whole);
        }
    }
}
