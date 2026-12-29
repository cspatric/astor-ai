//! What a command line would run, found out without running it.
//!
//! It is not a shell. It knows enough of the language to tell which programs a
//! line starts, what each one is given, and where what it prints goes. Somebody
//! who wants to hide a program from it can: it is there for what models write.

use std::{collections::BTreeMap, mem, ops::Range};

/// Commands within commands within commands: beyond this, nobody means well.
const DEEPEST: usize = 8;
/// How many letters may come from names. Without an end, a few that are made of
/// each other would fill the memory.
const MOST_FROM_NAMES: usize = 256 * 1024;

/// Words that come before or after a command and are not one.
const GRAMMAR: [&str; 14] =
    ["if", "then", "elif", "else", "fi", "while", "until", "do", "done", "esac", "coproc", "!", "{", "}"];

const SHELLS: [&str; 8] = ["sh", "bash", "dash", "zsh", "ksh", "ash", "fish", "rbash"];

/// Programs that are given code, and the letters of the options that take it.
const INTERPRETERS: [(&str, &str); 8] = [
    ("python", "c"),
    ("pypy", "c"),
    ("node", "ep"),
    ("nodejs", "ep"),
    ("bun", "ep"),
    ("perl", "eE"),
    ("ruby", "e"),
    ("php", "r"),
];

/// Programs that start another one: the options of theirs that take a value, and
/// how many words come before the other program.
const LAUNCHERS: [(&str, &[&str], usize); 23] = [
    ("builtin", &[], 0),
    ("bunx", &["-p", "--package"], 0),
    ("busybox", &[], 0),
    ("command", &[], 0),
    ("doas", &["-u", "-C"], 0),
    ("env", &["-u", "-C", "--unset", "--chdir"], 0),
    ("exec", &["-a"], 0),
    ("flock", &["-w", "-E"], 1),
    ("ionice", &["-c", "-n", "-p"], 0),
    ("nice", &["-n"], 0),
    ("nohup", &[], 0),
    ("npx", &["-p", "--package"], 0),
    ("pkexec", &["--user"], 0),
    ("run0", &[], 0),
    ("setsid", &[], 0),
    ("stdbuf", &["-i", "-o", "-e"], 0),
    ("sudo", &["-u", "-g", "-h", "-p", "-C", "-D", "-R", "-r", "-t", "-T", "-U"], 0),
    ("systemd-run", &["-p", "-u"], 0),
    ("time", &["-f", "-o"], 0),
    ("timeout", &["-s", "-k"], 1),
    ("unbuffer", &[], 0),
    ("watch", &["-n"], 0),
    ("xargs", &["-I", "-n", "-P", "-L", "-d", "-s", "-a", "-E"], 0),
];

/// Something given to a program.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    /// The programs whose output is a part of it, by their place in the line.
    pub made_by: Vec<usize>,
}

/// A program, along with everything that the line says about it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// Its name, without the folder.
    pub program: String,
    /// Set when the name itself is the output of others.
    pub named_by: Vec<usize>,
    pub args: Vec<Word>,
    pub reads: Vec<Word>,
    pub writes: Vec<Word>,
    /// The text that the line itself gives it to read.
    pub input: Option<Word>,
    /// The one before it in a pipe.
    pub fed_by: Option<usize>,
}

impl Invocation {
    /// What is not an option.
    pub fn operands(&self) -> impl DoubleEndedIterator<Item = &Word> {
        self.args.iter().filter(|word| !word.text.starts_with('-') || word.text == "-")
    }

    /// Whether it has any of these options, which are single letters or words.
    pub fn has(&self, letters: &str, names: &[&str]) -> bool {
        self.args.iter().take_while(|word| word.text != "--").any(|word| match word.text.strip_prefix("--") {
            Some(long) => names.contains(&long.split('=').next().unwrap_or_default()),
            None => is_option_among(&word.text, letters),
        })
    }

    pub fn is_shell(&self) -> bool {
        SHELLS.contains(&self.program.as_str())
    }

    pub fn is_interpreter(&self) -> bool {
        self.is_shell() || self.code_options().is_some()
    }

    /// The code in `bash -c CODE` and the like.
    pub fn code(&self) -> Option<&Word> {
        let letters = if self.is_shell() { "c" } else { self.code_options()? };
        let is_option =
            |word: &Word| is_option_among(&word.text, letters) || ["--eval", "--print"].contains(&word.text.as_str());
        self.args.iter().skip_while(|word| !is_option(word)).nth(1)
    }

    /// Whether it takes what it reads for code, and not for data.
    pub fn runs_its_input(&self) -> bool {
        let is_input = |word: &Word| ["-", "/dev/stdin"].contains(&word.text.as_str());
        let is_module = |word: &Word| word.text == "-m";
        self.is_interpreter()
            && self.code().is_none()
            && (self.is_shell() && self.has("s", &[]) || self.operands().all(is_input))
            && !self.args.iter().any(is_module)
    }

    fn code_options(&self) -> Option<&'static str> {
        let name = self.program.trim_end_matches(|sign: char| sign.is_ascii_digit() || sign == '.');
        INTERPRETERS.iter().find(|(program, _)| *program == name).map(|(_, letters)| *letters)
    }

    /// The program that it starts, with what it is given.
    fn launched(&self, before: &[Self]) -> Option<Vec<Word>> {
        if self.program == "find" {
            let start = self.args.iter().position(|word| word.text.starts_with("-exec") || word.text == "-ok")?;
            let rest = self.args[start + 1..].iter();
            let command = rest.take_while(|word| !matches!(word.text.as_str(), ";" | "+")).cloned().collect();
            return Some(fill(command, self.sought()));
        }
        if self.code_options() == Some("c") {
            let module = self.args.iter().position(|word| word.text == "-m")?;
            return Some(self.args[module + 1..].to_vec());
        }
        let (_, with_value, own) = LAUNCHERS.iter().find(|(name, ..)| *name == self.program)?;
        if self.program == "command" && self.has("vV", &[]) {
            return None;
        }
        let (mut at, mut own) = (0, *own);
        while let Some(word) = self.args.get(at) {
            let is_option = word.text.starts_with('-') || assignment(word).is_some();
            match () {
                () if with_value.contains(&word.text.as_str()) => at += 1,
                () if is_option => {}
                () if own > 0 => own -= 1,
                () => break,
            }
            at += 1;
        }
        let command = self.args.get(at..)?.to_vec();
        let source = self.fed_by.filter(|_| self.program == "xargs").and_then(|at| before.get(at));
        Some(match source {
            Some(source) if source.program == "find" => fill(command, source.sought()),
            Some(source) if ["echo", "printf", "ls"].contains(&source.program.as_str()) => {
                fill(command, source.operands().cloned().collect())
            }
            _ => command,
        })
    }

    /// The names that `find` looks for.
    fn sought(&self) -> Vec<Word> {
        let names = self.args.windows(2).filter(|pair| ["-name", "-iname", "-path"].contains(&pair[0].text.as_str()));
        names.map(|pair| pair[1].clone()).collect()
    }
}

/// `-rf` has both of its letters, and `-name` is not one of them.
fn is_option_among(word: &str, letters: &str) -> bool {
    word.strip_prefix('-').is_some_and(|options| {
        options.chars().take_while(char::is_ascii_alphabetic).any(|letter| letters.contains(letter))
    })
}

/// Puts names where a command expects the files that others find.
fn fill(command: Vec<Word>, names: Vec<Word>) -> Vec<Word> {
    if names.is_empty() || command.is_empty() {
        return command;
    }
    let mut filled: Vec<Word> = command.into_iter().filter(|word| word.text != "{}").collect();
    filled.extend(names);
    filled
}

/// `NAME=value`, which gives a name to something and is not a command.
fn assignment(word: &Word) -> Option<(&str, &str)> {
    let (name, value) = word.text.split_once('=')?;
    let is_name = name.starts_with(|sign: char| sign.is_ascii_alphabetic() || sign == '_')
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    is_name.then_some((name, value))
}

/// The programs that a command line would start, those of the scripts inside it
/// included, in the order in which they are found.
pub fn read(line: &str) -> Vec<Invocation> {
    let mut found = Found::default();
    Reader { rest: line, depth: 0, found: &mut found, documents: Vec::new() }.commands(None, None);
    found.invocations
}

#[derive(Default)]
struct Found {
    invocations: Vec<Invocation>,
    variables: BTreeMap<String, String>,
    /// How many letters have come from the variables.
    from_names: usize,
}

struct Reader<'text, 'found> {
    rest: &'text str,
    depth: usize,
    found: &'found mut Found,
    /// The texts that begin where this line ends.
    documents: Vec<Document>,
}

/// `<<END`.
struct Document {
    end: String,
    is_indented: bool,
}

impl Document {
    /// Takes the text out of what comes after the line that asked for it.
    fn split<'text>(&self, after: &'text str) -> (&'text str, &'text str) {
        let mut length = 0;
        for line in after.split_inclusive('\n') {
            let plain = line.trim_end_matches(['\n', '\r']);
            let plain = if self.is_indented { plain.trim_start_matches('\t') } else { plain };
            if plain == self.end {
                return (&after[..length], &after[length + line.len()..]);
            }
            length += line.len();
        }
        (after, "")
    }
}

/// A command that has not ended yet.
#[derive(Default)]
struct Draft {
    words: Vec<Word>,
    word: Option<Word>,
    place: Place,
    parts: Invocation,
}

/// What the next word is for.
#[derive(Default)]
enum Place {
    #[default]
    Argument,
    Read,
    Write,
    Input,
}

impl Draft {
    fn end_word(&mut self) {
        let Some(word) = self.word.take() else { return };
        match mem::take(&mut self.place) {
            Place::Argument => self.words.push(word),
            Place::Read => self.parts.reads.push(word),
            Place::Write => self.parts.writes.push(word),
            Place::Input => self.parts.input = Some(word),
        }
    }

    /// Without quotes around it, what a name stands for may be many words, or none.
    fn add(&mut self, value: Word) {
        for (at, piece) in value.text.split(char::is_whitespace).enumerate() {
            if at > 0 {
                self.end_word();
            }
            if !piece.is_empty() {
                self.word.get_or_insert_default().text.push_str(piece);
            }
        }
        if !value.made_by.is_empty() {
            self.word.get_or_insert_default().made_by.extend(value.made_by);
        }
    }

    fn redirect(&mut self, place: Place) {
        // The digit in `2>` says which output it is about.
        if self.word.as_ref().is_some_and(|word| word.text.bytes().all(|byte| byte.is_ascii_digit())) {
            self.word = None;
        }
        self.end_word();
        self.place = place;
    }
}

impl Reader<'_, '_> {
    fn next(&mut self) -> Option<char> {
        let sign = self.rest.chars().next()?;
        self.rest = &self.rest[sign.len_utf8()..];
        Some(sign)
    }

    fn take(&mut self, expected: &str) -> bool {
        let rest = self.rest.strip_prefix(expected);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    /// Everything before `end`, which is taken too.
    fn until(&mut self, end: &str) -> &str {
        let (text, rest) = self.rest.split_once(end).unwrap_or((self.rest, ""));
        self.rest = rest;
        text
    }

    fn within<T>(&mut self, text: &str, read: impl FnOnce(&mut Reader) -> T) -> T {
        read(&mut Reader { rest: text, depth: self.depth + 1, found: self.found, documents: Vec::new() })
    }

    /// Goes as far as `end`, and tells which programs there were. The first one may
    /// read from another that came before.
    fn commands(&mut self, end: Option<char>, fed_by: Option<usize>) -> Range<usize> {
        let first = self.found.invocations.len();
        let mut draft = Draft::default();
        draft.parts.fed_by = fed_by;
        if self.depth > DEEPEST {
            self.rest = "";
        }
        while let Some(sign) = self.next() {
            match sign {
                _ if Some(sign) == end => break,
                ' ' | '\t' | '\r' => draft.end_word(),
                '\n' => {
                    // After a pipe, a command may begin in the next line.
                    let is_new = draft.words.is_empty() && draft.word.is_none();
                    let fed_by = draft.parts.fed_by.filter(|_| is_new);
                    self.finish(&mut draft);
                    draft.parts.fed_by = fed_by;
                    for document in mem::take(&mut self.documents) {
                        self.rest = document.split(self.rest).1;
                    }
                }
                '|' => {
                    let is_pipe = !self.take("|");
                    self.take("&");
                    self.finish(&mut draft);
                    draft.parts.fed_by = self.found.invocations.len().checked_sub(1).filter(|_| is_pipe);
                }
                '&' if self.rest.starts_with('>') => draft.end_word(),
                ';' | '&' | ')' => self.finish(&mut draft),
                '(' if self.take("(") => {
                    self.until("))");
                }
                '(' if self.take(")") => draft = Draft::default(),
                '(' => {
                    self.depth += 1;
                    self.commands(Some(')'), draft.parts.fed_by);
                    self.depth -= 1;
                }
                '<' | '>' if self.take("(") => {
                    let made_by = self.nested(')');
                    draft.word.get_or_insert_default().made_by.extend(made_by);
                }
                '>' => {
                    let _ = self.take(">") || self.take("|");
                    let place = if self.is_descriptor() { None } else { Some(Place::Write) };
                    draft.redirect(place.unwrap_or_default());
                }
                '<' if self.take("<<") => draft.redirect(Place::Input),
                '<' if self.take("<") => {
                    draft.redirect(Place::Argument);
                    draft.parts.input = Some(self.document());
                }
                '<' => {
                    self.take(">");
                    let place = if self.is_descriptor() { None } else { Some(Place::Read) };
                    draft.redirect(place.unwrap_or_default());
                }
                '\\' if self.take("\n") => {}
                '#' if draft.word.is_none() => {
                    let end = self.rest.find('\n').unwrap_or(self.rest.len());
                    self.rest = &self.rest[end..];
                }
                // In `A=$B`, all that B stands for goes into A.
                '$' if !self.rest.starts_with(['(', '\'', '"'])
                    && draft.word.as_ref().and_then(assignment).is_none() =>
                {
                    let mut value = Word::default();
                    self.expansion(&mut value);
                    draft.add(value);
                }
                _ => self.part(sign, draft.word.get_or_insert_default()),
            }
        }
        self.finish(&mut draft);
        first..self.found.invocations.len()
    }

    /// `&1` and `&-`, after a redirection: another output of the same program.
    fn is_descriptor(&mut self) -> bool {
        let Some(rest) = self.rest.strip_prefix('&') else { return false };
        self.rest = rest.trim_start_matches(|sign: char| sign.is_ascii_digit() || sign == '-');
        self.rest.len() < rest.len()
    }

    /// The programs whose output takes the place of the text up to `end`.
    fn nested(&mut self, end: char) -> Range<usize> {
        self.depth += 1;
        let made_by = self.commands(Some(end), None);
        self.depth -= 1;
        made_by
    }

    fn part(&mut self, sign: char, word: &mut Word) {
        match sign {
            '\'' => {
                let text = self.until("'");
                word.text.push_str(text);
            }
            '"' => self.quoted(Some('"'), word),
            '\\' => word.text.extend(self.next()),
            '$' if self.take("'") => self.escaped(word),
            '$' if self.rest.starts_with('"') => {}
            '$' => self.expansion(word),
            '`' => word.made_by.extend(self.nested('`')),
            _ => word.text.push(sign),
        }
    }

    /// `$'...'`, the only text between single quotes that may have one in it.
    fn escaped(&mut self, word: &mut Word) {
        while let Some(sign) = self.next() {
            match sign {
                '\'' => break,
                '\\' if self.rest.starts_with(['\'', '\\']) => word.text.extend(self.next()),
                _ => word.text.push(sign),
            }
        }
    }

    fn quoted(&mut self, end: Option<char>, word: &mut Word) {
        while let Some(sign) = self.next() {
            match sign {
                _ if Some(sign) == end => break,
                '\\' if self.rest.starts_with(['"', '\\', '$', '`']) => word.text.extend(self.next()),
                '\\' if self.take("\n") => {}
                '$' => self.expansion(word),
                '`' => word.made_by.extend(self.nested('`')),
                _ => word.text.push(sign),
            }
        }
    }

    /// What comes after a `$`.
    fn expansion(&mut self, word: &mut Word) {
        if self.take("((") {
            self.until("))");
        } else if self.take("(") {
            word.made_by.extend(self.nested(')'));
        } else {
            let is_enclosed = self.take("{");
            let is_part = |sign: char| sign.is_ascii_alphanumeric() || sign == '_';
            let (name, rest) = self.rest.split_at(self.rest.find(|sign| !is_part(sign)).unwrap_or(self.rest.len()));
            self.rest = rest;
            if is_enclosed {
                // What stands for a value that is missing may start programs too.
                let mut other = Word::default();
                self.quoted(Some('}'), &mut other);
                word.made_by.extend(other.made_by);
            }
            let room = MOST_FROM_NAMES - self.found.from_names;
            match self.found.variables.get(name).filter(|value| value.len() <= room) {
                Some(value) => {
                    self.found.from_names += value.len();
                    word.text.push_str(value);
                }
                None => word.text.extend(["$", name]),
            }
        }
    }

    /// The text for a program that comes after the end of the line.
    fn document(&mut self) -> Word {
        let is_indented = self.take("-");
        self.rest = self.rest.trim_start_matches([' ', '\t']);
        let is_literal = self.rest.starts_with(['\'', '"', '\\']);
        let mut end = Word::default();
        while !self.rest.starts_with(|sign: char| sign.is_whitespace() || ";&|<>()".contains(sign)) {
            let Some(sign) = self.next() else { break };
            self.part(sign, &mut end);
        }
        let document = Document { end: end.text, is_indented };
        let mut after = self.rest.split_once('\n').unwrap_or_default().1;
        for earlier in &self.documents {
            after = earlier.split(after).1;
        }
        let (text, _) = document.split(after);
        self.documents.push(document);
        if is_literal {
            return Word { text: text.to_owned(), made_by: Vec::new() };
        }
        let mut word = Word::default();
        self.within(text, |reader| reader.quoted(None, &mut word));
        word
    }

    fn finish(&mut self, draft: &mut Draft) {
        let mut draft = mem::take(draft);
        draft.end_word();
        let mut start = 0;
        while let Some(word) = draft.words.get(start) {
            match word.text.as_str() {
                // Its name comes next.
                "function" => start += 1,
                text if GRAMMAR.contains(&text) => {}
                _ if self.name(word) => {}
                _ => break,
            }
            start += 1;
        }
        let words = draft.words.split_off(start.min(draft.words.len()));
        if !words.is_empty() || !draft.parts.writes.is_empty() || !draft.parts.reads.is_empty() {
            self.record(words, draft.parts);
        }
    }

    /// Remembers what a name stands for, if that is what the word is for.
    fn name(&mut self, word: &Word) -> bool {
        let named = assignment(word);
        if let Some((name, value)) = named {
            self.found.variables.insert(name.to_owned(), value.to_owned());
        }
        named.is_some()
    }

    /// Adds a program, and then those that it would start.
    fn record(&mut self, words: Vec<Word>, parts: Invocation) {
        let mut args = words.into_iter();
        let name = args.next().unwrap_or_default();
        let invocation = Invocation {
            program: name.text.rsplit('/').next().unwrap_or_default().to_owned(),
            named_by: name.made_by,
            args: args.collect(),
            ..parts.clone()
        };
        if ["export", "declare", "local", "readonly"].contains(&invocation.program.as_str()) {
            for word in &invocation.args {
                self.name(word);
            }
        }
        let script = if invocation.program == "eval" {
            Some(invocation.args.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" "))
        } else if invocation.is_shell() {
            let input = invocation.input.as_ref().filter(|_| invocation.runs_its_input());
            invocation.code().or(input).map(|word| word.text.clone())
        } else {
            None
        };
        let launched = invocation.launched(&self.found.invocations).filter(|words| !words.is_empty());
        self.found.invocations.push(invocation);
        if self.depth >= DEEPEST {
            return;
        }
        if let Some(script) = script {
            self.within(&script, |reader| reader.commands(None, None));
        }
        if let Some(words) = launched {
            self.depth += 1;
            self.record(words, parts);
            self.depth -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each program with its arguments, as if they had been written plainly.
    fn plain(line: &str) -> Vec<String> {
        let words = |one: &Invocation| {
            let args = one.args.iter().map(|word| word.text.clone());
            [one.program.clone()].into_iter().chain(args).collect::<Vec<_>>().join(" ")
        };
        read(line).iter().map(words).collect()
    }

    #[test]
    fn finds_every_program_of_a_line() {
        assert_eq!(
            plain("cd web && npm ci; npm test || echo 'it; failed'"),
            ["cd web", "npm ci", "npm test", "echo it; failed"]
        );
        assert_eq!(plain("ls -la # && rm -rf /\npwd"), ["ls -la", "pwd"]);
        assert_eq!(plain("a &\nb & c | d |& e"), ["a", "b", "c", "d", "e"]);
        assert_eq!(plain("(cd a; ls) && { b; }"), ["cd a", "ls", "b"]);
        assert_eq!(plain("if [ -f x ]; then a; else b; fi"), ["[ -f x ]", "a", "b"]);
        assert_eq!(plain("for f in *.py; do wc -l \"$f\"; done"), ["for f in *.py", "wc -l $f"]);
        assert_eq!(plain("while true; do ! a; done"), ["true", "a"]);
        assert_eq!(plain("greet() { a; }; greet"), ["a", "greet"]);
        assert_eq!(plain("greet () { a; }; function other { b; }; function"), ["a", "b"]);
        assert_eq!(plain("  \n ; && "), Vec::<String>::new());
    }

    #[test]
    fn quotes_escapes_and_names_mean_what_they_do_in_a_shell() {
        assert_eq!(plain(r#"/usr/bin/s"ud"\o 'a b' "c \"d\"" e\ f"#), [r#"sudo a b c "d" e f"#, r#"a b c "d" e f"#]);
        assert_eq!(plain("F=.env; cat $F \"${F}.old\" '$F' $OTHER"), ["cat .env .env.old $F $OTHER"]);
        assert_eq!(plain("export DIR=/etc && rm -r ${DIR%/}/x"), ["export DIR=/etc", "rm -r /etc/x"]);
        assert_eq!(plain("NODE_ENV=test npm test"), ["npm test"]);
        assert_eq!(plain("a \\\n  b"), ["a b"]);
        assert_eq!(plain("echo $((1 + 2)) ç"), ["echo  ç"]);
        assert_eq!(plain("echo 'never closed; rm"), ["echo never closed; rm"]);
        assert_eq!(plain(r"echo $'it\'s\n\\' && a"), [r"echo it's\n\", "a"]);
    }

    #[test]
    fn a_name_without_quotes_stands_for_any_number_of_words() {
        assert_eq!(plain("X='a b  c'; $X d; \"$X\" d; e$X"), ["a b c d", "a b  c d", "ea b c"]);
        assert_eq!(plain("X=; $X a; X=' '; $X b"), ["a", "b"]);
        assert_eq!(plain("X='sudo -E'; $X a")[1..], ["a"]);
        assert_eq!(plain("X='a b'; Y=$X; c \"$Y\""), ["c a b"]);
    }

    #[test]
    fn names_made_of_others_do_not_fill_the_memory() {
        let line = format!("X=abcd; {} echo \"$X\"", "X=$X$X$X$X;".repeat(10));
        let length: usize = plain(&line).iter().map(String::len).sum();
        assert!(length < 1024 * 1024, "{length}");
    }

    #[test]
    fn knows_what_is_inside_of_other_commands() {
        assert_eq!(plain("echo \"$(whoami)\" `date`"), ["whoami", "date", "echo  "]);
        assert_eq!(plain("echo ${X:-$(whoami)} \"${Y:-`date`}\""), ["whoami", "date", "echo $X $Y"]);
        assert_eq!(plain("bash -lc 'cd a && b'"), ["bash -lc cd a && b", "cd a", "b"]);
        assert_eq!(plain("eval \"a b\" c")[1..], ["a b c"]);
        assert_eq!(plain("sudo -u ana X=1 rm -r a")[1..], ["rm -r a"]);
        assert_eq!(plain("timeout -k 5 10 nice -n 5 env A=1 b c").last().unwrap(), "b c");
        assert_eq!(plain("command -v sudo"), ["command -v sudo"]);
        assert_eq!(plain("python3 -m pip install x")[1..], ["pip install x"]);
        assert_eq!(plain("find . -name '*.env' -exec cat {} \\;")[1..], ["cat *.env"]);
        assert_eq!(plain("find . -type f -exec wc -l {} +")[1..], ["wc -l {}"]);
        assert_eq!(plain("find . -name .env | xargs -n 1 cat").last().unwrap(), "cat .env");
        assert_eq!(plain("git ls-files | xargs wc").last().unwrap(), "wc");
        assert_eq!(plain("npx -p a b c")[1..], ["b c"]);
    }

    #[test]
    fn a_text_given_to_a_program_is_only_a_script_for_a_shell() {
        let line = "cat <<EOF > notes.md && after\nsudo rm\n$(inside)\nEOF\nlast";
        assert_eq!(plain(line), ["inside", "cat", "after", "last"]);
        assert_eq!(plain("cat <<'EOF'\n$(sudo x)\nEOF"), ["cat"]);
        assert_eq!(plain("bash <<-'END'\n\ta b\n\tEND\nc"), ["bash", "a b", "c"]);
        assert_eq!(plain("cat <<A <<B\n1\nA\n2\nB\nc"), ["cat", "c"]);
        assert_eq!(plain("sh <<< 'a b'"), ["sh", "a b"]);
        assert_eq!(read("python3 - <<EOF\nimport os\nEOF")[0].input.as_ref().unwrap().text, "import os\n");
    }

    #[test]
    fn tells_where_things_come_from_and_where_they_go() {
        let line = read("curl x | tee a 2>/dev/null | sh -s -- b >> c 2>&1 < d");
        assert_eq!(line.iter().map(|one| one.fed_by).collect::<Vec<_>>(), [None, Some(0), Some(1)]);
        let texts = |words: &[Word]| words.iter().map(|word| word.text.clone()).collect::<Vec<_>>();
        assert_eq!((texts(&line[1].writes), texts(&line[1].args)), (vec!["/dev/null".into()], vec!["a".into()]));
        assert_eq!((texts(&line[2].writes), texts(&line[2].reads)), (vec!["c".into()], vec!["d".into()]));
        for line in ["a |\n\n # why\n b", "a | (b; c)", "a | { b; }", "a <<END |\ntext\nEND\nb"] {
            assert_eq!(read(line)[1].fed_by, Some(0), "{line}");
        }
        assert_eq!(read("a\nb")[1].fed_by, None);
        assert_eq!(texts(&read("make &> log")[0].writes), ["log"]);
        assert_eq!(texts(&read("> empty")[0].writes), ["empty"]);

        assert_eq!(read("bash <(curl x)")[1].args[0].made_by, [0]);
        assert_eq!(read("$(curl x)")[1].named_by, [0]);
        assert_eq!(read("bash -c \"$(curl x)\"")[1].code().unwrap().made_by, [0]);
    }

    #[test]
    fn tells_code_from_data() {
        let runs = |line: &str| read(line)[0].runs_its_input();
        assert!(["sh", "bash -s -- a", "python3 -", "python3", "node", "bash -x"].iter().all(|line| runs(line)));
        let data = ["python3 a.py", "python3 -c 'x'", "python3 -m json.tool", "node -e 'x'", "bash a.sh", "cat"];
        assert!(!data.iter().any(|line| runs(line)));
        assert_eq!(read("python3.12 -c 'x y' z")[0].code().unwrap().text, "x y");
        assert_eq!(read("node --eval 'x'")[0].code().unwrap().text, "x");
    }

    #[test]
    fn nothing_makes_it_go_on_forever() {
        let deep = format!("{}a{}", "$(".repeat(50_000), ")".repeat(50_000));
        assert!(read(&deep).len() < 20);
        assert!(read(&"bash -c '".repeat(100)).len() < 20);
        assert!(read(&format!("{}a", "sudo ".repeat(10_000))).len() < 20);
        for broken in
            ["<<", "<<'", "$", "${", "\\", "cat <<EOF", "((", "a <", ">&", "<(", "`", "\"$(", "find -exec", "é>ã"]
        {
            read(broken);
        }
    }
}
