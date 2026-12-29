//! From the bytes of a site to text that is what it seems.

use std::{borrow::Cow, collections::HashSet, sync::LazyLock};

use encoding_rs::{Encoding, WINDOWS_1252};
use jiff::{civil::Date, fmt::rfc2822};
use regex::{Regex, bytes};

/// A set of words, which takes a line for each one if it is written as a list.
pub type Words = LazyLock<HashSet<&'static str>>;

pub fn words(list: &'static str) -> HashSet<&'static str> {
    list.split_whitespace().collect()
}

/// Where a page has to say its encoding, if it does.
const PROLOGUE: usize = 2048;

/// `label` is the encoding that the site gives, which is not always the one it uses.
pub fn decode(bytes: &[u8], label: Option<&str>) -> String {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return encoding.decode(bytes).0.into_owned();
    }
    // Text in another encoding is hardly ever valid UTF-8 by chance.
    if let Ok(text) = str::from_utf8(bytes)
        && !text.is_ascii()
    {
        return text.to_owned();
    }
    let encoding = label.and_then(|label| Encoding::for_label(label.as_bytes())).or_else(|| declared(bytes));
    encoding.unwrap_or(WINDOWS_1252).decode_without_bom_handling(bytes).0.into_owned()
}

fn declared(bytes: &[u8]) -> Option<&'static Encoding> {
    static DECLARATION: LazyLock<bytes::Regex> = LazyLock::new(|| {
        bytes::Regex::new(r#"(?i-u)<(?:meta|\?xml)[^>]*?(?:charset|encoding)\s*=\s*["']?\s*([a-z0-9_:-]+)"#).unwrap()
    });
    let label = DECLARATION.captures(&bytes[..bytes.len().min(PROLOGUE)])?.get(1)?;
    // Whoever could read this in ASCII is not reading UTF-16.
    Some(Encoding::for_label(label.as_bytes())?.output_encoding())
}

/// Takes out the characters that nobody sees, where orders to a model can hide,
/// and the ones that only mean something in the font of an icon.
pub fn seen(text: &str) -> Cow<'_, str> {
    static UNSEEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\p{Default_Ignorable_Code_Point}\p{Cc}\p{Co}\x{FFF9}-\x{FFFB}--[\t\n]]").unwrap()
    });
    UNSEEN.replace_all(text, "")
}

/// In one line, with single spaces.
pub fn line(text: &str) -> String {
    let text = seen(text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Text that already has lines of its own, without the excess of blank ones.
pub fn lines(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut kept = String::with_capacity(text.len());
    let mut blank = 0;
    for line in seen(&text).lines().map(str::trim_end) {
        blank = if line.is_empty() { blank + 1 } else { 0 };
        if blank < 2 {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept.trim_matches('\n').to_owned()
}

/// The start of a text, up to the end of a sentence if there is one on the way.
pub fn shorten(text: &str, max_chars: usize) -> Cow<'_, str> {
    let Some((end, _)) = text.char_indices().nth(max_chars) else { return text.into() };
    let start = &text[..end];
    let sentence =
        [". ", "! ", "? ", "… "].into_iter().filter_map(|mark| start.rfind(mark).map(|at| at + mark.len())).max();
    match sentence.filter(|at| *at > end / 2) {
        Some(at) => start[..at].trim_end().into(),
        None => {
            format!("{}…", start.rsplit_once(' ').map_or(start, |(words, _)| words).trim_end_matches([',', ';', ':']))
                .into()
        }
    }
}

/// The day of a date, in any of the ways that pages and feeds write them.
pub fn day(text: &str) -> Option<Date> {
    let text = text.trim();
    let iso = text.get(..10).and_then(|day| day.parse().ok());
    iso.or_else(|| Some(rfc2822::parse(text).ok()?.date()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bytes_decide_more_than_the_label() {
        let latin = b"a\xe7\xe3o r\xe1pida";
        for (bytes, label, expected) in [
            ("ação".as_bytes(), None, "ação"),
            ("ação".as_bytes(), Some("iso-8859-1"), "ação"),
            (latin, None, "ação rápida"),
            (latin, Some("iso-8859-1"), "ação rápida"),
            (latin, Some("nonsense"), "ação rápida"),
            (b"\xef\xbb\xbfa\xc3\xa7\xc3\xa3o", Some("windows-1252"), "ação"),
            (b"\xff\xfea\0\xe7\0\xe3\0o\0", None, "ação"),
            (b"\x82\xb1\x82\xf1", Some("shift_jis"), "こん"),
            // One broken byte does not make a page another one.
            (b"a\xc3\xa7\xc3\xa3o \xff", Some("utf-8"), "ação \u{fffd}"),
        ] {
            assert_eq!(decode(bytes, label), expected, "{bytes:x?} {label:?}");
        }
    }

    #[test]
    fn a_page_can_say_its_own_encoding() {
        for (bytes, expected) in [
            (&b"<html><meta charset=\"windows-1251\"><p>\xcf\xf0\xe8"[..], "При"),
            (b"<meta http-equiv='Content-Type' content='text/html; charset=windows-1251'><p>\xcf\xf0\xe8", "При"),
            (b"<?xml version='1.0' encoding='windows-1251'?><a>\xcf\xf0\xe8", "При"),
            (b"<meta charset=utf-16><p>a\xc3\xa7\xff", "aç\u{fffd}"),
        ] {
            assert!(decode(bytes, None).ends_with(expected), "{expected}");
        }
    }

    #[test]
    fn characters_that_nobody_sees_are_taken_out() {
        let hidden =
            "\u{200b}\u{200d}\u{202e}\u{2066}\u{feff}\u{ad}\u{e0041}\u{e0100}\u{fe0f}\u{0}\u{1b}\u{85}\u{f101}";
        assert_eq!(seen(&format!("a{hidden}b\t\nção — “x” €")), "ab\t\nção — “x” €");
    }

    #[test]
    fn lines_keep_their_shape_without_excess() {
        assert_eq!(line("  a \n\n b\u{a0}c\t"), "a b c");
        assert_eq!(lines("\r\n\r\na  \r\n\r\n\r\n\r\n  b\rc\n\n"), "a\n\n  b\nc");
    }

    #[test]
    fn a_long_text_ends_with_a_sentence_or_says_that_it_goes_on() {
        assert_eq!(shorten("Curto.", 10), "Curto.");
        assert_eq!(shorten("Uma frase inteira. Outra que não cabe toda.", 25), "Uma frase inteira.");
        assert_eq!(shorten("Sim. Uma frase muito longa, que nunca chega ao fim", 30), "Sim. Uma frase muito longa…");
        assert_eq!(shorten("éééééééééé", 4), "éééé…");
    }

    #[test]
    fn dates_come_in_many_forms() {
        for (given, expected) in [
            ("2026-12-17T08:30:00-03:00", Some("2026-12-17")),
            (" 2026-12-17 ", Some("2026-12-17")),
            ("Thu, 17 Dec 2026 23:30:00 -0300", Some("2026-12-17")),
            ("2026-13-45", None),
            ("ontem à noite", None),
            ("", None),
        ] {
            assert_eq!(day(given).map(|day| day.to_string()).as_deref(), expected, "{given}");
        }
    }
}
