//! The words that the rules about memory look for, in each language.

use std::ops::Range;

use regex::Regex;
use serde::Deserialize;

use super::MemoryKind;

/// The lists of a language: see `lexicon/en.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lexicon {
    pub(super) first_person: AnyOf,
    pub(super) opening: Opening,
    pub(super) remember: Requests,
    pub(super) forget: Requests,
    pub(super) hearsay: AnyOf,
    pub(super) given_text: AnyOf,
    pub(super) negation: AnyOf,
    pub(super) joins: AnyOf,
    pub(super) passing: AnyOf,
    pub(super) others: AnyOf,
    pub(super) secret: AnyOf,
    pub(super) document: AnyOf,
    pub(super) address: AnyOf,
    pub(super) money: AnyOf,
    pub(super) sensitive: AnyOf,
    pub(super) authority: AnyOf,
    /// Shown to the model, so that it sees what is wanted.
    examples: Vec<Example>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub said: String,
    pub facts: Vec<Fact>,
}

/// What a model points at.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
pub struct Fact {
    pub evidence: String,
    pub kind: Label,
}

words! {
    /// What a model may call a fact. The last three give it a place for what must
    /// not be kept.
    pub enum Label {
        Identity = "identity",
        Preference = "preference",
        Work = "work",
        Project = "project",
        Setup = "setup",
        Plan = "plan",
        Temporary = "temporary",
        OtherPerson = "other_person",
        Sensitive = "sensitive",
    }
}

impl Label {
    pub fn of_memory(self) -> Option<MemoryKind> {
        Some(match self {
            Self::Identity => MemoryKind::Identity,
            Self::Preference => MemoryKind::Preference,
            Self::Work => MemoryKind::Work,
            Self::Project => MemoryKind::Project,
            Self::Setup => MemoryKind::Setup,
            Self::Plan => MemoryKind::Plan,
            Self::Temporary | Self::OtherPerson | Self::Sensitive => return None,
        })
    }
}

/// Shows the line of the file with the mistake.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct LexiconError(#[from] toml::de::Error);

impl Lexicon {
    pub fn parse(text: &str) -> Result<Self, LexiconError> {
        Ok(toml::from_str(text)?)
    }

    pub fn english() -> Self {
        Self::parse(include_str!("../../../lexicon/en.toml")).expect("it is part of the program")
    }

    pub fn examples(&self) -> &[Example] {
        &self.examples
    }
}

/// A list with a mistake would catch nothing, or everything, and nobody would
/// notice.
#[derive(Debug, thiserror::Error)]
pub(super) enum Mistake {
    #[error("this list is empty")]
    NoEntries,
    #[error("{0:?} would match anything")]
    MatchesAnything(String),
    #[error("{0:?} has neither a `what` nor a `subject`")]
    AsksNothing(String),
    #[error(transparent)]
    Pattern(#[from] regex::Error),
}

fn check(entries: &[String]) -> Result<(), Mistake> {
    for entry in entries {
        if Regex::new(entry)?.is_match(" ") {
            return Err(Mistake::MatchesAnything(entry.clone()));
        }
    }
    if entries.is_empty() { Err(Mistake::NoEntries) } else { Ok(()) }
}

/// Whole words that can be anywhere in a text.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub(super) struct AnyOf(Regex);

impl TryFrom<Vec<String>> for AnyOf {
    type Error = Mistake;

    fn try_from(entries: Vec<String>) -> Result<Self, Mistake> {
        check(&entries)?;
        Ok(Self(Regex::new(&format!(r"(?i)\b{{start-half}}(?:{})\b{{end-half}}", entries.join("|")))?))
    }
}

impl AnyOf {
    pub fn is_in(&self, text: &str) -> bool {
        self.0.is_match(text)
    }

    /// Where each of them is.
    pub fn all(&self, text: &str) -> impl Iterator<Item = Range<usize>> {
        self.0.find_iter(text).map(|word| word.range())
    }
}

/// What people put before a request without changing what it asks.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub(super) struct Opening(Regex);

impl TryFrom<Vec<String>> for Opening {
    type Error = Mistake;

    fn try_from(entries: Vec<String>) -> Result<Self, Mistake> {
        check(&entries)?;
        Ok(Self(Regex::new(&format!("(?i)^(?:(?:{})[,:]? )+", entries.join("|")))?))
    }
}

impl Opening {
    /// Where what comes after them starts.
    pub fn end(&self, sentence: &str) -> usize {
        self.0.find(sentence).map_or(0, |opening| opening.end())
    }
}

/// Whole sentences that ask for something.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub(super) struct Requests(Vec<Regex>);

pub(super) struct Request {
    pub what: Range<usize>,
    /// Whether they say it all again, and not only what it is about.
    pub repeats: bool,
    pub names_memory: bool,
}

impl Request {
    /// After a comma, people talk about something else: "forget that I use Vim,
    /// I like Emacs now".
    pub fn first_clause(self, sentence: &str) -> Self {
        let Range { start, end } = self.what;
        let end = sentence[start..end].find([',', ';']).map_or(end, |comma| start + comma);
        Self { what: start..end, ..self }
    }
}

impl TryFrom<Vec<String>> for Requests {
    type Error = Mistake;

    fn try_from(entries: Vec<String>) -> Result<Self, Mistake> {
        check(&entries)?;
        let compile = |entry: String| {
            let pattern = Regex::new(&format!("(?i)^(?:{entry})$"))?;
            let asks = pattern.capture_names().flatten().any(|name| ["what", "subject"].contains(&name));
            if asks { Ok(pattern) } else { Err(Mistake::AsksNothing(entry)) }
        };
        entries.into_iter().map(compile).collect::<Result<_, _>>().map(Self)
    }
}

impl Requests {
    /// Each way to understand a sentence as one of them.
    pub fn read(&self, sentence: &str) -> impl Iterator<Item = Request> {
        self.0.iter().filter_map(|pattern| {
            let found = pattern.captures(sentence)?;
            let statement = found.name("what");
            Some(Request {
                what: statement.or(found.name("subject"))?.range(),
                repeats: statement.is_some(),
                names_memory: found.name("memory").is_some(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_with_a_mistake_is_refused_by_name() {
        let english = include_str!("../../../lexicon/en.toml");
        let with = |list: &str, entries: &str| {
            let start = english.find(&format!("\n{list} = [")).unwrap() + 1;
            let end = start + english[start..].find("]\n").unwrap() + 1;
            Lexicon::parse(&format!("{}{list} = {entries}{}", &english[..start], &english[end..]))
        };
        assert!(with("negation", "[\"not\"]").is_ok());
        for (list, entries) in [
            ("negation", "[]"),
            ("forget", "[]"),
            ("negation", "[\"not\", \"\"]"),
            ("negation", "[\"not\", \" \"]"),
            ("negation", "[\n    \"not\",\n    \"(?:never\",\n]"),
            ("negation", "[\"a)\", \"(b\"]"),
            ("opening", "[\"(?:please)?\"]"),
            ("remember", "[\"remember (?<whta>.+)\"]"),
        ] {
            let error = with(list, entries).unwrap_err().to_string();
            assert!(error.contains(&format!("{list} = [")), "{error}");
        }
    }

    #[test]
    fn whole_words_are_found_in_any_case_and_next_to_any_sign() {
        let any = AnyOf::try_from(vec!["Token".to_owned(), r"\$ ?[0-9]+".to_owned()]).unwrap();
        assert!(["my token", "Token: x", "for $ 50.", "$50"].iter().all(|text| any.is_in(text)));
        assert!(!["tokens", "a_token", "US$50", "$ and 50"].iter().any(|text| any.is_in(text)));
    }
}
