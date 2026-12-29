//! Speaks. Each folder in the voices folder has an engine and voices for it.

mod lifelike;
mod phonon;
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
use lifelike::{Lifelike, Make};
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

use crate::language::{Language, Languages};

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
    fn say(&self, line: &Line<'_>, play: &mut dyn FnMut(&[u8]) -> bool) -> anyhow::Result<()>;

    /// Gives the memory back, if nobody has used it for this long.
    fn rest(&self, idle: Duration);

    /// Whether it takes any of it now.
    fn is_loaded(&self) -> bool;
}

/// Something to say, already written the way it is said.
#[derive(Clone, Copy)]
pub struct Line<'a> {
    pub voice: &'a str,
    pub text: &'a str,
    /// The name of the language, in English.
    pub language: &'a str,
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
    /// The language and the country, as in "en-GB". Without it, the voice speaks
    /// the main language of the service.
    #[serde(default)]
    pub locale: String,
}

/// A voice that can be chosen.
#[derive(Debug, PartialEq, Serialize)]
pub struct Choice {
    #[serde(flatten)]
    pub voice: Voice,
    pub engine: Kind,
    /// Whether it breathes and has moods, at the price of a graphics card.
    pub lifelike: bool,
}

/// Who is speaking.
#[derive(Clone, Debug, PartialEq)]
pub struct Speaker {
    pub voice: String,
    /// The two letters of the language.
    pub language: &'static str,
}

#[derive(Debug, Deserialize)]
pub struct Manifest {
    engine: Kind,
    voices: Vec<Voice>,
    /// For each language, the words that this engine gets wrong in it, and how to
    /// write them so that it does not.
    #[serde(default)]
    respell: BTreeMap<String, BTreeMap<String, String>>,
}

/// From the best to the simplest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    OmniVoice,
    Qwen,
    Phonon,
}

impl Kind {
    /// The program behind it, if it is a lifelike one.
    fn make(self) -> Option<&'static Make> {
        match self {
            Self::OmniVoice => Some(&lifelike::OMNIVOICE),
            Self::Qwen => Some(&lifelike::QWEN),
            Self::Phonon => None,
        }
    }
}

struct Kit {
    name: String,
    manifest: Manifest,
    engine: Box<dyn Engine>,
    /// By language.
    respelling: HashMap<&'static str, Respelling>,
    /// When it could not speak, which is likely to happen again for a while: the
    /// graphics card is taken, for instance.
    failed: Mutex<Option<Instant>>,
}

pub struct Voices {
    kits: Vec<Kit>,
    languages: Languages,
}

#[cfg(test)]
impl Voices {
    /// A single voice, "test/voice", of this engine.
    pub fn stub(engine: impl Engine + 'static) -> Self {
        let voice = Voice { id: "voice".into(), name: String::new(), about: String::new(), locale: String::new() };
        let manifest = Manifest { engine: Kind::Phonon, voices: vec![voice], respell: BTreeMap::new() };
        let languages = Languages::new(vec![Arc::new(crate::language::English)]);
        Self::new(vec![Kit::new("test".into(), manifest, Box::new(engine), &languages).unwrap()], languages)
    }
}

impl Voices {
    /// Finds the engines that can work here, without loading any of them.
    pub fn open(folder: &Path, languages: Languages) -> anyhow::Result<Self> {
        let mut kits = Vec::new();
        for entry in fs::read_dir(folder).with_context(|| format!("cannot open {}", folder.display()))? {
            let path = entry?.path();
            match Kit::open(&path, &languages) {
                Ok(kit) => kits.extend(kit),
                Err(reason) => tracing::warn!("leaving out the voices in {}: {reason:#}", path.display()),
            }
        }
        Ok(Self::new(kits, languages))
    }

    fn new(mut kits: Vec<Kit>, languages: Languages) -> Self {
        kits.sort_by(|a, b| (a.manifest.engine, &a.name).cmp(&(b.manifest.engine, &b.name)));
        Self { kits, languages }
    }

    pub fn list(&self) -> Vec<Choice> {
        let main = self.languages.main().code();
        let choice = |kit: &Kit, voice: &Voice| Choice {
            voice: Voice {
                id: kit.full_id(voice),
                locale: if voice.locale.is_empty() { main.to_owned() } else { voice.locale.clone() },
                ..voice.clone()
            },
            engine: kit.manifest.engine,
            lifelike: kit.is_lifelike(),
        };
        self.every().map(|(kit, voice)| choice(kit, voice)).collect()
    }

    fn every(&self) -> impl Iterator<Item = (&Kit, &Voice)> + Clone {
        self.kits.iter().flat_map(|kit| kit.manifest.voices.iter().map(move |voice| (kit, voice)))
    }

    /// The language of the country that a voice is from.
    fn native(&self, voice: &Voice) -> &Arc<dyn Language> {
        self.languages.spoken_in(&voice.locale).unwrap_or_else(|| self.languages.main())
    }

    /// Who could say something in this language, from the best choice to the
    /// worst, with one voice of each engine: any voice is better than silence.
    fn choices(&self, asked: &[String], language: &dyn Language) -> Vec<(&Kit, &Voice)> {
        let asked = asked.iter().filter_map(|id| self.every().find(|(kit, voice)| kit.full_id(voice) == *id));
        let native = |(_, voice): &(&Kit, &Voice)| self.native(voice).code() == language.code();
        // Lifelike voices can speak any language, with the accent of their own.
        let able = |(kit, _): &(&Kit, &Voice)| kit.is_lifelike();
        let ranked = (asked.clone().filter(native)).chain(self.every().filter(native)).chain(asked.filter(able));
        let mut choices: Vec<(&Kit, &Voice)> = Vec::new();
        for (kit, voice) in ranked.chain(self.every()) {
            if !choices.iter().any(|(known, _)| known.name == kit.name) {
                choices.push((kit, voice));
            }
        }
        choices
    }

    /// Hands over the sound as it is made, with who is speaking. A sentence that
    /// could be in more than one language is in the one of what came `before` it.
    pub fn say(
        &self,
        asked: &[String],
        text: &str,
        before: &str,
        mut play: impl FnMut(&Speaker, &[u8]) -> bool,
    ) -> anyhow::Result<()> {
        let language = self.languages.of(text, before);
        if !language.spoken(text).contains(char::is_alphanumeric) {
            return Ok(());
        }
        let mut choices = self.choices(asked, &**language);
        choices.sort_by_key(|(kit, _)| kit.is_unwell());
        let mut failure = anyhow::anyhow!("there are no voices");
        for (kit, voice) in choices {
            let language = if kit.is_lifelike() { language } else { self.native(voice) };
            let who = Speaker { voice: kit.full_id(voice), language: language.code() };
            let mut started = false;
            let said = self.speak(kit, voice, &**language, text, &mut |piece| {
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
            tracing::warn!("{} cannot speak: {error:#}", who.voice);
            failure = error;
        }
        Err(failure)
    }

    fn speak(
        &self,
        kit: &Kit,
        voice: &Voice,
        language: &dyn Language,
        text: &str,
        play: &mut dyn FnMut(&[u8]) -> bool,
    ) -> anyhow::Result<()> {
        if kit.is_lifelike() {
            // The graphics card has room for one of them.
            for other in self.kits.iter().filter(|other| other.is_lifelike() && other.name != kit.name) {
                other.engine.rest(Duration::ZERO);
            }
        }
        let mut text = language.spoken(text);
        if let Some(respelling) = kit.respelling.get(language.code()) {
            text = respelling.apply(&text);
        }
        kit.engine.say(&Line { voice: &voice.id, text: &text, language: language.name() }, play)
    }

    /// The first time a voice speaks takes longer: better before it is needed.
    pub fn warm_up(&self, asked: &[String]) -> anyhow::Result<()> {
        self.say(asked, self.languages.main().greeting(), "", |_, _| false)
    }

    /// Gets lifelike voices their place on the graphics card, before a model
    /// takes all of it.
    pub fn take_place(&self, asked: &[String]) -> anyhow::Result<()> {
        let language = &**self.languages.main();
        let choices = self.choices(asked, language);
        let Some((kit, voice)) = choices.into_iter().find(|(kit, _)| kit.is_lifelike()) else { return Ok(()) };
        let said = self.speak(kit, voice, language, language.greeting(), &mut |_| false);
        kit.set_unwell(said.is_err());
        said
    }

    pub fn rest(&self, idle: Duration) {
        for kit in &self.kits {
            kit.engine.rest(idle);
        }
    }

    /// Whether one of them has a place on the graphics card.
    pub fn are_on_the_card(&self) -> bool {
        self.kits.iter().any(|kit| kit.is_lifelike() && kit.engine.is_loaded())
    }
}

impl Kit {
    /// What is in this folder, if it is one with voices.
    fn open(folder: &Path, languages: &Languages) -> anyhow::Result<Option<Self>> {
        let file = match fs::read(folder.join(MANIFEST)) {
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(None),
            file => file.context(MANIFEST)?,
        };
        let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut manifest: Manifest = serde_json::from_slice(&file)?;
        let engine = engine(folder, &manifest, languages)?;
        manifest.leave_out_mute_voices(&name, folder);
        Self::new(name, manifest, engine, languages).map(Some)
    }

    fn new(name: String, manifest: Manifest, engine: Box<dyn Engine>, languages: &Languages) -> anyhow::Result<Self> {
        let mut respelling = HashMap::new();
        for (code, words) in &manifest.respell {
            let language = languages.spoken_in(code).with_context(|| format!("nothing here speaks {code:?}"))?;
            respelling.insert(language.code(), Respelling::new(words, &**language)?);
        }
        Ok(Self { name, manifest, engine, respelling, failed: Mutex::new(None) })
    }

    fn full_id(&self, voice: &Voice) -> String {
        format!("{}/{}", self.name, voice.id)
    }

    fn is_lifelike(&self) -> bool {
        self.manifest.engine.make().is_some()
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
            } else if engine.make().is_some_and(|make| !make.is_whole(folder, &voice.id)) {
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

fn engine(folder: &Path, manifest: &Manifest, languages: &Languages) -> anyhow::Result<Box<dyn Engine>> {
    if let Some(make) = manifest.engine.make() {
        return Ok(Box::new(Lifelike::new(make, folder)?));
    }
    let native = manifest.voices.iter().find_map(|voice| languages.spoken_in(&voice.locale));
    Ok(Box::new(phonon::Phonon::new(folder, &**native.unwrap_or_else(|| languages.main()))?))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::language::English;

    fn english() -> Languages {
        Languages::new(vec![Arc::new(English)])
    }

    /// Says the words back, as if they were sound.
    struct Echo {
        works: Arc<AtomicBool>,
        heard: Arc<Mutex<Vec<String>>>,
    }

    impl Engine for Echo {
        fn say(&self, line: &Line<'_>, play: &mut dyn FnMut(&[u8]) -> bool) -> anyhow::Result<()> {
            let Line { voice, text, .. } = line;
            self.heard.lock().unwrap().push(format!("{voice}: {text}"));
            anyhow::ensure!(self.works.load(Ordering::Relaxed), "no room on the card");
            text.split(' ').all(|word| play(word.as_bytes()));
            anyhow::ensure!(!text.ends_with("and"), "it died");
            anyhow::ensure!(!text.contains("xyz"), ThisText("it makes no sense".into()));
            Ok(())
        }

        fn rest(&self, _: Duration) {
            self.heard.lock().unwrap().push("rests".into());
        }

        fn is_loaded(&self) -> bool {
            false
        }
    }

    fn voices(best_works: &Arc<AtomicBool>) -> (Voices, Arc<Mutex<Vec<String>>>) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let kit = |name: &str, manifest: &str, works: &Arc<AtomicBool>| {
            let engine = Box::new(Echo { works: works.clone(), heard: heard.clone() });
            Kit::new(name.into(), serde_json::from_str(manifest).unwrap(), engine, &english()).unwrap()
        };
        let simple = r##"{"engine":"phonon","voices":[{"id":"anna","name":"Anna"},{"id":"ben","name":"Ben","about":"Low"}],
            "respell":{"en":{"Nginx":"engine x","SQL":"sequel","S":"ess","main":"mane","#":"hash"}}}"##;
        let best = r#"{"engine":"qwen","voices":[{"id":"carl","name":"Carl"}]}"#;
        let kits = vec![kit("a-simple", simple, &Arc::new(true.into())), kit("b-best", best, best_works)];
        (Voices::new(kits, english()), heard)
    }

    fn say(voices: &Voices, id: &str, text: &str) -> (String, usize) {
        let (mut who, mut pieces) = (String::new(), 0);
        voices
            .say(&[id.to_owned()], text, "", |speaker, _| {
                (who, pieces) = (speaker.voice.clone(), pieces + 1);
                true
            })
            .unwrap();
        (who, pieces)
    }

    #[test]
    fn the_best_engine_comes_first() {
        let (voices, _) = voices(&Arc::new(true.into()));
        let ids: Vec<_> = voices.list().into_iter().map(|choice| (choice.voice.id, choice.lifelike)).collect();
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
            voices.say(&[], text, "", |_, _| panic!("there is nothing to hear in {text}")).unwrap();
        }
        assert_eq!(*heard.lock().unwrap(), [""; 0]);
    }

    #[test]
    fn a_voice_that_breaks_a_sentence_is_not_given_the_next_one() {
        let (voices, _) = voices(&Arc::new(true.into()));
        let mut heard = 0;
        let said = voices.say(&["b-best/carl".into()], "One, two and", "", |_, _| {
            heard += 1;
            true
        });
        assert_eq!((said.is_err(), heard), (true, 3), "nobody starts it again from the beginning");
        assert_eq!(say(&voices, "b-best/carl", "One.").0, "a-simple/anna");
    }

    #[test]
    fn a_text_that_cannot_be_said_does_not_change_the_voice_of_the_next_one() {
        let (voices, _) = voices(&Arc::new(true.into()));
        assert!(voices.say(&["b-best/carl".into()], "xyz", "", |_, _| true).is_err());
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
        voices.take_place(&[]).unwrap();
        assert_eq!(say(&voices, "b-best/carl", "One.").0, "b-best/carl");

        let nobody = Voices::new(Vec::new(), english());
        assert!(nobody.say(&[], "Hi.", "", |_, _| true).is_err());
    }

    /// Enough of another language to tell it from English.
    struct Portuguese;

    impl Language for Portuguese {
        fn code(&self) -> &'static str {
            "pt"
        }
        fn name(&self) -> &'static str {
            "portuguese"
        }
        fn spoken(&self, text: &str) -> String {
            text.replace('2', "dois")
        }
        fn links(&self) -> &'static [&'static str] {
            &[]
        }
        fn greeting(&self) -> &'static str {
            "Oi."
        }
        fn words(&self) -> &'static [&'static str] {
            &["os", "e"]
        }
    }

    #[test]
    fn each_language_has_its_own_voice() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let languages = Languages::new(vec![Arc::new(Portuguese), Arc::new(English)]);
        let kit = |name: &str, manifest: &str| {
            let engine = Box::new(Echo { works: Arc::new(true.into()), heard: heard.clone() });
            Kit::new(name.into(), serde_json::from_str(manifest).unwrap(), engine, &languages).unwrap()
        };
        let kits = vec![
            kit(
                "omni",
                r#"{"engine":"omnivoice","voices":[{"id":"lia","name":"Lia","locale":"pt-BR"},
                {"id":"max","name":"Max","locale":"en-US"},{"id":"amy","name":"Amy","locale":"en-GB"}]}"#,
            ),
            kit("qwen", r#"{"engine":"qwen","voices":[{"id":"leo","name":"Leo","locale":"pt-BR"}]}"#),
            kit("light", r#"{"engine":"phonon","voices":[{"id":"zeca","name":"Zeca"}]}"#),
        ];
        let voices = Voices::new(kits, languages);
        let locales: Vec<_> = voices.list().into_iter().map(|choice| choice.voice.locale).collect();
        assert_eq!(locales, ["pt-BR", "en-US", "en-GB", "pt-BR", "pt"]);

        let check = |asked: &[&str], text: &str, before: &str, expected: (&str, &str)| {
            let asked: Vec<String> = asked.iter().map(ToString::to_string).collect();
            let mut who = None;
            voices.say(&asked, text, before, |speaker, _| who.replace(speaker.clone()).is_none()).unwrap();
            let who = who.unwrap();
            assert_eq!((who.voice.as_str(), who.language), expected, "{asked:?} {text}");
        };
        check(&[], "Os 2 testes.", "", ("omni/lia", "pt"));
        check(&[], "The 2 tests.", "", ("omni/max", "en"));
        check(&["qwen/leo", "omni/amy"], "Os 2 testes.", "", ("qwen/leo", "pt"));
        check(&["qwen/leo", "omni/amy"], "The 2 tests.", "", ("omni/amy", "en"));
        check(&["qwen/leo", "omni/amy"], "Docker.", "The tests. Docker.", ("omni/amy", "en"));
        // A light voice only knows the language it was made for.
        check(&["light/zeca"], "Os 2 testes.", "", ("light/zeca", "pt"));
        check(&["light/zeca"], "The 2 tests.", "", ("omni/max", "en"));

        // Both lifelike engines would not fit in the graphics card.
        heard.lock().unwrap().clear();
        check(&["qwen/leo"], "Os 2 testes.", "", ("qwen/leo", "pt"));
        assert_eq!(*heard.lock().unwrap(), ["rests", "leo: Os dois testes."]);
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

        let voices = Voices::open(folder.path(), english()).unwrap().list();
        assert_eq!(voices.iter().map(|choice| choice.voice.id.as_str()).collect::<Vec<_>>(), ["simple/anna"]);
        assert!(Voices::open(&folder.path().join("nowhere"), english()).is_err());

        // Not the same as a folder without voices, and worth a warning.
        assert!(matches!(Kit::open(&folder.path().join("unfinished"), &english()), Ok(None)));
        fs::create_dir(folder.path().join("unfinished").join(MANIFEST)).unwrap();
        assert!(Kit::open(&folder.path().join("unfinished"), &english()).is_err());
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
