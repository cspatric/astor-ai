//! Names from code, taken apart into words that can be said out loud.

use regex::Captures;

/// Anything that may be a file, a folder, a route, or a domain. What comes
/// before it is captured too, since it can only start where a word does.
pub const PATH: &str = r#"(^|[\s("'`\[=:@])((?:(?:\.{0,2}/|~/)?\.?|[@$])[\w{}*-]+(?:(?:/[:.]?|\.)[\w{}*-]+)*/?)"#;

/// Anything made of several words, as in `userId` or `USER_ID`.
pub const NAME: &str = r"\w*(?:_|\p{Ll}\p{Lu})\w*";

/// Leaves out the user and the password.
pub const ADDRESS: &str = r"\b[a-z]+://(?:[^\s/?#@]*@)?(?:www\.)?([^\s/?#)]+)([^\s)]*)";

/// The line and the column after the name of a file, as in "main.rs:42:10".
pub const POSITION: &str = r"(\p{L}+):(\d+):(\d+)\b";

/// As in "127.0.0.1:8080" and "10.0.0.0/8".
pub const NETWORK: &str = r"\b(\d+(?:\.\d+){3})([:/])(\d+)\b";

/// A commit, an identifier, or a color, as in "1f945da" and "#ff6600".
pub const HASH: &str =
    r"\b([0-9a-f]{7})[0-9a-f]*(?:(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})?\b|#([0-9A-Fa-f]{6}|[0-9A-Fa-f]{3})\b";

pub const HEXADECIMAL: &str = r"\b0[xX]([0-9A-Fa-f]+)\b";

/// As in "k8s" and "e2e", where the last letter is not a unit.
pub const SHORTENED: &str = r"\b([A-Za-z])(\d+)([A-Za-z])\b";

/// As in "2026-12-28T14:05:33.120Z": the date, the time, its seconds, and the
/// "Z". Any other zone is left out, since the time is already the local one.
pub const TIMESTAMP: &str =
    r"\b(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2})(?:(:\d{2})(?:[.,]\d+)?(?:[-+]\d{2}:?\d{2})?)?(Z)?\b";

/// As in "1h30m" and "2m3.5s".
pub const DURATION: &str = r"\b(?:(\d+h)?(\d+m(?:in)?)(\d+(?:\.\d+)?s)|(\d+h)(\d+m(?:in)?))\b";

/// Says "src/main.rs" with the names that a language gives to "/" and ".".
/// Whatever is not a path, such as "10/12" or "1.5GB", stays as it is.
pub fn path(found: &Captures<'_>, slash: &str, dot: &str) -> String {
    let written = &found[2];
    if !is_path(written) {
        return found[0].to_owned();
    }
    let mut parts: Vec<&str> = written
        .trim_start_matches(['@', '$'])
        .split('/')
        .filter(|part| !matches!(*part, "" | "." | ".." | "~"))
        .collect();
    // Nobody reads all of a long one, and the listener has it on the screen.
    if parts.len() > 4 {
        parts.drain(..parts.len() - 2);
    }
    // Two words are more often a pair, as in "and/or", than two folders.
    let pair = parts.len() == 2 && !written.contains('.') && !written.starts_with(['/', '~']);
    let slash = if pair { " ".to_owned() } else { format!(" {slash} ") };
    let said = parts.iter().map(|part| dotted(part, dot)).collect::<Vec<_>>().join(&slash);
    let said = said.replace(['{', '}', '*', ':'], "");
    format!("{}{}", &found[1], said.trim())
}

/// The dot of a number, as in "qwen2.5.gguf", is left for later.
fn dotted(part: &str, dot: &str) -> String {
    let mut said = String::new();
    for (at, piece) in part.split('.').enumerate() {
        let number = said.ends_with(|c: char| c.is_ascii_digit()) && piece.starts_with(|c: char| c.is_ascii_digit());
        match at {
            0 => {}
            _ if number => said.push('.'),
            _ => said.extend([" ", dot, " "]),
        }
        said.push_str(piece);
    }
    said
}

fn is_path(written: &str) -> bool {
    let bare = written.trim_start_matches(['.', '~', '/', '@', '$']);
    if bare.len() == written.len() && !bare.contains(['/', '.']) {
        return false;
    }
    let has_word = |part: &str| part.chars().filter(|c| c.is_alphabetic()).count() > 1;
    if bare.starts_with(|c: char| c.is_ascii_digit()) {
        // "404.html", but neither "1.5GB" nor "2.5x".
        let ending = bare.rsplit('.').next().unwrap_or_default();
        return bare.contains('.') && has_word(ending) && ending.chars().all(char::is_alphabetic);
    }
    // A single letter is enough in ".c".
    written.strip_prefix('.') == Some(bare) || bare.split(['/', '.']).any(has_word)
}

/// Seven digits are enough to know a [`HASH`], as in Git. Without any letter it
/// is an amount, or the number of an issue.
pub fn hash(found: &Captures<'_>, say: fn(&str) -> String) -> String {
    let written = &found[0];
    let color = found.get(2);
    if !written.contains(char::is_alphabetic) || color.is_none() && !written.contains(char::is_numeric) {
        return written.to_owned();
    }
    say(color.or(found.get(1)).map_or(written, |digits| digits.as_str()))
}

/// The parts of a [`DURATION`], such as "1h" and "30m".
pub fn parts<'t>(found: &Captures<'t>) -> Vec<&'t str> {
    found.iter().skip(1).flatten().map(|part| part.as_str()).collect()
}

/// Only the domain is said.
pub fn address(found: &Captures<'_>) -> String {
    let rest = &found[2];
    let end = rest.trim_end_matches(['.', ',', ';', ':', '!', '?']).len();
    format!("{}{}", &found[1], &rest[end..])
}

/// Says `getUserName` as "get User Name", and `MAX_RETRIES` as "MAX retries".
pub fn name(found: &Captures<'_>) -> String {
    let mut words = vec![String::new()];
    let mut last = ' ';
    for letter in found[0].chars() {
        if letter == '_' || (letter.is_uppercase() && last.is_lowercase()) {
            words.push(String::new());
        }
        if letter != '_' {
            words.last_mut().expect("it starts with one").push(letter);
        }
        last = letter;
    }
    // Long words in capitals would be spelled out as if they were initials.
    let shouted = |word: &str| word.len() > 4 && word.chars().all(char::is_uppercase);
    let words = words.into_iter().filter(|word| !word.is_empty());
    words.map(|word| if shouted(&word) { word.to_lowercase() } else { word }).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::{Rules, Say};

    #[test]
    fn names_from_code_become_words() {
        let rules = Rules::new([
            (ADDRESS, (|c, _| address(c)) as Say),
            (PATH, |c, _| path(c, "slash", "dot")),
            (NAME, |c, _| name(c)),
        ]);
        for (written, said) in [
            ("Open src/main.rs.", "Open src slash main dot rs."),
            ("In ./web/src/App.tsx, line", "In web slash src slash App dot tsx, line"),
            ("/home/ana/code/app/src/lib/user_id.py", "lib slash user id dot py"),
            ("GET /v1/chats/{id}/messages", "GET v1 slash chats slash id slash messages"),
            ("(see .env and ~/notes)", "(see dot env and notes)"),
            ("~/.config/app.toml, $HOME/.cache/", "dot config slash app dot toml, HOME slash dot cache"),
            ("ana@example.com", "ana@example dot com"),
            ("all *.ts in src/", "all dot ts in src"),
            ("Node.js or @scope/pkg", "Node dot js or scope pkg"),
            ("and/or, client/server", "and or, client server"),
            ("404.html, 0001_init.sql", "404 dot html, 0001 init dot sql"),
            ("See https://www.example.com/a/b?c=1. Then", "See example dot com. Then"),
            ("http://localhost:3000/docs", "localhost:3000"),
            ("postgres://ana:secret@localhost:5432/app", "localhost:5432"),
            ("https://example.com?from=a@b.com", "example dot com"),
            ("a .c file, models/qwen2.5-7b.gguf", "a dot c file, models slash qwen2.5-7b dot gguf"),
            ("getUserName, __init__, DATABASE_URL", "get User Name, init, database URL"),
            ("GitHub, macOS, SQLite", "Git Hub, mac OS, SQLite"),
        ] {
            assert_eq!(rules.apply(written), said, "{written}");
        }
        for same in ["10/12, 1.5GB, 2.5x, v2.1, 19.2.4", "In the U.S. it is a.m. there.", "It's well-known, etc."] {
            assert_eq!(rules.apply(same), same);
        }
    }
}
