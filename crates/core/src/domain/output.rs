//! What a command printed, as the model reads it.

use std::{fmt::Write as _, sync::LazyLock};

use regex::Regex;

use crate::domain::{guardrails::without_secrets, text::shorten};

/// How a command ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ending {
    pub code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
}

/// The output and how the command ended, in at most about `max` characters.
pub fn describe(output: &str, ending: &Ending, timeout_seconds: u64, max: usize, hides_secrets: bool) -> String {
    let printed = tidy(output);
    let mut content = shorten(&if hides_secrets { without_secrets(&printed) } else { printed }, max);
    if content.is_empty() {
        content.push_str("[no output]");
    }
    let _ = if ending.cancelled {
        write!(content, "\n[stopped before it ended]")
    } else if ending.timed_out {
        write!(content, "\n[stopped after {timeout_seconds} seconds]")
    } else {
        let code = ending.code.map_or_else(|| "unknown".to_owned(), |code| code.to_string());
        write!(content, "\n[exit code: {code}]")
    };
    content
}

/// Terminal output as a person would see it: no color codes, and progress bars
/// reduced to their last state.
fn tidy(output: &str) -> String {
    static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b(\[[0-9;?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()][0-9A-B])").expect("valid pattern")
    });
    let plain = ESCAPES.replace_all(output, "").replace("\r\n", "\n");
    let lines: Vec<&str> = plain.lines().map(|line| line.rsplit('\r').next().unwrap_or(line).trim_end()).collect();
    lines.join("\n").trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_output_is_made_readable() {
        let done = Ending { code: Some(0), ..Ending::default() };
        let text = describe("\x1b[32mok\x1b[0m\r\n10%\r50%\r100%\nend  \n\n", &done, 5, 100, true);
        assert_eq!(text, "ok\n100%\nend\n[exit code: 0]");
    }

    #[test]
    fn escapes_that_never_end_take_neither_time_nor_text() {
        let done = Ending { code: Some(0), ..Ending::default() };
        let link = "\x1b]8;;https://example.org\x1b\\link\x1b]8;;\x1b\\ kept\x07";
        assert_eq!(describe(link, &done, 5, 100, true), "link kept\x07\n[exit code: 0]");
        let started = std::time::Instant::now();
        describe(&"\x1b]\x1b[0m".repeat(20_000), &done, 5, 100, true);
        assert!(started.elapsed().as_secs() < 2, "it took {:?}", started.elapsed());
    }

    #[test]
    fn passwords_are_found_under_the_colors_and_shown_only_if_they_may_be() {
        let done = Ending { code: Some(0), ..Ending::default() };
        let printed = "\x1b[35m.env\x1b[m:\x1b[32m2\x1b[m:KEY=one";
        assert!(!describe(printed, &done, 5, 100, true).contains("one"));
        assert!(describe(printed, &done, 5, 100, false).starts_with(".env:2:KEY=one"));
    }

    #[test]
    fn every_ending_is_reported() {
        let end = |ending| describe("", &ending, 5, 100, true);
        assert_eq!(end(Ending { cancelled: true, ..Ending::default() }), "[no output]\n[stopped before it ended]");
        assert_eq!(end(Ending { timed_out: true, ..Ending::default() }), "[no output]\n[stopped after 5 seconds]");
        assert_eq!(end(Ending::default()), "[no output]\n[exit code: unknown]");
    }
}
