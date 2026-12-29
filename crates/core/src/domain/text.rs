//! Small operations on text that many rules share.

use unicode_normalization::{UnicodeNormalization as _, char::is_combining_mark};

/// Lowercase without accents, so that "facade" finds "Façade".
pub fn fold(text: &str) -> String {
    text.nfd().filter(|c| !is_combining_mark(*c) && *c != '\0').flat_map(char::to_lowercase).collect()
}

/// Keeps the start and, mostly, the end, where errors and totals are.
pub fn shorten(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let boundary = |mut at: usize| {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let head = boundary(max / 3);
    let tail = boundary(text.len() - max / 3 * 2);
    let omitted = text[head..tail].chars().count();
    format!("{}\n[... {omitted} characters omitted ...]\n{}", &text[..head], &text[tail..])
}

/// What somebody said, for a model that is asked about it.
pub fn quote(who: &str, text: &str, max: usize) -> String {
    format!("{who}:\n\"\"\"\n{}\n\"\"\"", shorten(text.trim(), max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_accents_and_case() {
        assert_eq!(fold("Façade À LA CRÈME"), "facade a la creme");
    }

    #[test]
    fn long_text_keeps_both_ends() {
        let text = format!("start {} end", "é".repeat(5000));
        let short = shorten(&text, 300);
        assert!(short.len() < 400 && short.starts_with("start") && short.ends_with("end"), "{short}");
        assert_eq!(shorten("short", 300), "short");
    }
}
