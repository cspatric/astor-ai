//! What a command printed, without what came from files with passwords.
//!
//! A search through a folder, or the changes made in one, show such files without
//! anybody having named them. The rules about commands cannot see that coming.

use std::sync::LazyLock;

use astor_protocol::secrets::is_secret;
use regex::Regex;

const NOT_SHOWN: &str = "[not shown, as this file keeps passwords or keys]";

/// How long the name of a file may be, and how many dashes may be in it. There has
/// to be an end, because a line can be all dashes.
const LONGEST_NAME: usize = 1024;
const MOST_DASHES: usize = 32;

/// After the name of a file, what tells that a search found it there: the number
/// of the line, or something being set.
static FOUND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:\d+[:-]|\s*(?:export\s+)?[\w.-]+\s*=)").expect("it is a valid pattern"));

/// How a line of a change may begin, after the one that says which file it is
/// about. The first is for an empty line.
const OF_A_CHANGE: [&str; 13] =
    [" ", "+", "-", "@", "\\", "index ", "new ", "deleted ", "old ", "similarity ", "rename ", "copy ", "Binary "];

pub fn without_secrets(printed: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut is_in_change = false;
    let mut hidden = None;
    for line in printed.split('\n') {
        if is_in_change && (line.is_empty() || OF_A_CHANGE.iter().any(|start| line.starts_with(start))) {
            continue;
        }
        is_in_change = line.starts_with("diff --") && line.split(' ').skip(2).any(is_secret);
        let file = source(line).filter(|_| !is_in_change);
        if is_in_change {
            out.push(format!("{line}\n{NOT_SHOWN}"));
        } else if let Some(file) = file {
            // Once is enough for many lines of the same file.
            if hidden != Some(file) {
                out.push(format!("{file}: {NOT_SHOWN}"));
            }
        } else {
            out.push(line.to_owned());
        }
        hidden = file;
    }
    out.join("\n")
}

/// The file with passwords from which a search took a line, as in `.env:KEY=1`,
/// `.env:3:KEY=1`, or `.env-4-OTHER=2` for a line that is near another.
fn source(line: &str) -> Option<&str> {
    let is_in_no_name = |sign: char| "=()[]{}<>;,\"'`|*".contains(sign);
    let (first, _) = line.split_once(':').unwrap_or((line, ""));
    let end = first.find(is_in_no_name).unwrap_or(first.len()).min(LONGEST_NAME);
    let dashes = first.match_indices('-').map(|(at, _)| at).take_while(|at| *at < end).take(MOST_DASHES);
    let is_near_one = |at: &usize| is_secret(&line[..*at]) && FOUND.is_match(&line[at + 1..]);
    if let Some(at) = dashes.into_iter().find(is_near_one) {
        return Some(&line[..at]);
    }
    let found = line.get(first.len() + 1..).filter(|_| first.len() <= end && is_secret(first))?;
    // `cat: .env: No such file` and "there is no .env: make one" say nothing of
    // what is inside.
    let is_sentence = first.contains(char::is_whitespace) || found.starts_with(' ');
    (!is_sentence || FOUND.is_match(found)).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden(file: &str) -> String {
        format!("{file}: {NOT_SHOWN}")
    }

    #[test]
    fn a_search_through_a_folder_does_not_show_passwords() {
        let printed = "./src/db.ts:3:const url = process.env.DATABASE_URL;\n./.env:1:DATABASE_URL=postgres://ana:x@db\n\
                       ./.env:2:TOKEN=abc\n./.env.example:1:DATABASE_URL=\n./README.md:9:Set DATABASE_URL in .env";
        let shown = without_secrets(printed);
        assert!(!shown.contains("ana") && !shown.contains("abc"), "{shown}");
        let lines: Vec<&str> = shown.lines().collect();
        assert_eq!(lines[1], hidden("./.env"));
        assert_eq!((lines.len(), lines[2]), (4, "./.env.example:1:DATABASE_URL="));
    }

    #[test]
    fn every_form_that_a_search_has_is_known() {
        for (line, file) in [
            (".env:KEY=1", ".env"),
            (".env:12:KEY=1", ".env"),
            (".env:# a password: x", ".env"),
            ("my-app/.env-4-OTHER=2", "my-app/.env"),
            ("my-app/.env-OTHER=2", "my-app/.env"),
            ("My App/.env:3:KEY=1", "My App/.env"),
            ("My App/.env:export KEY=1", "My App/.env"),
            ("certs/server.key:-----BEGIN PRIVATE KEY-----", "certs/server.key"),
            ("service-account-prod.json:5:  \"private_key\": \"x\"", "service-account-prod.json"),
            ("/home/ana/.ssh/work:2:abc", "/home/ana/.ssh/work"),
        ] {
            assert_eq!(without_secrets(line), hidden(file), "{line}");
        }
    }

    #[test]
    fn everything_else_stays_as_it_was() {
        for line in [
            "",
            "ok",
            "src/a.ts:3:  if (event.key-1 > x) {",
            "src/a.ts-3-x=event.key:1",
            "src/App.tsx-12-  [event.key]: value",
            "grep: .env: No such file or directory",
            ".env: No such file or directory",
            "There is no .env: run cp .env.example .env",
            "server.key: OK",
            ".env-cmd is a package",
            ".env.example:1:KEY=",
            "12:30:11 loaded .env",
            "https://example.com/a.key:80",
            "-rw-r--r-- 1 ana ana 120 Dec 28 19:37 .env",
            "\tmodified:   .env",
            "3 .env",
            "ã-é:ç",
        ] {
            assert_eq!(without_secrets(line), line);
        }
    }

    #[test]
    fn a_change_does_not_show_them_either() {
        let printed = "diff --git a/a.md b/a.md\n@@ -1 +1 @@\n-one\n+two\ndiff --git a/api/.env b/api/.env\nindex 1..2 100644\n\
                       --- a/api/.env\n+++ b/api/.env\n@@ -1,3 +1,3 @@\n KEY=old\n\n-A=1\n+A=2\n\\ No newline at end of file\n\
                       diff --git a/b.md b/b.md\n@@ -1 +1 @@\n+three";
        let shown = without_secrets(printed);
        assert!(!shown.contains("KEY") && !shown.contains("A=") && shown.contains("+two"), "{shown}");
        assert!(
            shown.contains(&format!("diff --git a/api/.env b/api/.env\n{NOT_SHOWN}\ndiff --git a/b.md")),
            "{shown}"
        );
        assert!(shown.ends_with("+three"), "{shown}");
    }

    #[test]
    fn long_lines_take_no_time() {
        let started = std::time::Instant::now();
        let line = format!("{}\n", "a-".repeat(2000));
        assert_eq!(without_secrets(&line.repeat(250)), line.repeat(250));
        assert!(started.elapsed().as_secs() < 2, "it took {:?}", started.elapsed());
    }
}
