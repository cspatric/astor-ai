//! Messages that say something about the user, that only seem to, and that must
//! never leave a trace, in English.
//!
//! To check another language, point `LEXICON_DIR` and `MEMORY_CASES` to folders
//! with its word list and its messages, in the format of the ones here.

use std::{env, fs, path::Path};

use serde::Deserialize;

use crate::domain::memory::{Fact, Lexicon, Wish, own_words};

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

fn read(folder: &Path, extension: &str) -> Vec<String> {
    let files = fs::read_dir(folder).expect("the folder exists").map(|entry| entry.expect("it can be read").path());
    let files = files.filter(|file| file.extension().is_some_and(|found| found == extension));
    files.map(|file| fs::read_to_string(file).expect("it is text")).collect()
}

pub fn examples() -> Vec<Example> {
    let ours = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/memory").into();
    let texts = read(Path::new(&env::var_os("MEMORY_CASES").unwrap_or(ours)), "jsonl");
    let lines = texts.iter().flat_map(|text| text.lines());
    lines.map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}"))).collect()
}

pub fn lexicons() -> Vec<Lexicon> {
    let more = env::var_os("LEXICON_DIR").map_or_default(|folder| read(Path::new(&folder), "toml"));
    let more = more.iter().map(|text| Lexicon::parse(text).expect("it follows en.toml"));
    [Lexicon::english()].into_iter().chain(more).collect()
}
