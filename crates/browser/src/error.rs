use std::borrow::Cow;

/// Why something could not be found or read. The words are for a language
/// model, often a small one, so they say in a sentence what to do next.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{words}")]
pub struct Failure {
    pub kind: Kind,
    words: Cow<'static, str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The request makes no sense, or leads to where nobody may be sent.
    Refused,
    NotFound,
    TooLarge,
    /// It is there, and it is not something to read.
    NotText,
    /// The site failed, or did not want to answer.
    Site,
    NoEngine,
    TooSlow,
}

impl Failure {
    pub fn new(kind: Kind, words: impl Into<Cow<'static, str>>) -> Self {
        Self { kind, words: words.into() }
    }

    pub fn refused(words: impl Into<Cow<'static, str>>) -> Self {
        Self::new(Kind::Refused, words)
    }

    pub fn site(words: impl Into<Cow<'static, str>>) -> Self {
        Self::new(Kind::Site, words)
    }

    pub fn too_large() -> Self {
        Self::new(Kind::TooLarge, "This page is too large to read. Try another result.")
    }
}
