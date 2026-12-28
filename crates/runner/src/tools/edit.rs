//! String replacement that forgives whitespace slips without ever guessing
//! between two candidate locations.

use std::{
    borrow::Cow,
    ops::Range,
    sync::LazyLock,
    time::{Duration, Instant},
};

use regex::Regex;
use similar::TextDiff;

use crate::{
    error::ToolError,
    text::{MAX_TEXT_BYTES, truncate},
};

#[derive(Debug, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    pub replacements: usize,
    pub first_line: usize,
}

pub fn replace(text: &str, old: &str, new: &str, all: bool) -> Result<Applied, ToolError> {
    if old == new {
        return Err(ToolError::new("old_string and new_string are identical, so nothing would change."));
    }
    if old.trim().is_empty() {
        return Err(ToolError::new(
            "old_string is empty. Copy the exact text to replace, or use write_file to replace the whole file.",
        ));
    }

    let exact = text.match_indices(old).map(|(at, hit)| at..at + hit.len());
    if exact.clone().next().is_some() {
        return splice(text, exact, all, |_| Cow::Borrowed(new));
    }

    let wanted: Vec<&str> = old.trim_matches('\n').lines().collect();
    let new = new.trim_matches('\n');
    let indent = first_indent(wanted.iter().copied());
    for loose in [str::trim_end as fn(&str) -> &str, str::trim] {
        let hits = match_lines(text, &wanted, loose);
        if !hits.is_empty() {
            return splice(text, hits.iter().cloned(), all, |found| reindent(new, indent, first_indent(found.lines())));
        }
    }
    Err(not_found(text, old))
}

/// Puts `replacement`, which receives the text found, in the place of each hit.
fn splice<'a>(
    text: &str,
    hits: impl Iterator<Item = Range<usize>> + Clone,
    all: bool,
    replacement: impl Fn(&str) -> Cow<'a, str>,
) -> Result<Applied, ToolError> {
    let replacements = hits.clone().count();
    if replacements > 1 && !all {
        let lines: Vec<_> = hits.take(8).map(|hit| line_of(text, hit.start).to_string()).collect();
        return Err(ToolError::new(format!(
            "old_string appears {replacements} times (lines {}). Include more surrounding lines to make it unique, \
             or set replace_all to true.",
            lines.join(", ")
        )));
    }
    let longest = usize::try_from(MAX_TEXT_BYTES).unwrap_or(usize::MAX).max(text.len());
    let first_line = hits.clone().next().map_or(1, |hit| line_of(text, hit.start));
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for hit in hits {
        out.push_str(&text[cursor..hit.start]);
        out.push_str(&replacement(&text[hit.clone()]));
        cursor = hit.end;
        if out.len() + text.len() - cursor > longest {
            return Err(ToolError::new("The file would become too large to be read again. Nothing was changed."));
        }
    }
    out.push_str(&text[cursor..]);
    Ok(Applied { text: out, replacements, first_line })
}

/// Finds runs of whole lines equal to `wanted` once `loose` strips whitespace.
/// A line is never compared twice with the same one (Knuth-Morris-Pratt), or a
/// file with the same line a million times would take hours.
fn match_lines(text: &str, wanted: &[&str], loose: fn(&str) -> &str) -> Vec<Range<usize>> {
    let wanted: Vec<&str> = wanted.iter().map(|line| loose(line)).collect();
    let borders = borders(&wanted);
    let lines = line_ranges(text);
    let mut hits = Vec::new();
    let mut matched = 0;
    for (at, range) in lines.iter().enumerate() {
        matched = extend(&wanted, &borders, matched, loose(&text[range.clone()]));
        if matched == wanted.len() {
            hits.push(lines[at + 1 - matched].start..range.end);
            matched = 0;
        }
    }
    hits
}

/// For each prefix of `wanted`, how many of its first lines are its last ones too.
fn borders(wanted: &[&str]) -> Vec<usize> {
    let mut borders = vec![0; wanted.len()];
    for at in 1..wanted.len() {
        borders[at] = extend(wanted, &borders, borders[at - 1], wanted[at]);
    }
    borders
}

/// How many lines of `wanted` are matched once `line` comes after `matched` of them.
fn extend(wanted: &[&str], borders: &[usize], mut matched: usize, line: &str) -> usize {
    while matched > 0 && wanted[matched] != line {
        matched = borders[matched - 1];
    }
    if wanted[matched] == line { matched + 1 } else { 0 }
}

fn line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut start = 0;
    text.split('\n')
        .map(|line| {
            let range = start..start + line.len();
            start = range.end + 1;
            range
        })
        .collect()
}

fn first_indent<'a>(mut lines: impl Iterator<Item = &'a str>) -> &'a str {
    lines.find(|line| !line.trim().is_empty()).map_or("", |line| &line[..line.len() - line.trim_start().len()])
}

/// Indents the replacement the way the file is, and not the way the model wrote it.
fn reindent<'a>(new: &'a str, from: &str, to: &str) -> Cow<'a, str> {
    if from == to {
        return Cow::Borrowed(new);
    }
    let lines: Vec<_> = new
        .split('\n')
        .map(|line| match line.strip_prefix(from) {
            Some(rest) if !line.trim().is_empty() => format!("{to}{rest}"),
            _ => line.to_owned(),
        })
        .collect();
    Cow::Owned(lines.join("\n"))
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count() + 1
}

fn not_found(text: &str, old: &str) -> ToolError {
    let hint = closest(text, old).map_or_else(
        || " Read the file again before editing.".to_owned(),
        |(line, snippet)| {
            format!(" The closest text starts at line {line}:\n{snippet}\nCopy old_string exactly from it.")
        },
    );
    ToolError::new(format!("old_string was not found in the file. Do not abbreviate it with \"...\".{hint}"))
}

fn closest(text: &str, old: &str) -> Option<(usize, String)> {
    const MAX_LINES: usize = 20_000;
    const MAX_COMPARED: usize = 300;
    const MAX_TIME: Duration = Duration::from_secs(1);
    let deadline = Instant::now() + MAX_TIME;
    let wanted: Vec<&str> = old.trim_matches('\n').lines().collect();
    let (skipped, anchor) = wanted.iter().enumerate().find(|(_, line)| line.trim().len() > 2)?;
    let anchor = anchor.trim();
    let lines: Vec<&str> = text.lines().take(MAX_LINES).collect();
    let (at, score) = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            let len = line.trim().len();
            len * 3 > anchor.len() && anchor.len() * 3 > len
        })
        .take_while(|_| Instant::now() < deadline)
        .map(|(at, line)| {
            let (line, anchor) = (truncate(line.trim(), MAX_COMPARED), truncate(anchor, MAX_COMPARED));
            (at, TextDiff::from_chars(anchor, line).ratio())
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if score < 0.6 {
        return None;
    }
    let from = at.saturating_sub(skipped);
    let to = (from + wanted.len().clamp(3, 30)).min(lines.len());
    Some((from + 1, lines[from..to].join("\n")))
}

/// Small models sometimes write "// ... rest of the code ..." instead of the
/// code itself. Saving that would silently delete the user's work. The words
/// can be in any language: what gives it away is a comment, or a line on its
/// own, that opens with an ellipsis and goes on to say what is missing.
pub fn abbreviation(before: &str, after: &str) -> Option<String> {
    static MISSING: LazyLock<Regex> = LazyLock::new(|| {
        let comment = r"(?://+|#+|\{?/\*+|\*|<!--|--|;+|%+)\s*[\[(]?(?:\.{3}|…)\s*[\[(]?\p{L}";
        let alone = r"[\[(]?(?:\.{3}|…)[\s\[(]+\p{L}";
        Regex::new(&format!("^(?:{comment}|{alone})")).expect("valid pattern")
    });
    let mut lines = after.lines().map(str::trim);
    lines.find(|line| MISSING.is_match(line) && !before.contains(line)).map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PY: &str = "class A:\n    def double(self, x):\n        return 2 * x\n\n    def other(self):\n        pass\n";

    fn text(r: Result<Applied, ToolError>) -> String {
        r.unwrap().text
    }

    #[test]
    fn exact_match_reports_line() {
        let applied = replace(PY, "return 2 * x", "return x + x", false).unwrap();
        assert_eq!((applied.replacements, applied.first_line), (1, 3));
        assert!(applied.text.contains("        return x + x\n\n"));
    }

    #[test]
    fn ambiguous_match_is_refused_unless_all() {
        let src = "a = 1\nb = 1\n";
        let error = replace(src, "1", "2", false).unwrap_err().to_string();
        assert!(error.contains("2 times (lines 1, 2)"), "{error}");
        assert_eq!(text(replace(src, "1", "2", true)), "a = 2\nb = 2\n");
    }

    #[test]
    fn a_result_too_large_to_edit_again_is_refused() {
        let long = "a".repeat(5 << 20);
        let refused = |all| replace(&long, "a", &"b".repeat(1000), all).unwrap_err().to_string();
        assert!(refused(false).contains("appears 5242880 times"), "{}", refused(false));
        assert!(refused(true).contains("too large"), "{}", refused(true));

        let lines = " a\n".repeat(1 << 20);
        let refused = |all| replace(&lines, "  a", &"b".repeat(1000), all).unwrap_err().to_string();
        assert!(refused(false).contains("appears 1048576 times"), "{}", refused(false));
        assert!(refused(true).contains("too large"), "{}", refused(true));
        assert_eq!(text(replace(&long, &long[1..], "b", false)), "ba");
    }

    #[test]
    fn repeated_lines_do_not_take_forever() {
        let src = format!("{}b\n", "a \n".repeat(1 << 20));
        let old = format!("{}b", "a\n".repeat(1 << 16));
        let started = std::time::Instant::now();
        let applied = replace(&src, &old, "c", false).unwrap();
        assert_eq!((applied.first_line, applied.text.ends_with("a \nc\n")), ((1 << 20) - (1 << 16) + 1, true));
        assert!(replace(&"a".repeat(5 << 20), &format!("{}b", "a".repeat(4 << 20)), "c", false).is_err());
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    #[test]
    fn a_match_can_start_inside_a_failed_one() {
        let src = "a \na \na \nb \na \na \nb \n";
        assert_eq!(text(replace(src, "a\na\nb", "c", true)), "a \nc\nc\n");
    }

    #[test]
    fn trailing_whitespace_differences_are_forgiven() {
        let src = "x = 1   \ny = 2\n";
        assert_eq!(text(replace(src, "x = 1\ny = 2", "x = 9\ny = 2", false)), "x = 9\ny = 2\n");
    }

    #[test]
    fn wrong_indentation_is_corrected_in_the_replacement() {
        let old = "def double(self, x):\n    return 2 * x";
        let new = "def double(self, x):\n    y = x\n    return 2 * y";
        let out = text(replace(PY, old, new, false));
        assert!(
            out.contains("    def double(self, x):\n        y = x\n        return 2 * y\n\n    def other"),
            "{out}"
        );
    }

    #[test]
    fn over_indented_input_is_shifted_back() {
        let out = text(replace("fn a() {\n    b();\n}\n", "        b();", "        c();\n        d();", false));
        assert_eq!(out, "fn a() {\n    c();\n    d();\n}\n");
    }

    #[test]
    fn missing_text_points_to_the_closest_lines() {
        let error = replace(PY, "def double(self, y):\n    return y * 2", "x", false).unwrap_err().to_string();
        assert!(error.contains("line 2") && error.contains("def double(self, x):"), "{error}");
    }

    #[test]
    fn empty_and_identical_inputs_are_refused() {
        assert!(replace(PY, "\n", "x", false).is_err());
        assert!(replace(PY, "pass", "pass", false).is_err());
    }

    #[test]
    fn detects_abbreviated_content() {
        for line in [
            "# ... rest of the code unchanged ...",
            "    // … le reste du code",
            "<!-- ... existing markup ... -->",
            "{/* ... same as before */}",
            "[... the other sections]",
            "... (rest of the file)",
        ] {
            assert!(abbreviation("a\nb\n", &format!("a\n{line}\n")).is_some(), "{line}");
        }
        for line in ["print('...')", "foo(...)", "wait...", "...", "    ...rest,", "- ... and more", "// 1...n"] {
            assert!(abbreviation("a\nb\n", &format!("a\n{line}\n")).is_none(), "{line}");
        }
        let kept = "# ... existing note\n";
        assert!(abbreviation(kept, kept).is_none());
    }
}
