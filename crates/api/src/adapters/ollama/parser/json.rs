//! Calls in JSON, which is how the Qwen3 models that are not only for code write
//! them: `{"name": "read_file", "arguments": {"path": "a.md"}}`.
//!
//! Each argument comes out while it is being written, because a file may take
//! minutes. No reader of JSON gives half of a text, and none forgives what the
//! smaller models do: they break lines inside of a text, and forget to escape its
//! quotes.

use serde_json::Value;

use super::{CALL, CALL_END, Form, LIST, MAX_NAME, Parser, Piece, State, Step, Vocabulary, could_become};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// Before the first argument.
    Head,
    /// Before an argument, or after the last one.
    Argument,
    /// In a text. A broken one had a quote that was not escaped, so the next quote
    /// may well be part of it too.
    Text { is_broken: bool },
    /// In a value of any other kind.
    Value,
    /// After the arguments.
    Tail { is_closed: bool },
    /// Not in the usual order: to be read once it is all there.
    Whole,
}

/// Why something was not found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Miss {
    /// The text ends before it is clear.
    Unclear,
    /// There is something else.
    Other,
}

impl<V: Vocabulary> Parser<V> {
    /// Whether the tag of the list, which is there in the text, has a call in it.
    pub(super) fn call_in_list(&mut self, at: usize, ended: bool) -> Step {
        match head(&self.buffer[at + LIST.len()..]) {
            Ok((name, _)) if self.vocabulary.is_tool(name) => {
                self.emit_text_until(at);
                self.drop_whitespace();
                self.buffer.drain(..LIST.len());
                (self.marked, self.listed, self.clean) = (true, true, false);
                self.on_to(Stage::Head)
            }
            Err(Miss::Unclear) if !ended => {
                self.emit_text_until(at);
                Step::NeedMore
            }
            _ => {
                self.emit_text_until(at + 1);
                Step::Continue
            }
        }
    }

    /// A call that began with the tag of the list also ends with it, right after a
    /// brace. From here on, that is the right tag.
    fn right_the_end(&mut self) {
        /// Without the last letter, which may not be here yet.
        const LIST_END: &str = "</tools";
        let mut from = 0;
        while let Some(at) = self.buffer[from..].find(LIST_END).map(|found| from + found) {
            let before = self.buffer[..at].trim_end();
            let before = if before.is_empty() { self.json.trim_end() } else { before };
            if before.ends_with('}') {
                self.buffer.replace_range(at..at + LIST_END.len(), CALL_END.trim_end_matches('>'));
            }
            from = at + 1;
        }
    }

    pub(super) fn in_json(&mut self, stage: Stage, ended: bool) -> Step {
        if self.listed {
            self.right_the_end();
        }
        match stage {
            Stage::Head => self.json_head(ended),
            Stage::Argument => self.json_argument(ended),
            Stage::Text { is_broken } => self.json_text(is_broken, ended),
            Stage::Value => self.json_value(),
            Stage::Tail { is_closed } => self.json_tail(is_closed, ended),
            Stage::Whole => self.json_whole(),
        }
    }

    /// The output ended here, with nothing after `rest`.
    pub(super) fn json_ended(&mut self, stage: Stage, rest: String) {
        self.clean = false;
        self.json.clear();
        match stage {
            Stage::Head | Stage::Whole => self.out.push(Piece::JsonCall(rest)),
            Stage::Argument => self.out.push(Piece::CallEnd { closed: false }),
            Stage::Text { .. } | Stage::Value => {
                self.param_text(rest);
                self.out.push(Piece::ParamEnd);
                self.out.push(Piece::CallEnd { closed: false });
            }
            Stage::Tail { .. } => {}
        }
    }

    fn json_head(&mut self, ended: bool) -> Step {
        let (name, length) = match head(&self.buffer) {
            Ok((name, rest)) => (name.to_owned(), self.buffer.len() - rest.len()),
            Err(Miss::Unclear) if !ended => return Step::NeedMore,
            Err(_) => return self.on_to(Stage::Whole),
        };
        self.take(length);
        self.start_call(name);
        self.on_to(Stage::Argument)
    }

    fn json_argument(&mut self, ended: bool) -> Step {
        let next = self.buffer.trim_start_matches(|letter: char| letter.is_whitespace() || letter == ',');
        self.take(self.buffer.len() - next.len());
        if self.buffer.is_empty() || (!ended && could_become(&self.buffer, &[CALL_END])) {
            return Step::NeedMore;
        }
        let is_last = self.buffer.starts_with('}');
        if is_last || self.buffer.starts_with(CALL_END) {
            self.take(usize::from(is_last));
            self.out.push(Piece::CallEnd { closed: true });
            return self.on_to(Stage::Tail { is_closed: false });
        }
        match argument(&self.buffer) {
            Ok((name, form, rest)) => {
                let (name, length) = (name.to_owned(), self.buffer.len() - rest.len());
                self.take(length);
                self.start_param(name, form);
                self.on_to(if form == Form::Text { Stage::Text { is_broken: false } } else { Stage::Value })
            }
            Err(Miss::Unclear) if !ended => Step::NeedMore,
            Err(_) => self.skip_to(&['"', '}', '<']),
        }
    }

    fn json_text(&mut self, mut is_broken: bool, ended: bool) -> Step {
        let (mut text, mut at) = (String::new(), 0);
        let next = loop {
            let special = self.buffer[at..].find(['"', '\\', '<']).map_or(self.buffer.len(), |found| at + found);
            text.push_str(&self.buffer[at..special]);
            at = special;
            let rest = &self.buffer[at..];
            let Some(letter) = rest.chars().next() else { break None };
            let read = match letter {
                '\\' => escaped(rest),
                '"' => match self.ends_text(&rest[1..], is_broken) {
                    Ok(()) => break Some(Stage::Argument),
                    Err(Miss::Unclear) if ended => break Some(Stage::Argument),
                    Err(Miss::Unclear) => Err(Miss::Unclear),
                    Err(Miss::Other) => {
                        is_broken = true;
                        Err(Miss::Other)
                    }
                },
                _ => match is_given_up(rest, ended) {
                    Ok(()) => break Some(Stage::Tail { is_closed: false }),
                    Err(miss) => Err(miss),
                },
            };
            match read {
                Ok((letter, length)) => {
                    text.push(letter);
                    at += length;
                }
                Err(Miss::Unclear) if !ended => break None,
                Err(_) => {
                    text.push(letter);
                    at += 1;
                }
            }
        };
        self.take(at);
        self.param_text(text);
        let Some(next) = next else {
            self.state = State::Json(Stage::Text { is_broken });
            return Step::NeedMore;
        };
        self.out.push(Piece::ParamEnd);
        if next == Stage::Argument {
            self.take(1);
        } else {
            // Where the text ended is anybody's guess.
            self.out.push(Piece::CallEnd { closed: false });
        }
        self.on_to(next)
    }

    /// Whether a quote is the end of a text, by what comes after it. In JSON as it
    /// should be, it always is.
    fn ends_text(&self, after: &str, is_broken: bool) -> Result<(), Miss> {
        let after = after.trim_start();
        if let Some(after) = after.strip_prefix(',') {
            let (name, ..) = argument(after)?;
            return if is_broken && !self.starts_new_param(name) { Err(Miss::Other) } else { Ok(()) };
        }
        let Some(after) = after.strip_prefix('}').map(str::trim_start) else { return past(after, CALL_END).map(drop) };
        if !is_broken && after.starts_with([',', '}']) {
            return Ok(());
        }
        past(after.strip_prefix('}').unwrap_or(after), CALL_END).map(drop)
    }

    fn json_value(&mut self) -> Step {
        let Some(length) = value_length(&self.buffer) else { return Step::NeedMore };
        let value = self.take(length);
        self.param_text(value.trim_end().to_owned());
        self.out.push(Piece::ParamEnd);
        self.on_to(Stage::Argument)
    }

    fn json_tail(&mut self, is_closed: bool, ended: bool) -> Step {
        self.take(self.buffer.len() - self.buffer.trim_start().len());
        if self.buffer.is_empty() || (!ended && could_become(&self.buffer, &[CALL_END])) {
            return Step::NeedMore;
        }
        if self.buffer.starts_with('}') {
            self.take(1);
            return self.on_to(Stage::Tail { is_closed: true });
        }
        let has_tag = self.buffer.starts_with(CALL_END);
        if !has_tag && !is_closed && !self.buffer.starts_with('{') {
            return self.skip_to(&['{', '}', '<']);
        }
        // What was forgiven along the way shows here.
        let json = std::mem::take(&mut self.json);
        self.clean &= has_tag && serde_json::from_str::<Value>(&json).is_ok();
        if has_tag {
            self.buffer.drain(..CALL_END.len());
        } else if self.buffer.starts_with('{') {
            // Another call, in the same tag.
            return self.on_to(Stage::Head);
        }
        self.state = State::Text;
        Step::Continue
    }

    fn json_whole(&mut self) -> Step {
        let Some(end) = self.buffer.find(CALL_END) else { return Step::NeedMore };
        let json = self.buffer[..end].trim().to_owned();
        self.buffer.drain(..end + CALL_END.len());
        self.json.clear();
        self.clean = false;
        self.out.push(Piece::JsonCall(json));
        self.state = State::Text;
        Step::Continue
    }

    /// All that is read of a call is kept, to see in the end whether it was right.
    fn take(&mut self, length: usize) -> String {
        let text: String = self.buffer.drain(..length).collect();
        self.json.push_str(&text);
        text
    }

    fn on_to(&mut self, stage: Stage) -> Step {
        self.state = State::Json(stage);
        Step::Continue
    }

    /// Leaves out what does not belong here, up to something that may.
    fn skip_to(&mut self, marks: &[char]) -> Step {
        let first = self.buffer.chars().next().map_or(0, char::len_utf8);
        self.take(self.buffer[first..].find(marks).map_or(self.buffer.len(), |at| first + at));
        Step::Continue
    }
}

/// Goes past a word.
pub(super) fn after<'a>(text: &'a str, word: &str) -> Result<&'a str, Miss> {
    let miss = if could_become(text, &[word]) { Miss::Unclear } else { Miss::Other };
    text.strip_prefix(word).ok_or(miss)
}

/// Goes past a word and the space before it.
pub(super) fn past<'a>(text: &'a str, word: &str) -> Result<&'a str, Miss> {
    after(text.trim_start(), word)
}

/// A name in quotes, and what comes after it.
fn name(text: &str) -> Result<(&str, &str), Miss> {
    let text = past(text, "\"")?;
    match text.split_once('"') {
        Some((name, rest)) if !name.is_empty() && name.len() < MAX_NAME => Ok((name, rest)),
        None if text.len() < MAX_NAME => Err(Miss::Unclear),
        _ => Err(Miss::Other),
    }
}

/// The start of a call, as these models are taught to write it.
fn head(text: &str) -> Result<(&str, &str), Miss> {
    let start = past(past(past(text, "{")?, "\"name\"")?, ":")?;
    let (name, rest) = name(start)?;
    Ok((name, past(past(past(past(rest, ",")?, "\"arguments\"")?, ":")?, "{")?))
}

/// The name of an argument and the form of its value, up to where that begins.
fn argument(text: &str) -> Result<(&str, Form, &str), Miss> {
    let (name, rest) = name(text)?;
    let value = past(rest, ":")?.trim_start();
    match value.strip_prefix('"') {
        Some(text) => Ok((name, Form::Text, text)),
        None if value.is_empty() => Err(Miss::Unclear),
        None => Ok((name, Form::Json, value)),
    }
}

/// Whether the call ends in the middle of a text: a file may have the same tag in
/// it, but then something else comes after it.
fn is_given_up(text: &str, ended: bool) -> Result<(), Miss> {
    match past(past(text, CALL_END)?, CALL) {
        Err(Miss::Unclear) if ended => Ok(()),
        looked => looked.map(drop),
    }
}

/// What a backslash and the letters after it stand for, with the length of all.
fn escaped(text: &str) -> Result<(char, usize), Miss> {
    let letter = match text[1..].chars().next().ok_or(Miss::Unclear)? {
        letter @ ('"' | '\\' | '/' | '\'') => letter,
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'u' => return by_number(text),
        // It should have been escaped as well, as in `\d`.
        _ => return Err(Miss::Other),
    };
    Ok((letter, 2))
}

/// `\u00e9`, or two of those for what does not fit in one.
fn by_number(text: &str) -> Result<(char, usize), Miss> {
    const LENGTH: usize = 6;
    let unit = |text: &str| {
        let digits = after(text, "\\u")?;
        let length = digits.bytes().take(4).take_while(u8::is_ascii_hexdigit).count();
        let miss = if length == digits.len() { Miss::Unclear } else { Miss::Other };
        u16::from_str_radix(&digits[..length], 16).ok().filter(|_| length == 4).ok_or(miss)
    };
    let first = unit(text)?;
    if !(0xD800..0xDC00).contains(&first) {
        return Ok((char::from_u32(first.into()).unwrap_or(char::REPLACEMENT_CHARACTER), LENGTH));
    }
    match unit(&text[LENGTH..]).map(|second| char::decode_utf16([first, second]).next()) {
        Ok(Some(Ok(letter))) => Ok((letter, 2 * LENGTH)),
        Err(Miss::Unclear) => Err(Miss::Unclear),
        _ => Ok((char::REPLACEMENT_CHARACTER, LENGTH)),
    }
}

/// How long a value that is not a text is, once there is something after it.
fn value_length(text: &str) -> Option<usize> {
    let (mut depth, mut in_text, mut is_escaped) = (0_u32, false, false);
    for (at, letter) in text.char_indices() {
        if in_text {
            in_text = is_escaped || letter != '"';
            is_escaped = !is_escaped && letter == '\\';
            continue;
        }
        match letter {
            ',' | '}' if depth == 0 => return Some(at),
            '<' if text[at..].starts_with(CALL_END) => return Some(at),
            '"' => in_text = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        super::{
            Syntax,
            tests::{call_with, parse_as},
        },
        *,
    };

    fn parse(input: &str) -> (Vec<Piece>, bool) {
        parse_as(Syntax::Json, input)
    }

    fn tagged(json: &str) -> String {
        format!("<tool_call>\n{json}\n</tool_call>")
    }

    fn write(content: &str) -> Vec<Piece> {
        call_with("write_file", &[("path", Form::Text, "a.md"), ("content", Form::Text, content)], true)
    }

    /// A call that writes a file, with the content just as the model gave it.
    fn written(content: &str) -> String {
        format!(r#"{{"name": "write_file", "arguments": {{"path": "a.md", "content": "{content}"}}}}"#)
    }

    #[test]
    fn a_call_with_text_around_it() {
        let input = format!(
            "I will read it.\n\n{}\nThere it is.",
            tagged(r#"{"name": "read_file", "arguments": {"path": "a.md", "limit": 3}}"#)
        );
        let mut expected = vec![Piece::Text("I will read it.".into())];
        expected.extend(call_with("read_file", &[("path", Form::Text, "a.md"), ("limit", Form::Json, "3")], true));
        expected.push(Piece::Text("\nThere it is.".into()));
        assert_eq!(parse(&input), (expected, true));
    }

    #[test]
    fn several_calls_in_one_reply() {
        let one = tagged(r#"{"name": "read", "arguments": {}}"#);
        let two = tagged(r#"{"name":"read","arguments":{"names":["a, b",{"c":"}"}],"limit":null}}"#);
        let params = [("names", Form::Json, r#"["a, b",{"c":"}"}]"#), ("limit", Form::Json, "null")];
        let expected = [call_with("read", &[], true), call_with("read", &params, true)].concat();
        assert_eq!(parse(&format!("{one}\n{two}")), (expected, true));
    }

    /// The same for every run, and different enough.
    fn mixtures(of: &[&str]) -> Vec<String> {
        let mut seed = 7_u32;
        let mut next = |below: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) % (1 << 31);
            seed as usize / 65_536 % below
        };
        let mut mixture = |_| {
            let length = next(12);
            (0..length).map(|_| of[next(of.len())]).collect()
        };
        (0..400).map(&mut mixture).collect()
    }

    #[test]
    fn what_is_written_well_is_never_misread() {
        let parts = [
            "\"",
            "\\",
            "\n",
            "\t",
            "}",
            "{",
            "}}",
            ",",
            ": ",
            " ",
            "</tool_call>",
            "\"}}",
            "\"}}\n",
            "\"}}</tool_call>",
            "\", \"limit\": 3",
            "</think>",
            "<div class=\"a\">",
            "é",
            "😀",
            "\u{1}",
            "u00e9",
            "a",
        ];
        for content in mixtures(&parts) {
            let call = json!({ "name": "write_file", "arguments": { "path": "a.md", "content": content } });
            let compact = call.to_string();
            let in_ascii = |letter: char| match letter {
                ' '..='~' => letter.to_string(),
                _ => letter
                    .encode_utf16(&mut [0; 2])
                    .iter()
                    .map(|unit| format!("\\u{unit:04x}"))
                    .collect::<Vec<_>>()
                    .concat(),
            };
            let escaped: String = compact.chars().map(in_ascii).collect();
            for json in [compact, escaped, format!("{call:#}")] {
                assert_eq!(serde_json::from_str::<Value>(&json).unwrap(), call);
                assert_eq!(parse(&tagged(&json)), (write(&content), true), "{json}");
            }
        }
    }

    #[test]
    fn whatever_comes_in_is_read_the_same_in_any_pieces() {
        let parts = [
            "<tool_call>",
            "</tool_call>",
            "\n",
            " ",
            "{",
            "}",
            "[",
            "]",
            "\"",
            ",",
            ":",
            "\\",
            "\\u00",
            "\\ud83d",
            "é",
            "a",
            "\"name\"",
            "{\"name\": \"write_file\", \"arguments\": {",
            "\"content\": \"",
            "\"limit\": 1",
            "\", \"path\": \"",
        ];
        for mixture in mixtures(&parts) {
            parse(&format!("<tool_call>{mixture}"));
            parse(&format!("<tool_call>{{\"name\": \"write_file\", \"arguments\": {{{mixture}"));
        }
    }

    #[test]
    fn repairs_what_the_smaller_models_forget_in_a_text() {
        for (content, meant) in [
            ("two\nlines\n", "two\nlines\n"),
            (r#"<a href="x">it's</a>"#, r#"<a href="x">it's</a>"#),
            (r#"{"a": "b", "c": ["d"]}"#, r#"{"a": "b", "c": ["d"]}"#),
            (r#"He said "hi", and left"#, r#"He said "hi", and left"#),
            (r"\d+ \'x\' \u12", r"\d+ 'x' \u12"),
            (r"\ud83d alone", "\u{fffd} alone"),
        ] {
            assert_eq!(parse(&tagged(&written(content))), (write(meant), false), "{content}");
        }
    }

    #[test]
    fn repairs_what_is_missing_around_the_arguments() {
        let whole = written("x");
        let without = |end: &str| whole.strip_suffix(end).unwrap().to_owned();
        for json in [without("}"), without("}}"), format!("{whole}}}"), whole.replace("\"path\"", ", path, \"path\"")] {
            assert_eq!(parse(&tagged(&json)), (write("x"), false), "{json}");
        }
        assert_eq!(parse(&tagged(&whole.replace("}}", r#"}, "id": "1"}"#))), (write("x"), true));
        // Without the last tag, most of the time because there is nothing left to say.
        for end in ["", "}", "\n"] {
            let cut = format!("<tool_call>\n{}{end}", without("}"));
            assert_eq!(parse(&cut), (write("x"), false), "{cut}");
        }
        let told = [write("x"), vec![Piece::Text("It is there.".into())]].concat();
        assert_eq!(parse(&format!("<tool_call>\n{whole}\nIt is there.")), (told, false));
        for between in ["\n", "\n<tool_call>\n"] {
            let twice = [write("x"), write("x")].concat();
            assert_eq!(parse(&tagged(&format!("{whole}{between}{whole}"))), (twice, false), "{between}");
        }
    }

    #[test]
    fn some_take_the_tag_of_the_list_for_the_one_of_a_call() {
        let listed = |json: &str| format!("Here it is.\n<tools>\n{json}\n</tools>\nDone.");
        let around = |call: Vec<Piece>| {
            [vec![Piece::Text("Here it is.".into())], call, vec![Piece::Text("\nDone.".into())]].concat()
        };
        assert_eq!(parse(&listed(&written("x"))), (around(write("x")), false));
        let quoted = written(r#"<b class="a">{</tools>}</b>"#);
        assert_eq!(parse(&listed(&quoted)), (around(write(r#"<b class="a">{</tools>}</b>"#)), false));
        let twice = format!("{}\n{}", written("x"), written("y"));
        assert_eq!(parse(&listed(&twice)), (around([write("x"), write("y")].concat()), false));
        assert_eq!(parse(&format!("<tools>{}", written("x"))), (write("x"), false));
        // It may be about something else.
        for text in
            ["<tools>\n  <hammer/>\n</tools>", r#"<tools>{"name": "hammer", "arguments": {}}</tools>"#, "a <tools"]
        {
            assert_eq!(parse(text), (vec![Piece::Text(text.into())], true), "{text}");
        }
        assert_eq!(parse_as(Syntax::Tags, "<tools>").0, [Piece::Text("<tools>".into())]);
    }

    #[test]
    fn output_cut_in_the_middle_is_not_closed() {
        let path = ("path", Form::Text, "a.md");
        let cut = |end: &str| written("half").split_once(end).unwrap().0.to_owned();
        for (json, params) in [
            (cut("\"path"), vec![]),
            (cut(", \"content"), vec![path]),
            (cut("\"half"), vec![path]),
            (cut("lf\""), vec![path, ("content", Form::Text, "ha")]),
            (cut("}}"), vec![path, ("content", Form::Text, "half")]),
            (cut("\"half").replace("content\": ", "limit\": 1"), vec![path, ("limit", Form::Json, "1")]),
        ] {
            let expected = call_with("write_file", &params, false);
            assert_eq!(parse(&format!("<tool_call>\n{json}")), (expected, false), "{json}");
        }
        // Nobody knows where the text was going to end.
        let expected = call_with("write_file", &[path, ("content", Form::Text, "half}}\n")], false);
        assert_eq!(parse(&tagged(&written("half").replace("half\"", "half"))), (expected, false));
    }

    #[test]
    fn a_call_in_another_order_waits_for_its_end() {
        for json in [
            r#"{"arguments": {"path": "a"}, "name": "read_file"}"#,
            r#"{"name": "read_file", "arguments": "{\"path\": \"a\"}"}"#,
            r#"{"name": "read_file"}"#,
            "{}",
        ] {
            assert_eq!(parse(&tagged(json)), (vec![Piece::JsonCall(json.into())], false));
            assert_eq!(parse(&format!("<tool_call>\n{json}")), (vec![Piece::JsonCall(json.into())], false));
        }
    }

    #[test]
    fn a_text_comes_out_while_it_is_being_written() {
        let mut parser = Parser::new(Nothing, Syntax::Json);
        parser.push(r#"<tool_call>{"name": "write_file", "arguments": {"content": ""#);
        assert_eq!(parser.push(r"line 1\nline 2\"), vec![Piece::ParamText("line 1\nline 2".into())]);
        assert_eq!(parser.push("nline"), vec![Piece::ParamText("\nline".into())]);
    }

    struct Nothing;

    impl Vocabulary for Nothing {
        fn is_tool(&self, _: &str) -> bool {
            false
        }
        fn is_param(&self, _: &str, _: &str) -> bool {
            false
        }
    }
}
