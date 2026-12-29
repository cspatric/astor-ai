//! Understands speech. Everything runs on this computer's processor.

use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::Context as _;
use serde::Serialize;
use transcribe_cpp::{
    Feature, Model, RunOptions, Session, SessionOptions, TranscriptStyle, TurnOptions, TurnSession, VadOptions,
    VadSegment, VadSession,
};

use crate::lazy::Lazy;

/// Samples per second in everything heard.
pub const RATE: usize = 16_000;
const SAMPLES_PER_MS: i64 = 16;

const DETECTOR: &str = "silero-vad-v6.2-F32.gguf";
const JUDGE: &str = "smart-turn-v3.2-Q8_0.gguf";

/// The most a transcriber takes at once, with some room.
const LONGEST_MS: i32 = 28_000;

/// A model that turns speech into text.
struct Make {
    id: &'static str,
    name: &'static str,
    file: &'static str,
    /// The languages that it knows, by their codes.
    languages: &'static [&'static str],
    /// The ones in which it makes fewer mistakes than the makes before it.
    best_in: &'static [&'static str],
}

/// The first is the fastest, and the best in nearly every language that it knows.
const MAKES: [Make; 2] = [
    Make {
        id: "cohere",
        name: "Cohere Transcribe",
        file: "cohere-transcribe-2.0-nano-Q8_0.gguf",
        languages: &["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"],
        best_in: &[],
    },
    Make {
        id: "qwen",
        name: "Qwen3-ASR",
        file: "Qwen3-ASR-0.6B-Q8_0.gguf",
        languages: &[
            "ar", "cs", "da", "de", "el", "en", "es", "fa", "fi", "fil", "fr", "hi", "hu", "id", "it", "ja", "ko",
            "mk", "ms", "nl", "pl", "pt", "ro", "ru", "sv", "th", "tr", "vi", "yue", "zh",
        ],
        best_in: &["zh"],
    },
];

/// What it takes to understand speech. All of it loads when it is first needed.
pub struct Ears {
    transcribers: Vec<Transcriber>,
    turns: Lazy<Turns>,
}

struct Transcriber {
    make: &'static Make,
    reader: Lazy<Reader>,
}

struct Reader {
    session: Mutex<Session>,
    style: TranscriptStyle,
}

/// Notices voices, and judges whether somebody is done talking.
struct Turns {
    detector: Model,
    judge: Mutex<TurnSession>,
}

/// A transcriber that can be chosen.
#[derive(Serialize)]
pub struct Choice {
    id: &'static str,
    name: &'static str,
    languages: &'static [&'static str],
    /// The ones in which it is the one that listens.
    listens_in: Vec<&'static str>,
}

impl Ears {
    /// Finds who can listen in this folder, without loading anything.
    pub fn open(folder: &Path, threads: i32) -> anyhow::Result<Self> {
        let there = |name: &str| folder.join(name).is_file();
        let ears = Self::new(MAKES.iter().filter(|make| there(make.file)), folder, threads);
        let whole = !ears.transcribers.is_empty() && there(DETECTOR) && there(JUDGE);
        anyhow::ensure!(whole, "missing files in {}", folder.display());
        Ok(ears)
    }

    /// Everybody who could listen, with no models behind them.
    #[cfg(test)]
    pub fn stub() -> Self {
        Self::new(MAKES.iter(), Path::new("nowhere"), 1)
    }

    fn new(makes: impl Iterator<Item = &'static Make>, folder: &Path, threads: i32) -> Self {
        let transcriber = |make: &'static Make| {
            let file = folder.join(make.file);
            Transcriber { make, reader: Lazy::new(move || Reader::load(&file, threads)) }
        };
        let [detector, judge] = [DETECTOR, JUDGE].map(|name| folder.join(name));
        let turns = Lazy::new(move || {
            Ok(Turns { detector: load(&detector)?, judge: Mutex::new(load(&judge)?.turn_session()?) })
        });
        Self { transcribers: makes.map(transcriber).collect(), turns }
    }

    /// Who can listen, and who does in each language when this one was asked for.
    pub fn list(&self, asked: Option<&str>) -> Vec<Choice> {
        let choice = |Transcriber { make, .. }: &Transcriber| {
            let listens = |language: &&str| self.transcriber(language, asked).make.id == make.id;
            let listens_in = make.languages.iter().copied().filter(listens).collect();
            Choice { id: make.id, name: make.name, languages: make.languages, listens_in }
        };
        self.transcribers.iter().map(choice).collect()
    }

    /// The best one for a language, or the one asked for if it knows that language too.
    fn transcriber(&self, language: &str, asked: Option<&str>) -> &Transcriber {
        let rank = |Transcriber { make, .. }: &&Transcriber| {
            (make.hint(language).is_none(), asked != Some(make.id), !make.best_in.contains(&language))
        };
        self.transcribers.iter().min_by_key(rank).expect("there is at least one")
    }

    /// Gets ready to listen in the language with this code. Blocks while loading.
    pub fn tuned(&self, language: &str, asked: Option<&str>) -> anyhow::Result<Ear> {
        let Transcriber { make, reader } = self.transcriber(language, asked);
        Ok(Ear { reader: reader.get()?, turns: self.turns.get()?, hint: make.hint(language) })
    }

    pub fn rest(&self, idle: Duration) {
        for transcriber in &self.transcribers {
            transcriber.reader.rest(idle);
        }
        self.turns.rest(idle);
    }
}

impl Make {
    /// What to tell the model about a language. It refuses one that it does not
    /// know, but when it is told nothing, it finds out which one it hears.
    fn hint(&self, language: &str) -> Option<&'static str> {
        self.languages.iter().copied().find(|known| *known == language)
    }
}

impl Reader {
    fn load(file: &Path, threads: i32) -> anyhow::Result<Self> {
        let model = load(file)?;
        let tidies = model.supports(Feature::TranscriptStyle);
        let style = if tidies { TranscriptStyle::Clean } else { TranscriptStyle::Default };
        let options = SessionOptions { n_threads: threads, ..SessionOptions::default() };
        Ok(Self { session: Mutex::new(model.session_with(&options)?), style })
    }
}

/// Listens in one language. What it needs stays in memory while it is around.
pub struct Ear {
    reader: Arc<Reader>,
    turns: Arc<Turns>,
    /// See [`Make::hint`].
    hint: Option<&'static str>,
}

impl Ear {
    /// Tells voices from other sounds as they arrive.
    pub fn detector(&self) -> anyhow::Result<VadSession> {
        Ok(self.turns.detector.vad_session()?)
    }

    /// What is said in up to half a minute of audio.
    pub fn read(&self, audio: &[f32]) -> anyhow::Result<String> {
        let options = RunOptions {
            language: self.hint.map(str::to_owned),
            transcript_style: self.reader.style,
            ..RunOptions::default()
        };
        let text = match lock(&self.reader.session).run(audio, &options) {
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
        Ok(clean(&text).to_owned())
    }

    /// Whether the speaker sounds done, going by the intonation.
    pub fn sounds_done(&self, audio: &[f32]) -> anyhow::Result<bool> {
        Ok(lock(&self.turns.judge).run(audio, &TurnOptions::default())?.ended)
    }

    /// What is said in a recording of any length.
    pub fn transcribe(&self, audio: &[f32]) -> anyhow::Result<String> {
        let options =
            VadOptions { min_silence_ms: 300, speech_pad_ms: 200, max_speech_ms: LONGEST_MS, ..VadOptions::default() };
        let speech = self.detector()?.run(audio, &options)?.segments;
        let mut said = String::new();
        for (start, end) in parts(&speech) {
            said = join(&said, &self.read(&audio[start.min(audio.len())..end.min(audio.len())])?);
        }
        Ok(said)
    }
}

/// What was said, out of what a transcriber writes.
fn clean(text: &str) -> &str {
    // Qwen3-ASR has two marks for the end, and the library only stops at the other
    // one: what comes next is about something else.
    let text = text.split("<|endoftext|>").next().unwrap_or_default().trim();
    // Noise can come out as a lone punctuation mark.
    if text.contains(char::is_alphanumeric) { text } else { "" }
}

fn load(file: &Path) -> anyhow::Result<Model> {
    Model::load(file).with_context(|| format!("cannot load {}", file.display()))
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
    fn only_what_was_said_is_kept() {
        for (written, heard) in [(" Hi. ", "Hi."), ("…", ""), ("In the mor<|endoftext|>Human Rights", "In the mor")] {
            assert_eq!(clean(written), heard);
        }
    }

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
    fn the_best_one_listens_in_each_language_unless_the_user_chooses() {
        let ears = Ears::stub();
        for (language, asked, id) in [
            ("pt", None, "cohere"),
            ("pt", Some("qwen"), "qwen"),
            ("zh", None, "qwen"),
            ("zh", Some("cohere"), "cohere"),
            // Nobody else knows it.
            ("tr", None, "qwen"),
            ("tr", Some("cohere"), "qwen"),
            // It was taken away since it was chosen.
            ("pt", Some("another"), "cohere"),
            // Nobody knows this one.
            ("uk", None, "cohere"),
            ("uk", Some("qwen"), "qwen"),
        ] {
            assert_eq!(ears.transcriber(language, asked).make.id, id, "{language} with {asked:?}");
        }
    }

    #[test]
    fn a_language_that_a_model_does_not_know_is_left_for_it_to_find_out() {
        let [cohere, qwen] = &MAKES;
        assert_eq!((cohere.hint("pt"), cohere.hint("tr"), qwen.hint("tr")), (Some("pt"), None, Some("tr")));
    }

    #[test]
    fn the_second_transcriber_is_optional() {
        let folder = tempfile::tempdir().unwrap();
        let bring = |file: &str| std::fs::write(folder.path().join(file), "").unwrap();
        let listening = |language: &str| {
            let choices = Ears::open(folder.path(), 1).ok()?.list(None);
            Some(choices.iter().filter(|choice| choice.listens_in.contains(&language)).count())
        };
        bring(DETECTOR);
        bring(JUDGE);
        assert_eq!(listening("pt"), None, "nobody can listen");
        bring(MAKES[0].file);
        assert_eq!((listening("pt"), listening("tr")), (Some(1), Some(0)));
        bring(MAKES[1].file);
        assert_eq!((listening("pt"), listening("tr")), (Some(1), Some(1)));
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
