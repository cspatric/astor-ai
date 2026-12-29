//! Calls in pairs, which is how GLM writes them: the name of the function, and then
//! each key with its value. `read_file<arg_key>path</arg_key><arg_value>a.md</arg_value>`

use super::{
    CALL_END, Form, MAX_NAME, Parser, Piece, State, Step, Vocabulary, could_become,
    json::{Miss, after, past},
};

const KEY: &str = "<arg_key>";
const KEY_END: &str = "</arg_key>";
const VALUE: &str = "<arg_value>";
const VALUE_END: &str = "</arg_value>";

impl<V: Vocabulary> Parser<V> {
    /// The name that a call starts with. `None` when there is something else there.
    pub(super) fn call_in_pairs(&mut self, ended: bool) -> Option<Step> {
        let is_part = |letter: char| letter.is_ascii_alphanumeric() || "_-.".contains(letter);
        let end = self.buffer.find(|letter| !is_part(letter)).unwrap_or(self.buffer.len());
        if end == 0 || end >= MAX_NAME {
            return None;
        }
        let after = self.buffer[end..].trim_start();
        if !ended && (after.is_empty() || could_become(after, &[KEY, CALL_END])) {
            return Some(Step::NeedMore);
        }
        if !after.starts_with(KEY) && !after.starts_with(CALL_END) {
            return None;
        }
        let name = self.buffer.drain(..end).collect();
        self.start_call(name);
        self.state = State::Pair;
        Some(Step::Continue)
    }

    pub(super) fn in_pair(&mut self, ended: bool) -> Step {
        self.drop_whitespace();
        if self.buffer.is_empty() || (!ended && could_become(&self.buffer, &[KEY, CALL_END])) {
            return Step::NeedMore;
        }
        if self.buffer.starts_with(CALL_END) {
            self.buffer.drain(..CALL_END.len());
            self.out.push(Piece::CallEnd { closed: true });
            self.state = State::Text;
            return Step::Continue;
        }
        match key(&self.buffer) {
            Ok((name, rest)) => {
                let (name, length) = (name.to_owned(), self.buffer.len() - rest.len());
                self.buffer.drain(..length);
                self.start_param(name, Form::Exact);
                self.state = State::PairValue;
            }
            Err(Miss::Unclear) if !ended => return Step::NeedMore,
            Err(_) => {
                // Something that does not belong here: on to the next possible tag.
                self.clean = false;
                let first = self.buffer.chars().next().map_or(0, char::len_utf8);
                let next = self.buffer[first..].find('<').map_or(self.buffer.len(), |at| first + at);
                self.buffer.drain(..next);
            }
        }
        Step::Continue
    }

    pub(super) fn in_pair_value(&mut self, ended: bool) -> Step {
        let mut from = self.scanned;
        while let Some(at) = self.buffer[from..].find('<').map(|found| from + found) {
            let rest = &self.buffer[at..];
            if !ended && could_become(rest, &[VALUE_END, CALL_END]) {
                return self.hold_from(at);
            }
            let end = if let Some(after) = rest.strip_prefix(VALUE_END) {
                // The same characters inside a file are not followed by another tag.
                let after = after.trim_start();
                if !ended && (after.is_empty() || could_become(after, &[KEY, CALL_END])) {
                    return self.hold_from(at);
                }
                let is_end = after.is_empty() || after.starts_with(KEY) || after.starts_with(CALL_END);
                is_end.then_some(VALUE_END.len())
            } else {
                // The end of the call, without the one of the value.
                let is_end = rest.starts_with(CALL_END);
                self.clean &= !is_end;
                is_end.then_some(0)
            };
            if let Some(tag) = end {
                self.end_param(at, tag);
                self.state = State::Pair;
                return Step::Continue;
            }
            from = at + 1;
        }
        self.hold_from(self.buffer.len())
    }
}

/// A key, and what comes after the tag that opens its value.
fn key(text: &str) -> Result<(&str, &str), Miss> {
    let text = after(text, KEY)?;
    match text.split_once(KEY_END) {
        Some((name, rest)) if name.len() < MAX_NAME => Ok((name.trim(), past(rest, VALUE)?)),
        None if text.len() < MAX_NAME => Err(Miss::Unclear),
        _ => Err(Miss::Other),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            Syntax,
            tests::{call_with, parse_as},
        },
        *,
    };

    fn parse(input: &str) -> (Vec<Piece>, bool) {
        parse_as(Syntax::Pairs, input)
    }

    fn call(name: &str, params: &[(&str, &str)], closed: bool) -> Vec<Piece> {
        let params: Vec<_> = params.iter().map(|(name, value)| (*name, Form::Exact, *value)).collect();
        call_with(name, &params, closed)
    }

    #[test]
    fn calls_with_text_before_them() {
        let read = "<tool_call>read_file<arg_key>path</arg_key><arg_value>a.md</arg_value><arg_key>limit</arg_key><arg_value>3</arg_value></tool_call>";
        let spaced = read.replace("><", ">\n<").replace("read_file", "read_file\n");
        let one = call("read_file", &[("path", "a.md"), ("limit", "3")], true);
        let expected = [vec![Piece::Text("I will read it.".into())], one.clone(), one].concat();
        assert_eq!(parse(&format!("I will read it.{read}{spaced}")), (expected, true));
        assert_eq!(parse("<tool_call>unheard_of</tool_call>"), (call("unheard_of", &[], true), true));
    }

    #[test]
    fn a_file_is_exact_whatever_is_in_it() {
        for file in
            ["\n  a\n\n", "", "x</arg_value> y\n<arg_key>path</arg_key>", "é <b> </arg_value", "<tool_call>read"]
        {
            let input = format!(
                "<tool_call>write_file<arg_key>path</arg_key><arg_value>a</arg_value><arg_key>content</arg_key><arg_value>{file}</arg_value></tool_call>"
            );
            assert_eq!(parse(&input), (call("write_file", &[("path", "a"), ("content", file)], true), true), "{file}");
        }
    }

    #[test]
    fn a_file_comes_out_while_it_is_written() {
        let mut parser = Parser::new(Nothing, Syntax::Pairs);
        parser.push("<tool_call>write_file<arg_key>content</arg_key><arg_value>");
        assert_eq!(parser.push("line 1\nlin"), [Piece::ParamText("line 1\nlin".into())]);
    }

    #[test]
    fn slips() {
        let path = "<tool_call>read_file<arg_key>path</arg_key><arg_value>a";
        assert_eq!(parse(path), (call("read_file", &[("path", "a")], false), false), "cut in the middle");
        assert_eq!(parse(&format!("{path}</tool_call>")), (call("read_file", &[("path", "a")], true), false));
        let stray = format!("{path}</arg_value></tool_call>").replace("file<", "file<arg_key>é</arg_key>é<");
        assert_eq!(parse(&stray), (call("read_file", &[("path", "a")], true), false));
        assert_eq!(parse("<tool_call>\n???\n</tool_call>").0, [Piece::Garbage("???".into())]);
        // As another family does it.
        let tags = "<tool_call>\n<function=read_file>\n<parameter=path>\na\n</parameter>\n</function>\n</tool_call>";
        assert_eq!(parse(tags), (call_with("read_file", &[("path", Form::Tagged, "\na\n")], true), false));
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
