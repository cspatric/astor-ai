//! Long pages are read in parts, each as long as the reader can take.

/// The part of `text` that starts at a character, and where the next one starts.
/// It is `None` when the text ends before.
pub fn part(text: &str, offset: usize, max_chars: usize) -> Option<(&str, Option<usize>)> {
    let start = text.char_indices().nth(offset)?.0;
    let (before, rest) = text.split_at(start);
    let Some((limit, _)) = rest.char_indices().nth(max_chars) else { return Some((rest, None)) };
    let in_code = before.lines().filter(|line| is_fence(line)).count() % 2 == 1;
    let part = &rest[..pause(&rest[..limit], in_code)];
    Some((part.trim_end(), Some(offset + part.chars().count())))
}

fn is_fence(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

/// The best place to stop reading: between paragraphs, or else between lines,
/// sentences, or words. A place that is too near the start is not worth it.
fn pause(text: &str, mut in_code: bool) -> usize {
    let enough = text.len() / 2;
    let mut paragraph = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        at += line.len();
        in_code ^= is_fence(line);
        if line == "\n" && !in_code {
            paragraph = at;
        }
    }
    let last = |mark: &str| text.rfind(mark).map_or(0, |at| at + mark.len());
    let sentence = [". ", "! ", "? "].map(last).into_iter().max().unwrap_or_default();
    let places = [paragraph, last("\n"), sentence, last(" ")];
    places.into_iter().find(|place| *place > enough).unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All the parts of a text, one after the other.
    fn parts(text: &str, max_chars: usize) -> Vec<String> {
        let (mut parts, mut next) = (Vec::new(), Some(0));
        while let Some(offset) = next {
            let (piece, onward) = part(text, offset, max_chars).unwrap();
            assert!(piece.chars().count() <= max_chars);
            parts.push(piece.to_owned());
            next = onward;
        }
        parts
    }

    #[test]
    fn a_short_text_is_a_single_part() {
        assert_eq!(part("ação", 0, 4), Some(("ação", None)));
        assert_eq!(part("ação", 2, 9), Some(("ão", None)));
        assert_eq!(part("ação", 4, 9), None);
    }

    #[test]
    fn a_part_ends_where_a_person_would_pause() {
        assert_eq!(parts("One ção.\n\nTwo two.\n\nThree three.", 20), ["One ção.\n\nTwo two.", "Three three."]);
        assert_eq!(parts("- first item\n- second item\n- third", 30), ["- first item\n- second item", "- third"]);
        assert_eq!(parts("This is one. This is another one.", 20), ["This is one.", "This is another one."]);
        assert_eq!(parts("palavras e mais palavras", 15), ["palavras e", "mais palavras"]);
        assert_eq!(parts("éééééééééé", 4), ["éééé", "éééé", "éé"]);
    }

    #[test]
    fn code_is_not_cut_at_its_blank_lines() {
        let text = "Before the code.\n\n```\nlet a = 1;\n\nlet b = 2;\n```\n\nAfter.";
        assert_eq!(parts(text, 32), ["Before the code.", "```\nlet a = 1;\n\nlet b = 2;\n```", "After."]);
    }

    #[test]
    fn nothing_is_lost_between_parts() {
        let text = "Olá, mundo. Ação!\n\n- um\n- dois\n\n```\nx\n\ny\n```\n\nFim da história, com vírgulas e tudo.\n"
            .repeat(30);
        for max_chars in [1, 2, 7, 50, 333] {
            let squeeze = |text: &str| text.split_whitespace().collect::<String>();
            assert_eq!(squeeze(&parts(&text, max_chars).concat()), squeeze(&text), "{max_chars}");
        }
    }
}
