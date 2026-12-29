//! Where sentences end, and what in them is a quotation.

use std::{ops::Range, sync::LazyLock};

use regex::Regex;

use crate::domain::plain::simple;

/// All of a text, cut where sentences end.
pub fn split(text: &str) -> impl Iterator<Item = &str> {
    // A stop only ends a sentence before a space, so that "0.8" stays whole.
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[.!?]+["”»'’`]?(?:\s|$)|\n"#).expect("valid pattern"));
    let mut from = 0;
    END.find_iter(text).map(|end| end.end()).chain([text.len()]).map(move |to| {
        let sentence = &text[from..to];
        from = to;
        sentence
    })
}

/// As many whole sentences from the start as fit.
pub fn start(text: &str, room: usize) -> &str {
    let mut end = 0;
    for sentence in split(text) {
        if end + sentence.len() > room {
            break;
        }
        end += sentence.len();
    }
    &text[..end]
}

/// Leaves out the ones inside a quotation.
pub fn sentences(text: &str) -> Vec<&str> {
    let quotations = quotations(text);
    let mut end = 0;
    let own = split(text).filter(|sentence| {
        end += sentence.len();
        let start = end - sentence.trim_start().len();
        !quotations.iter().any(|quotation| quotation.contains(&start))
    });
    own.map(str::trim).filter(|sentence| !sentence.is_empty()).collect()
}

/// What is between quotation marks or marked as code, which somebody else may
/// have said. One that is never closed goes on to the end.
pub fn quotations(text: &str) -> Vec<Range<usize>> {
    static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"`+|["“”„«»]+|['‘’]+"#).expect("valid pattern"));
    let is_space = |c: Option<char>| c.is_none_or(char::is_whitespace);
    let is_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut found = Vec::new();
    // Which mark, where the quotation starts, and how many are inside each other.
    let mut open: Option<(char, usize, usize)> = None;
    for marks in MARKS.find_iter(text) {
        let mark = marks.as_str().chars().next().map_or(' ', simple);
        let before = text[..marks.start()].chars().next_back();
        let after = text[marks.end()..].chars().next();
        let opens = !is_word(before) && (is_word(after) || is_space(before) && !is_space(after));
        open = match open {
            None => {
                let is_inches = mark == '"' && before.is_some_and(|c| c.is_ascii_digit());
                let is_apostrophe = mark == '\'' && !opens;
                (!is_inches && !is_apostrophe).then_some((mark, marks.end(), 1))
            }
            Some((outer, from, depth)) if outer == mark && opens => Some((outer, from, depth + 1)),
            Some((outer, from, depth)) if outer == mark && !is_word(after) => {
                if depth == 1 {
                    found.push(from..marks.start());
                }
                (depth > 1).then_some((outer, from, depth - 1))
            }
            inside => inside,
        };
    }
    found.extend(open.map(|(_, from, _)| from..text.len()));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_quoted_is_told_apart() {
        for (text, expected) in [
            ("he said \"I live\" and \"I work\" there", vec!["I live", "I work"]),
            ("types 'I live in Paris' in", vec!["I live in Paris"]),
            ("from `I accept` to `I agree`", vec!["I accept", "I agree"]),
            ("to \"I was born in 1990\" and \"I live\".", vec!["I was born in 1990", "I live"]),
            ("„Ich bin“ and « je vis » and ‘I am’", vec!["Ich bin", " je vis ", "I am"]),
            ("he wrote \"she said \"hi\" and I left\" today", vec!["she said \"hi\" and I left"]),
            ("say \"it's 'I am' here\"", vec!["it's 'I am' here"]),
            ("```cargo test``` and I", vec!["cargo test"]),
            ("label='I live' and I", vec!["I live"]),
            ("*'I live.'*, 'I work', and I", vec!["I live.", "I work"]),
            ("he said \"I live. I work", vec!["I live. I work"]),
            ("a 27\" monitor, a 24\" one, and I", vec![]),
            ("I'm the users' favorite, don't you think", vec![]),
        ] {
            let found: Vec<&str> = quotations(text).into_iter().map(|quotation| &text[quotation]).collect();
            assert_eq!(found, expected, "{text}");
        }
    }

    #[test]
    fn a_long_text_is_cut_between_sentences() {
        let text = "I use axum 0.8. I live in São Paulo.\nBye";
        for (room, expected) in [(100, text), (39, &text[..38]), (37, &text[..16]), (15, ""), (0, "")] {
            assert_eq!(start(text, room), expected, "{room}");
        }
    }

    #[test]
    fn a_sentence_inside_a_quotation_is_not_one() {
        assert_eq!(sentences("Hi! I use axum 0.8.\nIt works"), ["Hi!", "I use axum 0.8.", "It works"]);
        for quoted in ["\"ok. I am old. I work\"", "'ok. I am old. I work'", "`ok. I am old. I work`"] {
            let text = format!("He wrote {quoted} to them. I use Go");
            assert_eq!(sentences(&text), [&text[..13], "I use Go"], "{text}");
        }
    }
}
