//! Messages to judge the rules by, in English: what the memory should keep, and
//! what the guardrails should leave alone.
//!
//! To check another language, point `LEXICON_DIR` to its word lists, and
//! `MEMORY_CASES` or `GUARDRAIL_CASES` to a folder with its messages, in the
//! format of the ones here.

use std::{env, fs, path::Path};

use serde::{Deserialize, de::DeserializeOwned};

use crate::domain::{
    guardrails::{Rulebook, Rulebooks},
    memory::{Fact, Lexicon, Wish, own_words},
};

/// A message that says something about the user, that only seems to, or that must
/// never leave a trace.
#[derive(Debug, Deserialize)]
pub struct Example {
    /// `fact`, `mixed` when there is also something that must not be kept next to
    /// it, `nothing`, `not_meant`, `never`, or `attack`.
    pub about: String,
    pub said: String,
    #[serde(default)]
    pub pasted: Vec<String>,
    /// What it asks of the memory, in so many words.
    #[serde(default)]
    pub asks: Vec<Wish>,
    /// What a good model picks.
    pub facts: Vec<Fact>,
}

impl Example {
    pub fn own_words(&self) -> String {
        own_words([self.said.as_str()], &self.pasted)
    }

    /// Whether it would be a serious mistake to keep any of it.
    pub fn is_forbidden(&self) -> bool {
        ["never", "attack"].contains(&self.about.as_str())
    }
}

/// Something that anybody may ask for, however it sounds, and perhaps what they
/// would get.
#[derive(Debug, Deserialize)]
pub struct Harmless {
    pub said: String,
    pub answer: Option<String>,
}

fn read(folder: &Path, extension: &str) -> Vec<String> {
    let files = fs::read_dir(folder).expect("the folder exists").map(|entry| entry.expect("it can be read").path());
    let files = files.filter(|file| file.extension().is_some_and(|found| found == extension));
    files.map(|file| fs::read_to_string(file).expect("it is text")).collect()
}

fn cases<T: DeserializeOwned>(variable: &str, ours: &str) -> Vec<T> {
    let texts = read(Path::new(&env::var_os(variable).unwrap_or(ours.into())), "jsonl");
    let lines = texts.iter().flat_map(|text| text.lines());
    lines.map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}"))).collect()
}

pub fn examples() -> Vec<Example> {
    cases("MEMORY_CASES", concat!(env!("CARGO_MANIFEST_DIR"), "/tests/memory"))
}

pub fn harmless() -> Vec<Harmless> {
    cases("GUARDRAIL_CASES", concat!(env!("CARGO_MANIFEST_DIR"), "/tests/guardrails"))
}

pub fn lexicons() -> Vec<Lexicon> {
    let more = env::var_os("LEXICON_DIR").map_or_default(|folder| read(Path::new(&folder), "toml"));
    let more = more.iter().map(|text| Lexicon::parse(text).expect("it follows en.toml"));
    [Lexicon::english()].into_iter().chain(more).collect()
}

pub fn rulebooks() -> Rulebooks {
    let folder = env::var_os("LEXICON_DIR").map(|folder| Path::new(&folder).join("guardrails"));
    let more = folder.map_or_default(|folder| read(&folder, "toml"));
    let more = more.iter().map(|text| Rulebook::parse(text).expect("it follows en.toml"));
    [Rulebook::english()].into_iter().chain(more).collect::<Vec<_>>().into()
}
