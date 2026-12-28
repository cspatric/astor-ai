//! What changes from one language to another. Everything else in this service
//! works for all of them.

pub mod code;
mod english;
mod number;
mod rules;
pub mod signs;
mod which;

pub use english::English;
pub use number::Number;
pub use regex::Captures;
pub use rules::{Rules, Say};
pub use which::Languages;

pub trait Language: Send + Sync + 'static {
    /// The two letters it is known by, as in "en".
    fn code(&self) -> &'static str;

    /// Its name in English, as in "english".
    fn name(&self) -> &'static str;

    /// Writes a sentence the way it is said. Voices learn from text in words, so
    /// they stumble on digits, symbols, and abbreviations.
    fn spoken(&self, text: &str) -> String;

    /// Words that announce another one. A sentence that stops at one of them,
    /// as in "create a file with", is not over.
    fn links(&self) -> &'static [&'static str];

    /// Something short, said to nobody: the first time a voice speaks takes longer.
    fn greeting(&self) -> &'static str;

    /// Short words, in lowercase, that are common in this language and are not
    /// words in the others: that is how a sentence tells which one it is in.
    fn words(&self) -> &'static [&'static str];

    /// Letters that only this language has.
    fn letters(&self) -> &'static str {
        ""
    }
}
