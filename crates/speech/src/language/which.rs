//! Which language a sentence is in, among the few that this service speaks.

use std::{
    cmp::Ordering,
    sync::{Arc, LazyLock},
};

use regex::Regex;

use super::Language;

/// The languages of the service. The first is the main one: it listens in that
/// one unless it is asked for another, and falls back to it.
#[derive(Clone)]
pub struct Languages(Vec<Arc<dyn Language>>);

impl Languages {
    /// # Panics
    ///
    /// Without any language, there is nothing this service could do.
    pub fn new(languages: Vec<Arc<dyn Language>>) -> Self {
        assert!(!languages.is_empty(), "no languages");
        Self(languages)
    }

    pub fn main(&self) -> &Arc<dyn Language> {
        &self.0[0]
    }

    /// The one that a voice speaks, from its locale: "pt" for "pt-BR".
    pub fn spoken_in(&self, locale: &str) -> Option<&Arc<dyn Language>> {
        let code = locale.split('-').next()?;
        self.0.iter().find(|language| language.code().eq_ignore_ascii_case(code))
    }

    /// The code of the language to listen in, from a tag: "pt" for "pt-BR". It may
    /// be none of these, because the ears know many more.
    pub fn heard_in(&self, tag: Option<&str>) -> String {
        static TAG: LazyLock<Regex> =
            LazyLock::new(|| Regex::new("^([A-Za-z]{2,8})(?:-[A-Za-z0-9]{1,8}){0,5}$").expect("valid pattern"));
        // What does not look like a tag says nothing about the language.
        let code = tag.and_then(|tag| TAG.captures(tag)).map(|found| found[1].to_lowercase());
        code.unwrap_or_else(|| self.main().code().to_owned())
    }

    /// The words that announce another one in this language, if it is one of these.
    pub fn links(&self, code: &str) -> &'static [&'static str] {
        self.spoken_in(code).map_or(&[], |language| language.links())
    }

    /// The language of a text. Many short sentences could be in any, as "OK." is,
    /// so then it is the language of whatever came before them.
    pub fn of(&self, text: &str, before: &str) -> &Arc<dyn Language> {
        let latest_first = before.rsplit(['.', '!', '?', '\n']);
        std::iter::once(text).chain(latest_first).find_map(|text| self.clearly(text)).unwrap_or_else(|| self.main())
    }

    /// The language with the most words of its own in the text, unless there is a tie.
    fn clearly(&self, text: &str) -> Option<&Arc<dyn Language>> {
        let words: Vec<String> = text.split_whitespace().filter_map(word).collect();
        let score = |language: &dyn Language| {
            let marked = |word: &&String| {
                language.words().contains(&word.as_str()) || word.contains(|c| language.letters().contains(c))
            };
            words.iter().filter(marked).count()
        };
        let mut best = (0, None);
        for language in &self.0 {
            let points = score(&**language);
            match points.cmp(&best.0) {
                Ordering::Greater => best = (points, Some(language)),
                Ordering::Equal => best.1 = None,
                Ordering::Less => {}
            }
        }
        best.1
    }
}

/// A word without the punctuation around it. Names of files and commands are not
/// in any language, however much their parts look like it.
fn word(token: &str) -> Option<String> {
    let word = token.trim_matches(|c: char| !c.is_alphanumeric());
    let plain = !word.is_empty() && word.chars().all(|c| c.is_alphabetic() || matches!(c, '\'' | '’'));
    plain.then(|| word.to_lowercase().replace('’', "'"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::English;

    /// A few words are enough to tell them apart.
    struct Spanish;

    impl Language for Spanish {
        fn code(&self) -> &'static str {
            "es"
        }
        fn name(&self) -> &'static str {
            "spanish"
        }
        fn spoken(&self, text: &str) -> String {
            text.to_owned()
        }
        fn links(&self) -> &'static [&'static str] {
            &[]
        }
        fn greeting(&self) -> &'static str {
            "Hola."
        }
        fn words(&self) -> &'static [&'static str] {
            &["el", "la", "los", "que", "es", "en", "un", "una", "hola", "claro"]
        }
        fn letters(&self) -> &'static str {
            "ñ¿áéíóú"
        }
    }

    #[test]
    fn a_sentence_is_read_in_its_own_language() {
        let languages = Languages::new(vec![Arc::new(Spanish), Arc::new(English)]);
        let check = |text: &str, before: &str, code: &str| {
            assert_eq!(languages.of(text, before).code(), code, "{text} after {before:?}");
        };
        check("El archivo está listo.", "", "es");
        check("Of course! I'm ready to help.", "", "en");
        check("Sure!", "", "en");
        check("Hola, abre el pull request.", "Can you help me?", "es");
        // Nothing in it tells, so it goes on as before.
        check("OK.", "", "es");
        check("OK.", "The tests passed. Docker 2.0", "en");
        check("Docker Compose.", "The tests passed. El servidor cayó.", "es");
        // Files and commands have no language.
        check("Archivo: is_the_file.py", "", "es");
        check("`run/the/tests.sh --with-all`", "", "es");
        check("", "", "es");
    }

    #[test]
    fn voices_say_where_they_are_from() {
        let languages = Languages::new(vec![Arc::new(Spanish), Arc::new(English)]);
        let code = |locale| languages.spoken_in(locale).map(|language| language.code());
        assert_eq!((code("en-GB"), code("ES"), code("pt-BR"), code("")), (Some("en"), Some("es"), None, None));
    }

    #[test]
    fn it_listens_in_the_language_asked_for_and_otherwise_in_the_main_one() {
        let languages = Languages::new(vec![Arc::new(Spanish), Arc::new(English)]);
        let check = |tag: Option<&str>, code: &str| assert_eq!(languages.heard_in(tag), code, "{tag:?}");
        check(None, "es");
        check(Some("en"), "en");
        check(Some("PT-br"), "pt");
        check(Some("zh-Hant-TW"), "zh");
        let long = format!("en{}", "-US".repeat(1000));
        for odd in ["", " ", "-", "e", "en-", "-US", "en_US", "en US", "en\n", "42", "e\u{301}n", "ñu", "../en", &long]
        {
            check(Some(odd), "es");
        }
    }

    #[test]
    fn a_sentence_is_left_hanging_by_the_words_of_its_own_language() {
        let languages = Languages::new(vec![Arc::new(Spanish), Arc::new(English)]);
        assert_eq!(languages.links("en"), English.links());
        assert_eq!(languages.links("ja"), [""; 0]);
    }
}
