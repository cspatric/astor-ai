//! Text made easy to compare, without losing track of the original.

use std::ops::Range;

use unicode_normalization::UnicodeNormalization as _;

/// Lowercase, with plain quotes, single spaces, and nothing invisible. Knows
/// where each of its letters came from.
pub struct Plain {
    source: String,
    pub text: String,
    /// For each byte of `text`, where its letter starts and ends in `source`.
    from: Vec<(usize, usize)>,
}

impl Plain {
    pub fn new(source: &str) -> Self {
        let source: String = source.nfc().collect();
        let mut plain = Self { text: String::with_capacity(source.len()), from: Vec::new(), source: String::new() };
        for (at, original) in source.char_indices().filter(|(_, c)| !is_invisible(*c)) {
            for letter in std::iter::once(original).nfkc().map(simple).flat_map(char::to_lowercase) {
                if letter.is_whitespace() {
                    if plain.text.is_empty() || plain.text.ends_with(' ') {
                        continue;
                    }
                    plain.push(' ', at, original);
                } else {
                    plain.push(letter, at, original);
                }
            }
        }
        if plain.text.ends_with(' ') {
            plain.text.pop();
            plain.from.pop();
        }
        Self { source, ..plain }
    }

    fn push(&mut self, letter: char, at: usize, original: char) {
        self.text.push(letter);
        self.from.resize(self.text.len(), (at, at + original.len_utf8()));
    }

    /// The original of a piece of `text`.
    pub fn original(&self, piece: Range<usize>) -> &str {
        if piece.is_empty() { "" } else { &self.source[self.from[piece.start].0..self.from[piece.end - 1].1] }
    }
}

/// Where the statement is in a piece of plain text, without the punctuation
/// around it or half a pair of quotation marks.
pub fn bare(text: &str) -> Range<usize> {
    let trim = |from: usize, to: usize| {
        let is_loose = |c: char| " .,;:!\n".contains(c);
        let piece = &text[from..to];
        let from = to - piece.trim_start_matches(is_loose).len();
        from..from + piece.trim_matches(is_loose).len()
    };
    let Range { start, end } = trim(0, text.len());
    let piece = &text[start..end];
    let (opens, closes) = (piece.starts_with('"'), piece.ends_with('"'));
    let (half, whole) = match piece.matches('"').count() {
        2 => (false, opens && closes),
        count => (count % 2 == 1, false),
    };
    trim(start + usize::from(whole || half && opens), end - usize::from(whole || half && closes && !opens))
}

pub fn simple(letter: char) -> char {
    match letter {
        '“' | '”' | '„' | '«' | '»' => '"',
        '‘' | '’' => '\'',
        '–' | '—' => '-',
        letter => letter,
    }
}

/// Characters that a reader does not see, and that could hide something.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
        | '\u{e0000}'..='\u{e007f}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_original_can_be_found_again() {
        let plain = Plain::new(" I  use\u{a0}“Neo\u{200b}vim”  FOR\neverything, cafe\u{301} ");
        assert_eq!(plain.text, "i use \"neovim\" for everything, café");
        let at = plain.text.find("use").unwrap();
        let end = plain.text.find(',').unwrap();
        assert_eq!(plain.original(at..end), "use\u{a0}“Neo\u{200b}vim”  FOR\neverything");
        assert_eq!(plain.original(end + 2..plain.text.len()), "café");
        assert_eq!((Plain::new(" \n").text.as_str(), Plain::new("").original(0..0)), ("", ""));
    }

    #[test]
    fn quotation_marks_are_never_left_alone() {
        for (text, expected) in [
            (" i use vim. ", "i use vim"),
            ("\"i use vim.\"", "i use vim"),
            ("i use \"vim\"", "i use \"vim\""),
            ("\"vim\" is what i use", "\"vim\" is what i use"),
            ("i use vim\"", "i use vim"),
            ("\"i use vim", "i use vim"),
            ("\"", ""),
            (" . ", ""),
        ] {
            assert_eq!(&text[bare(text)], expected, "{text}");
        }
    }
}
