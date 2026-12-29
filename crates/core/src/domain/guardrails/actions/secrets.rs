//! Passwords and keys: who gets to see them, and where they go.

use std::{borrow::Cow, sync::LazyLock};

use astor_protocol::secrets::is_secret;
use regex::Regex;

use super::{
    is_last_letter,
    outbound::is_far,
    shell::{Invocation, Word},
    verb, written,
};
use crate::domain::guardrails::Reason;

/// The shapes that services give to their keys, so that they are easy to find.
static KEY: LazyLock<Regex> = LazyLock::new(|| {
    let shapes = [
        r"sk-[\w-]{20,}",
        r"[sr]k_live_\w{16,}",
        r"gh[opsur]_\w{30,}",
        r"github_pat_\w{22,}",
        r"glpat-[\w-]{20,}",
        r"npm_\w{30,}",
        r"hf_\w{30,}",
        r"xox[abeoprs]-[\w-]{10,}",
        r"A[KS]IA[0-9A-Z]{16}",
        r"AIza[\w-]{35}",
        r"eyJ[\w-]{10,}\.eyJ[\w-]{10,}",
    ];
    let pattern = format!(r"(?-u)\b(?:{})|-----BEGIN [A-Z ]*PRIVATE KEY", shapes.join("|"));
    Regex::new(&pattern).expect("it is a valid pattern")
});

/// Programs that show what is in a file, or take it somewhere else.
const SHOW: &str = "cat tac nl less more head tail bat batcat cut sort uniq paste od xxd hexdump strings base64 base32 \
                    diff cmp comm fold column rev tar zip 7z gzip openssl";
/// The same, but only of what they are told to look for.
const SHOW_WHAT_MATCHES: &str = "grep egrep fgrep rg ag ack sed awk gawk mawk jq yq";
/// Programs that say nothing about what is inside.
const ONLY_NAME: &str = "ls tree stat test [ [[ find fd echo printf basename dirname realpath readlink file du wc which \
                         chmod export";

pub fn without_keys(text: &str) -> Cow<'_, str> {
    KEY.replace_all(text, "[…]")
}

pub fn of_reading(path: &str) -> Vec<Reason> {
    is_secret(path).then_some(Reason::ReadsASecret).into_iter().collect()
}

pub fn of_changing(file: &str) -> Vec<Reason> {
    is_secret(file).then_some(Reason::WritesASecret).into_iter().collect()
}

pub fn has_key(text: &str) -> bool {
    KEY.is_match(text)
}

pub fn of_sending(text: &str) -> Vec<Reason> {
    has_key(text).then_some(Reason::SendsASecret).into_iter().collect()
}

pub fn of_running(line: &[Invocation]) -> Vec<Reason> {
    line.iter().filter_map(|one| of_one(&without_exclusions(one))).collect()
}

/// The same program, without the names of what it has to leave out.
fn without_exclusions(one: &Invocation) -> Invocation {
    let is_zip = one.program == "zip";
    let mut is_next = false;
    let is_kept = |word: &&Word| {
        let is_option = word.text.starts_with("--exclude") || is_zip && word.text == "-x";
        let is_left_out = is_option || is_next && !word.text.starts_with('-');
        is_next = is_option && !word.text.contains('=') || is_zip && is_left_out;
        !is_left_out
    };
    Invocation { args: one.args.iter().filter(is_kept).cloned().collect(), ..one.clone() }
}

fn of_one(one: &Invocation) -> Option<Reason> {
    let is_among = |programs: &str| programs.split(' ').any(|program| program == one.program);
    if sends(one) {
        return Some(Reason::SendsASecret);
    }
    let writes = written(one).into_iter().any(leads_to_one);
    let searches = is_among(SHOW_WHAT_MATCHES)
        || one.program == "git" && ["blame", "cat-file", "diff", "grep", "log", "show"].contains(&verb(one));
    let files: Vec<&Word> = match one.program.as_str() {
        "cp" | "mv" | "ln" | "install" => {
            // In a folder it keeps its name, and it is still known for what it is.
            let to = one.operands().last().map_or("", |word| word.text.as_str());
            let is_kept = writes || to.ends_with(['/', '.']);
            let files = one.operands().filter(|_| !is_kept).collect();
            if is_kept && one.operands().any(|word| leads_to_one(&word.text)) {
                return Some(Reason::WritesASecret);
            }
            files
        }
        "git" if searches => searched(one),
        _ if writes => Vec::new(),
        // It makes keys and uses them, and shows nothing of them then.
        "openssl" if one.args.iter().any(|word| ["-out", "-keyout"].contains(&word.text.as_str())) => Vec::new(),
        _ if is_among(SHOW) => one.operands().collect(),
        _ if searches => searched(one),
        _ => Vec::new(),
    };
    if files.into_iter().chain(&one.reads).any(|word| leads_to_one(&word.text)) {
        return Some(Reason::ReadsASecret);
    }
    if writes {
        return Some(Reason::WritesASecret);
    }
    let says_little = is_among(ONLY_NAME)
        || one.program == "git" && ["check-ignore", "ls-files", "status", "rm"].contains(&verb(one));
    // Whatever else a search is given is what it looks for.
    let may_be_file = |word: &Word| !searches || one.program != "git" && word.text.starts_with('-');
    let mentions = one.args.iter().any(|word| names_one(&word.text) && may_be_file(word));
    let in_code = one.code().or(one.input.as_ref()).is_some_and(|code| one.is_interpreter() && quotes_one(&code.text));
    (!says_little && (mentions || in_code)).then_some(Reason::NamesASecret)
}

/// The files among the words of a search: neither what it looks for, nor the
/// number that goes with `-A`.
fn searched(one: &Invocation) -> Vec<&Word> {
    let is_git = one.program == "git";
    // Without the changes, it tells only who made them and when.
    if is_git && verb(one) == "log" && !one.has("cpuLU", &["cc", "patch", "patch-with-stat", "unified"]) {
        return Vec::new();
    }
    // It takes what to look for only from an option, if at all.
    let is_history = is_git && verb(one) != "grep";
    let (pattern, other) = match one.program.as_str() {
        "sed" | "awk" | "gawk" | "mawk" | "jq" | "yq" => ("e", ""),
        _ if is_history => ("", "GS"),
        _ => ("e", "ABCmt"),
    };
    let takes = |option: &str, letters: &str| letters.chars().any(|letter| is_last_letter(option, letter));
    let mut words = one.args.iter().skip_while(|word| is_git && word.text != verb(one)).skip(is_git.into());
    let (mut files, mut kinds, mut is_told) = (Vec::new(), Vec::new(), is_history);
    while let Some(word) = words.next() {
        match word.text.as_str() {
            option if takes(option, pattern) => is_told = words.next().is_some(),
            option if takes(option, other) => drop(words.next()),
            "--grep" => drop(words.next()),
            "-g" | "--glob" => kinds.extend(words.next().filter(|kind| !kind.text.starts_with('!'))),
            // Only their names are shown.
            "--files" => return Vec::new(),
            option if option.starts_with('-') => {}
            _ => files.push(word),
        }
    }
    files.into_iter().skip(usize::from(!is_told)).chain(kinds).collect()
}

/// Whether the program would take a key, or a file with keys, out of here.
fn sends(one: &Invocation) -> bool {
    let is_uploaded = |word: &Word| {
        let file = word.text.split_once('@').filter(|(before, _)| before.is_empty() || before.ends_with('='));
        file.is_some_and(|(_, file)| names_one(file))
    };
    match one.program.as_str() {
        "curl" | "wget" | "http" | "https" | "xh" => {
            let after = |option: &[&str]| {
                one.args.windows(2).any(|pair| option.contains(&pair[0].text.as_str()) && names_one(&pair[1].text))
            };
            let in_address = one.operands().any(|word| word.text.contains("://") && has_key(&word.text));
            in_address
                || is_far(one)
                    && (one.args.iter().any(is_uploaded)
                        || after(&["-T", "--upload-file"])
                        || one.args.iter().any(|word| word.text.strip_prefix("--post-file=").is_some_and(names_one)))
        }
        "scp" | "rsync" => {
            let mut names = one.args.iter().map(|word| word.text.as_str());
            let mut files = Vec::new();
            while let Some(name) = names.next() {
                match name {
                    "-i" | "-e" | "-o" | "-F" => drop(names.next()),
                    _ => files.push(name),
                }
            }
            files.pop().is_some_and(|to| to.contains(':')) && files.into_iter().any(names_one)
        }
        _ => false,
    }
}

/// Whether a word leads to a file with secrets: `.env`, `@.env`, `if=.env`,
/// `HEAD:.env`, `*.pem`. With a space in it, it may as well be a sentence.
fn names_one(word: &str) -> bool {
    !word.contains(char::is_whitespace) && leads_to_one(word)
}

/// The same, for what is a file for sure.
fn leads_to_one(word: &str) -> bool {
    !word.contains("://")
        && word.split(['=', ',', ':', '@']).any(|part| {
            is_secret(&part.replace(['*', '?', '{', '}'], ""))
                || part.contains('*') && is_secret(&part.replace('*', "x"))
        })
}

/// The same, for what is between quotes in a piece of code.
fn quotes_one(code: &str) -> bool {
    code.split(['\'', '"', '`']).skip(1).step_by(2).any(names_one)
}
