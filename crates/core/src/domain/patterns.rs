//! Lists of words to look for in what people write. They come from files that
//! anybody can translate, so every mistake in one has to be found when it opens.

use std::ops::Range;

use regex::Regex;
use serde::Deserialize;

/// A list with a mistake would catch nothing, or everything, and nobody would
/// notice.
#[derive(Debug, thiserror::Error)]
pub enum Mistake {
    #[error("this list is empty")]
    NoEntries,
    #[error("{0:?} would match anything")]
    MatchesAnything(String),
    #[error("{0:?} has neither a `what` nor a `subject`")]
    AsksNothing(String),
    #[error(transparent)]
    Pattern(#[from] regex::Error),
}

pub fn check(entries: &[String]) -> Result<(), Mistake> {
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
pub struct AnyOf(Regex);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_are_found_in_any_case_and_next_to_any_sign() {
        let any = AnyOf::try_from(vec!["Token".to_owned(), r"\$ ?[0-9]+".to_owned()]).unwrap();
        assert!(["my token", "Token: x", "for $ 50.", "$50"].iter().all(|text| any.is_in(text)));
        assert!(!["tokens", "a_token", "US$50", "$ and 50"].iter().any(|text| any.is_in(text)));
    }
}
