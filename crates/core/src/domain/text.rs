//! Small operations on text that many rules share.

use jiff::civil::Date;
use unicode_normalization::{UnicodeNormalization as _, char::is_combining_mark};

/// For this long, how old something is says more than its date.
const RECENT_DAYS: i32 = 60;

/// Lowercase without accents, so that "facade" finds "Façade".
pub fn fold(text: &str) -> String {
    text.nfd().filter(|c| !is_combining_mark(*c) && *c != '\0').flat_map(char::to_lowercase).collect()
}

/// Whether somebody writes in English. What a model is told is in English as well,
/// so it does not take that for the language of the user, as it would any other.
///
/// More than half of the words have to be common ones, since a question in another
/// language may have the title of a film in it. The ones that other languages also
/// have are not here.
pub fn is_english(text: &str) -> bool {
    const COMMON: &str = " about ago and are at be been by can could did does for from had has have how i if is it last \
                          let many much my not of our remember s said should t tell that the them then there these \
                          they this those to told was we were what when where which who why with would you your ";
    let words: Vec<String> = text
        .split(|letter: char| !letter.is_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let common = words.iter().filter(|word| COMMON.contains(&format!(" {word} "))).count();
    common * 2 > words.len()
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

/// For a day that is not too far back, since models are bad at counting them.
pub fn how_long_ago(day: Date, today: Date) -> Option<String> {
    match (today - day).get_days() {
        0 => Some("today".to_owned()),
        1 => Some("yesterday".to_owned()),
        days @ 2..=RECENT_DAYS => Some(format!("{days} days ago")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_accents_and_case() {
        assert_eq!(fold("Façade À LA CRÈME"), "facade a la creme");
    }

    #[test]
    fn english_is_told_from_the_others() {
        for text in [
            "What did we decide about the logo of the bakery?",
            "do you remember which color we chose?",
            "Let's go on with the trip to Lisbon from where we stopped.",
            "How much did we agree to pay for \"Lumi\u{e8}re\"?",
        ] {
            assert!(is_english(text), "{text}");
        }
        for text in [
            "",
            "Thanks!",
            "O que a gente decidiu sobre o logo?",
            "quem canta all you need is love?",
            "J\u{e1} viu The Last of Us?",
            "\u{bf}Qu\u{e9} decidimos sobre el logo?",
            "Was hat er uns \u{fc}ber das Logo gesagt?",
            "me fala do the voice",
            "\u{41b}\u{43e}\u{433}\u{43e}\u{442}\u{438}\u{43f}?",
        ] {
            assert!(!is_english(text), "{text}");
        }
    }

    #[test]
    fn long_text_keeps_both_ends() {
        let text = format!("start {} end", "é".repeat(5000));
        let short = shorten(&text, 300);
        assert!(short.len() < 400 && short.starts_with("start") && short.ends_with("end"), "{short}");
        assert_eq!(shorten("short", 300), "short");
    }
}
