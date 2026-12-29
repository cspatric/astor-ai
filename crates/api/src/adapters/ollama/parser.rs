//! Incremental parser for the tool calls of the models.
//!
//! Text arrives in arbitrary slices, and heavily quantized models drop closing
//! tags. The parser emits as soon as it is sure, holds back only what could
//! still turn into a tag, and accepts the slips it has seen in practice.

mod json;
mod pairs;

use self::json::Stage;

/// How a model was taught to write its calls. It may slip into the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// `<function=read_file><parameter=path>a.md</parameter></function>`
    Tags,
    /// `{"name": "read_file", "arguments": {"path": "a.md"}}`
    Json,
    /// `read_file<arg_key>path</arg_key><arg_value>a.md</arg_value>`
    Pairs,
}

/// How a value is written, which says what of it is not part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Between tags, most of the time with a line break on each side.
    Tagged,
    /// Between tags, with nothing around it.
    Exact,
    /// A text of JSON, already without quotes and escapes.
    Text,
    /// Any other value, in JSON.
    Json,
}

/// What the parser recognized, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    CallStart {
        name: String,
        /// It came with the tag that calls start with.
        marked: bool,
    },
    ParamStart {
        name: String,
        form: Form,
    },
    ParamText(String),
    ParamEnd,
    /// `closed` is false when the output ended in the middle of the call.
    CallEnd {
        closed: bool,
    },
    /// A whole call in JSON, which was not written in the usual order.
    JsonCall(String),
    /// Something between tool-call tags that could not be understood.
    Garbage(String),
}

#[derive(Debug)]
enum State {
    Text,
    Call,
    Json(Stage),
    Function,
    Param,
    AfterFunction,
    /// Between the pairs of a call.
    Pair,
    /// In the value of one.
    PairValue,
}

/// Lets the parser tell a real tag from the same characters inside a file.
pub trait Vocabulary {
    fn is_tool(&self, name: &str) -> bool;
    fn is_param(&self, tool: &str, param: &str) -> bool;
}

const CALL: &str = "<tool_call>";
const CALL_END: &str = "</tool_call>";
/// The list of functions comes in this one, and some take it for the one above.
const LIST: &str = "<tools>";
const FUNCTION: &str = "<function=";
const FUNCTION_END: &str = "</function>";
const PARAM: &str = "<parameter=";
const PARAM_END: &str = "</parameter>";
const MAX_NAME: usize = 80;

pub struct Parser<V> {
    vocabulary: V,
    syntax: Syntax,
    buffer: String,
    state: State,
    marked: bool,
    /// The current call began with the tag of the list.
    listed: bool,
    tool: String,
    seen: Vec<String>,
    /// Bytes of the current parameter already scanned and known to be content.
    scanned: usize,
    /// All of the current call, when it is in JSON.
    json: String,
    clean: bool,
    out: Vec<Piece>,
}

/// What to do after looking at the buffer.
enum Step {
    Continue,
    NeedMore,
}

impl<V: Vocabulary> Parser<V> {
    pub fn new(vocabulary: V, syntax: Syntax) -> Self {
        Self {
            vocabulary,
            syntax,
            buffer: String::new(),
            state: State::Text,
            marked: false,
            listed: false,
            tool: String::new(),
            seen: Vec::new(),
            scanned: 0,
            json: String::new(),
            clean: true,
            out: Vec::new(),
        }
    }

    /// False once any malformed syntax had to be repaired.
    pub fn is_clean(&self) -> bool {
        self.clean
    }

    pub fn push(&mut self, chunk: &str) -> Vec<Piece> {
        self.buffer.push_str(chunk);
        self.run(false);
        std::mem::take(&mut self.out)
    }

    pub fn finish(&mut self) -> Vec<Piece> {
        self.run(true);
        let rest = std::mem::take(&mut self.buffer);
        match std::mem::replace(&mut self.state, State::Text) {
            State::Text => self.text(rest.trim_end()),
            State::Call => self.garbage(&rest),
            State::Json(stage) => self.json_ended(stage, rest),
            State::Function | State::Pair => {
                self.clean = false;
                self.out.push(Piece::CallEnd { closed: false });
            }
            State::Param | State::PairValue => {
                self.clean = false;
                self.param_text(rest);
                self.out.push(Piece::ParamEnd);
                self.out.push(Piece::CallEnd { closed: false });
            }
            State::AfterFunction => self.clean = false,
        }
        std::mem::take(&mut self.out)
    }

    fn run(&mut self, ended: bool) {
        loop {
            let step = match self.state {
                State::Text => self.in_text(ended),
                State::Call => self.in_call(ended),
                State::Json(stage) => self.in_json(stage, ended),
                State::Function => self.in_function(ended),
                State::Param => self.in_param(ended),
                State::AfterFunction => self.after_function(ended),
                State::Pair => self.in_pair(ended),
                State::PairValue => self.in_pair_value(ended),
            };
            if matches!(step, Step::NeedMore) {
                return;
            }
        }
    }

    fn in_text(&mut self, ended: bool) -> Step {
        let call = self.buffer.find(CALL);
        let function = self.buffer.find(FUNCTION).filter(|at| call.is_none_or(|call| *at < call));
        if let Some(at) = function {
            // Some outputs skip <tool_call>. Only a known tool name counts.
            let Some((name, end)) = tag_name(&self.buffer[at + FUNCTION.len()..]) else {
                if !ended && self.buffer.len() - at < MAX_NAME {
                    self.emit_text_until(at);
                    return Step::NeedMore;
                }
                self.emit_text_until(at + 1);
                return Step::Continue;
            };
            if !self.vocabulary.is_tool(&name) {
                self.emit_text_until(at + 1);
                return Step::Continue;
            }
            self.emit_text_until(at);
            self.marked = false;
            self.start_function(name, FUNCTION.len() + end);
            self.clean = false;
            return Step::Continue;
        }
        let list =
            self.buffer.find(LIST).filter(|at| self.syntax == Syntax::Json && call.is_none_or(|call| *at < call));
        if let Some(at) = list {
            return self.call_in_list(at, ended);
        }
        if let Some(at) = call {
            self.emit_text_until(at);
            self.drop_whitespace();
            self.buffer.drain(..CALL.len());
            self.marked = true;
            self.listed = false;
            self.state = State::Call;
            return Step::Continue;
        }
        if !ended {
            let tags = if self.syntax == Syntax::Json { &[CALL, FUNCTION, LIST][..] } else { &[CALL, FUNCTION] };
            let keep = held_back(&self.buffer, tags);
            self.emit_text_until(self.buffer.len() - keep);
        }
        Step::NeedMore
    }

    fn in_call(&mut self, ended: bool) -> Step {
        self.drop_whitespace();
        if self.buffer.is_empty() || (!ended && could_become(&self.buffer, &[FUNCTION, CALL_END])) {
            return Step::NeedMore;
        }
        if self.buffer.starts_with('{') {
            self.clean &= self.syntax == Syntax::Json;
            self.state = State::Json(Stage::Head);
            return Step::Continue;
        }
        if self.buffer.starts_with(CALL_END) {
            self.buffer.drain(..CALL_END.len());
            self.clean = false;
            self.state = State::Text;
            return Step::Continue;
        }
        if self.syntax == Syntax::Pairs
            && let Some(step) = self.call_in_pairs(ended)
        {
            return step;
        }
        if let Some(rest) = self.buffer.strip_prefix(FUNCTION) {
            if let Some((name, end)) = tag_name(rest) {
                self.start_function(name, FUNCTION.len() + end);
                return Step::Continue;
            }
            if !ended && self.buffer.len() < MAX_NAME {
                return Step::NeedMore;
            }
        }
        // "<tool_call>\nread_file\n<parameter=path>": the function tag is missing.
        let bare_end = self.buffer.find(['\n', '>', '<', ' ']);
        if let Some(end) = bare_end {
            let name = self.buffer[..end].to_owned();
            if self.vocabulary.is_tool(&name) {
                let skip = end + usize::from(self.buffer[end..].starts_with('>'));
                self.start_function(name, skip);
                self.clean = false;
                return Step::Continue;
            }
        } else if !ended && self.buffer.len() < MAX_NAME {
            return Step::NeedMore;
        }
        if let Some(end) = self.buffer.find(CALL_END) {
            let garbage: String = self.buffer.drain(..end + CALL_END.len()).collect();
            self.garbage(&garbage[..end]);
            self.state = State::Text;
            return Step::Continue;
        }
        Step::NeedMore
    }

    fn in_function(&mut self, ended: bool) -> Step {
        self.drop_whitespace();
        if self.buffer.is_empty() || (!ended && could_become(&self.buffer, &[PARAM, FUNCTION_END, CALL_END])) {
            return Step::NeedMore;
        }
        if let Some(rest) = self.buffer.strip_prefix(PARAM) {
            if let Some((name, end)) = tag_name(rest) {
                self.buffer.drain(..PARAM.len() + end);
                self.start_param(name, Form::Tagged);
                self.state = State::Param;
                return Step::Continue;
            }
            if !ended && self.buffer.len() < MAX_NAME {
                return Step::NeedMore;
            }
        }
        if self.close_call() {
            return Step::Continue;
        }
        // Stray characters between parameters: skip to the next possible tag.
        self.clean = false;
        let next = self.buffer[1..].find('<').map_or(self.buffer.len(), |at| at + 1);
        self.buffer.drain(..next);
        Step::Continue
    }

    /// Consumes `</function>` or a bare `</tool_call>` at the buffer start.
    fn close_call(&mut self) -> bool {
        if self.buffer.starts_with(FUNCTION_END) {
            self.buffer.drain(..FUNCTION_END.len());
            self.state = State::AfterFunction;
        } else if self.buffer.starts_with(CALL_END) {
            self.buffer.drain(..CALL_END.len());
            self.clean = false;
            self.state = State::Text;
        } else {
            return false;
        }
        self.out.push(Piece::CallEnd { closed: true });
        true
    }

    fn in_param(&mut self, ended: bool) -> Step {
        let mut from = self.scanned;
        while let Some(found) = self.buffer[from..].find('<') {
            let at = from + found;
            let rest = &self.buffer[at..];
            if !ended && could_become(rest, &[PARAM_END, FUNCTION_END, CALL_END, PARAM]) {
                return self.hold_from(at);
            }
            if rest.starts_with(CALL_END) {
                self.clean = false;
                self.end_param(at, 0);
                return Step::Continue;
            }
            for (tag, followers, consumed) in [
                (PARAM_END, &[PARAM, FUNCTION_END, CALL_END][..], PARAM_END.len()),
                (FUNCTION_END, &[CALL_END, CALL][..], 0),
            ] {
                let Some(after) = rest.strip_prefix(tag) else { continue };
                // The same characters inside a file are not followed by another tag.
                let after = after.trim_start();
                let undecided = after.is_empty() || could_become(after, followers);
                if undecided && !ended {
                    return self.hold_from(at);
                }
                if after.is_empty() || followers.iter().any(|tag| after.starts_with(tag)) {
                    self.clean &= tag == PARAM_END;
                    self.end_param(at, consumed);
                    return Step::Continue;
                }
            }
            if let Some(after) = rest.strip_prefix(PARAM) {
                let at_boundary = at == 0 || self.buffer[..at].ends_with(char::is_whitespace);
                match tag_name(after) {
                    None if !ended && rest.len() < MAX_NAME => return self.hold_from(at),
                    Some((name, _)) if at_boundary && self.starts_new_param(&name) => {
                        self.clean = false;
                        self.end_param(at, 0);
                        return Step::Continue;
                    }
                    _ => {}
                }
            }
            from = at + 1;
        }
        self.hold_from(self.buffer.len())
    }

    fn starts_new_param(&self, name: &str) -> bool {
        self.vocabulary.is_param(&self.tool, name) && !self.seen.iter().any(|seen| seen == name)
    }

    /// Emits parameter text up to `at`, minus whitespace that may precede a tag.
    fn hold_from(&mut self, at: usize) -> Step {
        let sure = self.buffer[..at].trim_end_matches(['\n', ' ', '\r', '\t']).len();
        let text: String = self.buffer.drain(..sure).collect();
        self.param_text(text);
        self.scanned = at - sure;
        Step::NeedMore
    }

    fn end_param(&mut self, at: usize, tag: usize) {
        let text: String = self.buffer.drain(..at).collect();
        self.param_text(text);
        self.buffer.drain(..tag);
        self.out.push(Piece::ParamEnd);
        self.state = State::Function;
    }

    fn after_function(&mut self, ended: bool) -> Step {
        self.drop_whitespace();
        if self.buffer.is_empty() || (!ended && could_become(&self.buffer, &[CALL_END, FUNCTION])) {
            return Step::NeedMore;
        }
        if self.buffer.starts_with(CALL_END) {
            self.buffer.drain(..CALL_END.len());
            self.state = State::Text;
        } else {
            self.clean = false;
            self.state = if self.buffer.starts_with(FUNCTION) { State::Call } else { State::Text };
        }
        Step::Continue
    }

    fn start_function(&mut self, name: String, consumed: usize) {
        self.drop_whitespace();
        self.buffer.drain(..consumed);
        self.clean &= self.syntax == Syntax::Tags;
        self.start_call(name);
        self.state = State::Function;
    }

    fn start_call(&mut self, name: String) {
        self.seen.clear();
        self.tool.clone_from(&name);
        self.out.push(Piece::CallStart { name, marked: self.marked });
    }

    fn start_param(&mut self, name: String, form: Form) {
        self.seen.push(name.clone());
        self.scanned = 0;
        self.out.push(Piece::ParamStart { name, form });
    }

    /// Whitespace stays buffered until text follows it, so none trails a reply.
    fn emit_text_until(&mut self, at: usize) {
        let sure = self.buffer[..at].trim_end().len();
        let text: String = self.buffer.drain(..sure).collect();
        self.text(&text);
    }

    fn text(&mut self, text: &str) {
        if !text.is_empty() {
            self.out.push(Piece::Text(text.to_owned()));
        }
    }

    fn param_text(&mut self, text: String) {
        if !text.is_empty() {
            self.out.push(Piece::ParamText(text));
        }
    }

    fn garbage(&mut self, text: &str) {
        self.clean = false;
        self.out.push(Piece::Garbage(text.trim().to_owned()));
    }

    fn drop_whitespace(&mut self) {
        let blank = self.buffer.len() - self.buffer.trim_start().len();
        self.buffer.drain(..blank);
    }
}

/// Reads `name>` (or a name cut short by a line break), returning its end.
fn tag_name(text: &str) -> Option<(String, usize)> {
    let end = text.find(['>', '\n'])?;
    let name = text[..end].trim().trim_matches(['"', '\'']);
    (end < MAX_NAME && !name.is_empty()).then(|| (name.to_owned(), end + 1))
}

/// Whether `text` is a strict prefix of one of `tags`.
pub fn could_become(text: &str, tags: &[&str]) -> bool {
    tags.iter().any(|tag| text.len() < tag.len() && tag.starts_with(text))
}

/// Length of the longest suffix of `text` that may be the start of a tag.
pub fn held_back(text: &str, tags: &[&str]) -> usize {
    text.rfind('<').map_or(0, |at| if could_become(&text[at..], tags) { text.len() - at } else { 0 })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    struct Words;

    impl Vocabulary for Words {
        fn is_tool(&self, name: &str) -> bool {
            ["read_file", "write_file", "read", "edit"].contains(&name)
        }
        fn is_param(&self, _: &str, param: &str) -> bool {
            ["path", "content", "limit", "file", "name", "new_content", "old_content"].contains(&param)
        }
    }

    /// Merges adjacent text so results do not depend on how input was sliced.
    fn merged(pieces: Vec<Piece>) -> Vec<Piece> {
        let mut out: Vec<Piece> = Vec::new();
        for piece in pieces {
            match (out.last_mut(), piece) {
                (Some(Piece::Text(a)), Piece::Text(b)) | (Some(Piece::ParamText(a)), Piece::ParamText(b)) => {
                    a.push_str(&b);
                }
                (_, piece) => out.push(piece),
            }
        }
        out
    }

    fn parse_in_slices(syntax: Syntax, input: &str, size: usize) -> (Vec<Piece>, bool) {
        let mut parser = Parser::new(Words, syntax);
        let chars: Vec<char> = input.chars().collect();
        let mut pieces = Vec::new();
        for slice in chars.chunks(size) {
            pieces.extend(parser.push(&slice.iter().collect::<String>()));
        }
        pieces.extend(parser.finish());
        (merged(pieces), parser.is_clean())
    }

    pub fn parse_as(syntax: Syntax, input: &str) -> (Vec<Piece>, bool) {
        let whole = parse_in_slices(syntax, input, usize::MAX);
        for size in [1, 2, 3, 7, 16] {
            assert_eq!(parse_in_slices(syntax, input, size), whole, "sliced by {size}: {input}");
        }
        whole
    }

    fn parse(input: &str) -> (Vec<Piece>, bool) {
        parse_as(Syntax::Tags, input)
    }

    fn call(name: &str, params: &[(&str, &str)], closed: bool) -> Vec<Piece> {
        let params: Vec<_> = params.iter().map(|(name, value)| (*name, Form::Tagged, *value)).collect();
        call_with(name, &params, closed)
    }

    pub fn call_with(name: &str, params: &[(&str, Form, &str)], closed: bool) -> Vec<Piece> {
        let mut out = vec![Piece::CallStart { name: name.into(), marked: true }];
        for (name, form, value) in params {
            out.push(Piece::ParamStart { name: (*name).into(), form: *form });
            out.extend((!value.is_empty()).then(|| Piece::ParamText((*value).into())));
            out.push(Piece::ParamEnd);
        }
        out.push(Piece::CallEnd { closed });
        out
    }

    #[test]
    fn plain_text_passes_through() {
        assert_eq!(parse("Use `a < b` and <div>.\n"), (vec![Piece::Text("Use `a < b` and <div>.".into())], true));
    }

    #[test]
    fn well_formed_call_after_text() {
        let input = "I will read it.\n\n<tool_call>\n<function=read_file>\n<parameter=path>\ninfo.md\n</parameter>\n</function>\n</tool_call>";
        let mut expected = vec![Piece::Text("I will read it.".into())];
        expected.extend(call("read_file", &[("path", "\ninfo.md\n")], true));
        assert_eq!(parse(input), (expected, true));
    }

    #[test]
    fn several_calls_in_one_reply() {
        let one = "<tool_call>\n<function=read_file>\n<parameter=path>\na\n</parameter>\n</function>\n</tool_call>";
        let expected = [call("read_file", &[("path", "\na\n")], true), call("read_file", &[("path", "\na\n")], true)];
        assert_eq!(parse(&format!("{one}\n{one}")), (expected.concat(), true));
    }

    #[test]
    fn repairs_missing_closing_tags() {
        let input = "<tool_call> <function=read> <parameter=name> README.md </tool_call> <tool_call> <function=read> <parameter=name> pyproject.toml </tool_call>";
        let expected =
            [call("read", &[("name", " README.md ")], true), call("read", &[("name", " pyproject.toml ")], true)];
        assert_eq!(parse(input), (expected.concat(), false));
    }

    #[test]
    fn repairs_parameters_that_run_into_each_other() {
        let input = "<tool_call> <function=edit> <parameter=file> info.md <parameter=new_content> flower <parameter=old_content>\nx\n</parameter></function></tool_call>";
        let expected =
            call("edit", &[("file", " info.md "), ("new_content", " flower "), ("old_content", "\nx\n")], true);
        assert_eq!(parse(input), (expected, false));
    }

    #[test]
    fn accepts_a_call_without_the_outer_tag_but_flags_it() {
        let one = "<function=read_file>\n<parameter=path>\na\n</parameter>\n</function>\n";
        let mut call = call("read_file", &[("path", "\na\n")], true);
        call[0] = Piece::CallStart { name: "read_file".into(), marked: false };
        let expected = [vec![Piece::Text("Right.".into())], call.clone(), call].concat();
        assert_eq!(parse(&format!("Right.\n{one}{one}</tool_call>")), (expected, false));
        assert_eq!(parse("<function=foo> is text é").0, vec![Piece::Text("<function=foo> is text é".into())]);
    }

    #[test]
    fn accepts_a_bare_tool_name() {
        let input = "<tool_call>\nread_file\n<parameter=path>\na\n</parameter>\n</function>\n</tool_call>";
        assert_eq!(parse(input), (call("read_file", &[("path", "\na\n")], true), false));
    }

    #[test]
    fn tags_inside_file_content_are_content() {
        let body = "\nlet a = \"</parameter>\";\n</function> x\n<parameter=path> <b>\n";
        let input = format!(
            "<tool_call>\n<function=write_file>\n<parameter=path>\na\n</parameter>\n<parameter=content>{body}</parameter>\n</function>\n</tool_call>"
        );
        assert_eq!(parse(&input), (call("write_file", &[("path", "\na\n"), ("content", body)], true), true));
    }

    #[test]
    fn output_cut_in_the_middle_is_not_closed() {
        let input = "<tool_call>\n<function=write_file>\n<parameter=path>\na\n</parameter>\n<parameter=content>\nhalf";
        assert_eq!(parse(input), (call("write_file", &[("path", "\na\n"), ("content", "\nhalf")], false), false));
    }

    #[test]
    fn garbage() {
        assert_eq!(parse("<tool_call>\n???\n</tool_call>").0, vec![Piece::Garbage("???".into())]);
    }

    #[test]
    fn a_model_may_slip_into_the_syntax_of_another() {
        let json = "<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a\"}}\n</tool_call>";
        let expected = call_with("read_file", &[("path", Form::Text, "a")], true);
        assert_eq!(parse_as(Syntax::Tags, json), (expected.clone(), false));
        assert_eq!(parse_as(Syntax::Json, json), (expected, true));
        let tags = "<tool_call>\n<function=read_file>\n<parameter=path>\na\n</parameter>\n</function>\n</tool_call>";
        let expected = call("read_file", &[("path", "\na\n")], true);
        assert_eq!(parse_as(Syntax::Json, tags), (expected, false));
    }

    #[test]
    fn streams_content_before_the_call_ends() {
        let mut parser = Parser::new(Words, Syntax::Tags);
        parser.push("<tool_call>\n<function=write_file>\n<parameter=content>\n");
        let pieces = parser.push("line 1\nline 2\nlin");
        assert_eq!(merged(pieces), vec![Piece::ParamText("\nline 1\nline 2\nlin".into())]);
    }
}
