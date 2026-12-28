//! Speaks. Each folder in the voices folder has an engine and voices for it.

mod phonon;
mod qwen;
mod trim;

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    fs,
    io::ErrorKind,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::Context as _;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

use crate::language::Language;

/// Samples per second in everything said.
pub const RATE: u32 = 24_000;
/// Describes what is in a folder.
pub const MANIFEST: &str = "voices.json";
/// How long an engine that failed is left for last.
const RECOVERY: Duration = Duration::from_mins(1);

/// Turns text into sound. Engines are heavy, so they load what they need when
/// they are first used.
pub trait Engine: Send + Sync {
    /// Hands over 16-bit samples as they are made, until told to stop.
    fn say(&self, voice: &str, text: &str, play: &mut dyn FnMut(&[u8]) -> bool) -> anyhow::Result<()>;

    /// Gives the memory back, if nobody has used it for this long.
    fn rest(&self, idle: Duration);
}

/// The failure of an engine that is well: it could not say this text, and may
/// say the next one.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ThisText(pub String);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Voice {
    /// The folder and the voice, as in "phonon/anna".
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// Whether it breathes and has moods, at the price of a graphics card.
    #[serde(default)]
    pub lifelike: bool,
}

#[derive(Debug, Deserialize)]
pub struct Manifest {
    engine: Kind,
    voices: Vec<Voice>,
    /// Words that this engine gets wrong, and how to write them so that it does not.
    #[serde(default)]
    respell: BTreeMap<String, String>,
}

/// From the best to the simplest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Qwen,
    Phonon,
}

impl Kind {
    fn is_lifelike(self) -> bool {
        self == Self::Qwen
    }
}

struct Kit {
    name: String,
    manifest: Manifest,
    engine: Box<dyn Engine>,
    respelling: Respelling,
    /// When it could not speak, which is likely to happen again for a while: the
    /// graphics card is taken, for instance.
    failed: Mutex<Option<Instant>>,
}

pub struct Voices {
    kits: Vec<Kit>,
    language: Arc<dyn Language>,
}

#[cfg(test)]
impl Voices {
    /// A single voice, "test/voice", of this engine.
    pub fn stub(engine: impl Engine + 'static) -> Self {
        let voice = Voice { id: "voice".into(), name: String::new(), about: String::new(), lifelike: false };
        let manifest = Manifest { engine: Kind::Phonon, voices: vec![voice], respell: BTreeMap::new() };
        let language = Arc::new(crate::language::English);
        Self::new(vec![Kit::new("test".into(), manifest, Box::new(engine), &*language).unwrap()], language)
    }
}

impl Voices {
    /// Finds the engines that can work here, without loading any of them.
    pub fn open(folder: &Path, language: Arc<dyn Language>) -> anyhow::Result<Self> {
        let mut kits = Vec::new();
        for entry in fs::read_dir(folder).with_context(|| format!("cannot open {}", folder.display()))? {
            let path = entry?.path();
            match Kit::open(&path, &*language) {
                Ok(kit) => kits.extend(kit),
                Err(reason) => tracing::warn!("leaving out the voices in {}: {reason:#}", path.display()),
            }
        }
        Ok(Self::new(kits, language))
    }

    fn new(mut kits: Vec<Kit>, language: Arc<dyn Language>) -> Self {
        kits.sort_by(|a, b| (a.manifest.engine, &a.name).cmp(&(b.manifest.engine, &b.name)));
        Self { kits, language }
    }

    pub fn list(&self) -> Vec<Voice> {
        let voices = |kit: &Kit| kit.manifest.voices.iter().map(|voice| kit.full(voice)).collect::<Vec<_>>();
        self.kits.iter().flat_map(voices).collect()
    }

    /// The voice asked for and then, in case it cannot speak, one of each other
    /// engine: any voice is better than silence.
    fn choices(&self, id: &str) -> Vec<(&Kit, &Voice)> {
        let asked = id.split_once('/').and_then(|(kit, voice)| {
            let kit = self.kits.iter().find(|known| known.name == kit)?;
            Some((kit, kit.manifest.voices.iter().find(|known| known.id == voice)?))
        });
        let others = self.kits.iter().filter(|kit| asked.is_none_or(|(chosen, _)| chosen.name != kit.name));
        let others = others.filter_map(|kit| Some((kit, kit.manifest.voices.first()?)));
        let mut choices: Vec<_> = asked.into_iter().chain(others).collect();
        choices.sort_by_key(|(kit, _)| kit.is_unwell());
        choices
    }

    /// Hands over the sound as it is made, with the voice it is in.
    pub fn say(&self, id: &str, text: &str, mut play: impl FnMut(&Voice, &[u8]) -> bool) -> anyhow::Result<()> {
        let text = self.language.spoken(text);
        if !text.contains(char::is_alphanumeric) {
            return Ok(());
        }
        let mut failure = anyhow::anyhow!("there are no voices");
        for (kit, voice) in self.choices(id) {
            let who = kit.full(voice);
            let mut started = false;
            let said = kit.engine.say(&voice.id, &kit.respelling.apply(&text), &mut |piece| {
                started = true;
                play(&who, piece)
            });
            let Err(error) = said else { return Ok(()) };
            if !error.is::<ThisText>() {
                kit.set_unwell(true);
            }
            if started {
                return Err(error);
            }
            tracing::warn!("{} cannot speak: {error:#}", who.id);
            failure = error;
        }
        Err(failure)
    }

    /// The first time a voice speaks takes longer: better before it is needed.
    pub fn warm_up(&self, id: &str) -> anyhow::Result<()> {
        self.say(id, self.language.greeting(), |_, _| false)
    }

    /// Gets lifelike voices their place on the graphics card, before a model
    /// takes all of it.
    pub fn take_place(&self) -> anyhow::Result<()> {
        let mut lifelike = self.kits.iter().filter(|kit| kit.manifest.engine.is_lifelike());
        let Some((kit, voice)) = lifelike.find_map(|kit| Some((kit, kit.manifest.voices.first()?))) else {
            return Ok(());
        };
        let said = kit.engine.say(&voice.id, self.language.greeting(), &mut |_| false);
        kit.set_unwell(said.is_err());
        said
    }

    pub fn rest(&self, idle: Duration) {
        for kit in &self.kits {
            kit.engine.rest(idle);
        }
    }
}

impl Kit {
    /// What is in this folder, if it is one with voices.
    fn open(folder: &Path, language: &dyn Language) -> anyhow::Result<Option<Self>> {
        let file = match fs::read(folder.join(MANIFEST)) {
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(None),
            file => file.context(MANIFEST)?,
        };
        let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut manifest: Manifest = serde_json::from_slice(&file)?;
        let engine = engine(folder, &manifest, language)?;
        manifest.leave_out_mute_voices(&name, folder);
        Self::new(name, manifest, engine, language).map(Some)
    }

    fn new(name: String, manifest: Manifest, engine: Box<dyn Engine>, language: &dyn Language) -> anyhow::Result<Self> {
        let respelling = Respelling::new(&manifest.respell, language)?;
        Ok(Self { name, manifest, engine, respelling, failed: Mutex::new(None) })
    }

    fn full(&self, voice: &Voice) -> Voice {
        let id = format!("{}/{}", self.name, voice.id);
        Voice { id, lifelike: self.manifest.engine.is_lifelike(), ..voice.clone() }
    }

    fn is_unwell(&self) -> bool {
        self.failed.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|since| since.elapsed() < RECOVERY)
    }

    fn set_unwell(&self, unwell: bool) {
        *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = unwell.then(Instant::now);
    }
}

impl Manifest {
    /// Voices that could be chosen, but would never speak.
    fn leave_out_mute_voices(&mut self, kit: &str, folder: &Path) {
        let engine = self.engine;
        self.voices.retain(|voice| {
            let id = format!("{kit}/{}", voice.id);
            // It travels in a header.
            let problem = if !id.chars().all(|c| matches!(c, ' '..='~')) {
                "its id is not plain ASCII"
            } else if engine == Kind::Qwen && !qwen::is_whole(folder, &voice.id) {
                "there are files missing"
            } else {
                return true;
            };
            tracing::warn!("leaving out the voice {id}: {problem}");
            false
        });
    }
}

/// The words of a manifest, ready to be found in a text.
struct Respelling {
    words: Regex,
    written: HashMap<String, String>,
}

impl Respelling {
    /// The text went through the language, so the words have to go too: by then,
    /// "SQL" is "S Q L".
    fn new(respell: &BTreeMap<String, String>, language: &dyn Language) -> anyhow::Result<Self> {
        let written = respell.iter().map(|(word, other)| (language.spoken(word).to_lowercase(), other.clone()));
        let written: HashMap<_, _> = written.filter(|(word, _)| !word.is_empty()).collect();
        let mut words: Vec<_> = written.keys().map(|word| regex::escape(word)).collect();
        // The first that fits is taken, and "S" would be before "S Q L".
        words.sort_by_key(|word| Reverse(word.len()));
        Ok(Self { words: Regex::new(&format!(r"(?i)\b(?:{})\b", words.join("|")))?, written })
    }

    fn apply(&self, text: &str) -> String {
        let respell = |found: &Captures<'_>| {
            self.written.get(&found[0].to_lowercase()).cloned().unwrap_or_else(|| found[0].to_owned())
        };
        self.words.replace_all(text, respell).into_owned()
    }
}

fn engine(folder: &Path, manifest: &Manifest, language: &dyn Language) -> anyhow::Result<Box<dyn Engine>> {
    Ok(match manifest.engine {
        Kind::Phonon => Box::new(phonon::Phonon::new(folder, language)?),
        Kind::Qwen => Box::new(qwen::Qwen::new(folder, language)?),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::language::English;

    /// Says the words back, as if they were sound.
    struct Echo {
        works: Arc<AtomicBool>,
        heard: Arc<Mutex<Vec<String>>>,
    }

    impl Engine for Echo {
        fn say(&self, voice: &str, text: &str, play: &mut dyn FnMut(&[u8]) -> bool) -> anyhow::Result<()> {
            self.heard.lock().unwrap().push(format!("{voice}: {text}"));
            anyhow::ensure!(self.works.load(Ordering::Relaxed), "no room on the card");
            text.split(' ').all(|word| play(word.as_bytes()));
            anyhow::ensure!(!text.ends_with("and"), "it died");
            anyhow::ensure!(!text.contains("xyz"), ThisText("it makes no sense".into()));
            Ok(())
        }

        fn rest(&self, _: Duration) {}
    }

    fn voices(best_works: &Arc<AtomicBool>) -> (Voices, Arc<Mutex<Vec<String>>>) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let kit = |name: &str, manifest: &str, works: &Arc<AtomicBool>| {
            let engine = Box::new(Echo { works: works.clone(), heard: heard.clone() });
            Kit::new(name.into(), serde_json::from_str(manifest).unwrap(), engine, &English).unwrap()
        };
        let simple = r##"{"engine":"phonon","voices":[{"id":"anna","name":"Anna"},{"id":"ben","name":"Ben","about":"Low"}],
            "respell":{"Nginx":"engine x","SQL":"sequel","S":"ess","main":"mane","#":"hash"}}"##;
        let best = r#"{"engine":"qwen","voices":[{"id":"carl","name":"Carl"}]}"#;
        let kits = vec![kit("a-simple", simple, &Arc::new(true.into())), kit("b-best", best, best_works)];
        (Voices::new(kits, Arc::new(English)), heard)
    }

    fn say(voices: &Voices, id: &str, text: &str) -> (String, usize) {
        let (mut who, mut pieces) = (String::new(), 0);
        voices
            .say(id, text, |voice, _| {
                (who, pieces) = (voice.id.clone(), pieces + 1);
                true
            })
            .unwrap();
        (who, pieces)
    }

    #[test]
    fn the_best_engine_comes_first() {
        let (voices, _) = voices(&Arc::new(true.into()));
        let ids: Vec<_> = voices.list().into_iter().map(|voice| (voice.id, voice.lifelike)).collect();
        assert_eq!(
            ids,
            [("b-best/carl".into(), true), ("a-simple/anna".into(), false), ("a-simple/ben".into(), false)]
        );
        for unknown in ["a-simple/zoe", "none/ben", "ben", "../a-simple/ben", ""] {
            assert_eq!(say(&voices, unknown, "Hi.").0, "b-best/carl", "{unknown}");
        }
        assert_eq!(say(&voices, "a-simple/ben", "All good.").0, "a-simple/ben");
    }

    #[test]
    fn text_is_written_for_the_voice_that_reads_it() {
        let (voices, heard) = voices(&Arc::new(true.into()));
        say(&voices, "a-simple/ben", "Restart Nginx 2x.");
        say(&voices, "b-best/carl", "Restart Nginx 2x.");
        assert_eq!(*heard.lock().unwrap(), ["ben: Restart engine x two times.", "carl: Restart Nginx two times."]);
    }

    #[test]
    fn words_are_respelled_however_they_were_written() {
        let (voices, heard) = voices(&Arc::new(true.into()));
        let check = |written: &str, said: &str| {
            say(&voices, "a-simple/ben", written);
            assert_eq!(heard.lock().unwrap().pop().unwrap(), format!("ben: {said}"));
        };
        check("Run SQL on NGINX.", "Run sequel on engine x.");
        check("Open src/main.py and schema.sql.", "Open source slash mane dot py and schema dot sequel.");
        check("The mainland, # and S.", "The mainland, and ess.");
    }

    #[test]
    fn a_text_with_nothing_to_say_is_silence() {
        let (voices, heard) = voices(&Arc::new(true.into()));
        for text in ["", "#", "...", "\u{1f389}"] {
            voices.say("", text, |_, _| panic!("there is nothing to hear in {text}")).unwrap();
        }
        assert_eq!(*heard.lock().unwrap(), [""; 0]);
    }

    #[test]
    fn a_voice_that_breaks_a_sentence_is_not_given_the_next_one() {
        let (voices, _) = voices(&Arc::new(true.into()));
        let mut heard = 0;
        let said = voices.say("b-best/carl", "One, two and", |_, _| {
            heard += 1;
            true
        });
        assert_eq!((said.is_err(), heard), (true, 3), "nobody starts it again from the beginning");
        assert_eq!(say(&voices, "b-best/carl", "One.").0, "a-simple/anna");
    }

    #[test]
    fn a_text_that_cannot_be_said_does_not_change_the_voice_of_the_next_one() {
        let (voices, _) = voices(&Arc::new(true.into()));
        assert!(voices.say("b-best/carl", "xyz", |_, _| true).is_err());
        assert_eq!(say(&voices, "b-best/carl", "One.").0, "b-best/carl");
    }

    #[test]
    fn another_voice_speaks_when_the_chosen_one_cannot() {
        let works = Arc::new(AtomicBool::new(false));
        let (voices, heard) = voices(&works);
        assert_eq!(say(&voices, "b-best/carl", "One two three."), ("a-simple/anna".into(), 3));
        // Having failed a moment ago, it does not delay every sentence.
        assert_eq!(say(&voices, "", "One."), ("a-simple/anna".into(), 1));
        assert_eq!(heard.lock().unwrap().iter().filter(|line| line.starts_with("carl")).count(), 1);

        works.store(true, Ordering::Relaxed);
        voices.take_place().unwrap();
        assert_eq!(say(&voices, "b-best/carl", "One.").0, "b-best/carl");

        let nobody = Voices::new(Vec::new(), Arc::new(English));
        assert!(nobody.say("", "Hi.", |_, _| true).is_err());
    }

    #[test]
    fn folders_that_cannot_be_used_are_left_out() {
        let folder = tempfile::tempdir().unwrap();
        let add = |name: &str, manifest: &str| {
            fs::create_dir(folder.path().join(name)).unwrap();
            fs::write(folder.path().join(name).join(MANIFEST), manifest).unwrap();
        };
        fs::create_dir(folder.path().join("unfinished")).unwrap();
        // Nothing but the list of voices.
        add("empty", r#"{"engine":"qwen","voices":[{"id":"carl","name":"Carl"}]}"#);
        add("unknown", r#"{"engine":"theremin","voices":[]}"#);
        add("simple", r#"{"engine":"phonon","voices":[{"id":"anna","name":"Anna"},{"id":"zoë","name":"Zoë"}]}"#);
        fs::write(folder.path().join("simple/config.json"), "{}").unwrap();

        let voices = Voices::open(folder.path(), Arc::new(English)).unwrap().list();
        assert_eq!(voices.iter().map(|voice| voice.id.as_str()).collect::<Vec<_>>(), ["simple/anna"]);
        assert!(Voices::open(&folder.path().join("nowhere"), Arc::new(English)).is_err());

        // Not the same as a folder without voices, and worth a warning.
        assert!(matches!(Kit::open(&folder.path().join("unfinished"), &English), Ok(None)));
        fs::create_dir(folder.path().join("unfinished").join(MANIFEST)).unwrap();
        assert!(Kit::open(&folder.path().join("unfinished"), &English).is_err());
    }

    #[test]
    fn a_voice_without_its_recording_is_left_out() {
        let folder = tempfile::tempdir().unwrap();
        for file in ["carl.rvq", "carl.spk", "carl.txt", "dora.rvq"] {
            fs::write(folder.path().join(file), "").unwrap();
        }
        let voices = r#"[{"id":"carl","name":"Carl"},{"id":"dora","name":"Dora"},{"id":"eve","name":"Eve"}]"#;
        let mut manifest: Manifest =
            serde_json::from_str(&format!(r#"{{"engine":"qwen","voices":{voices}}}"#)).unwrap();
        manifest.leave_out_mute_voices("best", folder.path());
        assert_eq!(manifest.voices.iter().map(|voice| voice.id.as_str()).collect::<Vec<_>>(), ["carl"]);
    }
}
