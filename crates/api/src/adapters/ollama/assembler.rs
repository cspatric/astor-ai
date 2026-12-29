//! Turns parser pieces into content blocks, both as they are written and as
//! finished values, applying each tool's schema along the way.

use std::{collections::HashMap, sync::Arc, time::Duration};

use astor_core::{
    domain::{
        message::Defect,
        prompt::{Block, Tool},
    },
    ports::Written,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{
    parser::{Form, Parser, Piece, Syntax, Vocabulary},
    prompt::Restorer,
};

#[derive(Debug, Default)]
pub struct Assembled {
    pub blocks: Vec<Block>,
    pub defects: HashMap<String, Defect>,
    pub clean: bool,
}

pub struct Assembler {
    tools: Arc<[Tool]>,
    parser: Parser<Names>,
    blocks: Vec<Block>,
    defects: HashMap<String, Defect>,
    call: Option<Call>,
    in_text: bool,
    restorer: Restorer,
    /// The model slipped, and what it wrote is not worth showing to it again.
    slipped: bool,
    /// It was shown something that looks like a call.
    may_quote: bool,
}

struct Call {
    id: String,
    name: String,
    input: Map<String, Value>,
    param: Option<Param>,
}

struct Param {
    name: String,
    text: String,
    form: Form,
    /// It is a text, and can be shown while it is being written.
    streamed: bool,
    /// Trailing whitespace, held back until it is known whether the value ends
    /// there.
    pending: String,
    inline: Option<bool>,
}

impl Assembler {
    pub fn new(tools: Arc<[Tool]>, syntax: Syntax, may_quote: bool) -> Self {
        Self {
            parser: Parser::new(Names(tools.clone()), syntax),
            tools,
            blocks: Vec::new(),
            defects: HashMap::new(),
            call: None,
            in_text: false,
            restorer: Restorer::default(),
            slipped: false,
            may_quote,
        }
    }

    /// What the model thinks, before anything else.
    pub fn think(&mut self, text: &str) -> Vec<Written> {
        let mut out = Vec::new();
        if self.blocks.is_empty() {
            self.blocks.push(Block::thinking(""));
            out.push(Written::Start { index: 0, block: Block::thinking("") });
        }
        if let Some(Block::Thinking { thinking, .. }) = self.blocks.first_mut() {
            thinking.push_str(text);
            out.push(Written::Thinking { index: 0, text: text.to_owned() });
        }
        out
    }

    pub fn end_thought(&mut self, took: Duration) -> Written {
        if let Some(Block::Thinking { duration_ms, .. }) = self.blocks.first_mut() {
            *duration_ms = Some(u32::try_from(took.as_millis()).unwrap_or(u32::MAX));
        }
        Written::Stop { index: 0 }
    }

    pub fn push(&mut self, chunk: &str) -> Vec<Written> {
        let pieces = self.parser.push(chunk);
        self.absorb(pieces)
    }

    pub fn finish(mut self) -> (Vec<Written>, Assembled) {
        let pieces = self.parser.finish();
        let mut written = self.absorb(pieces);
        self.close_text(&mut written);
        let clean = self.parser.is_clean() && !self.slipped;
        (written, Assembled { blocks: self.blocks, defects: self.defects, clean })
    }

    fn absorb(&mut self, pieces: Vec<Piece>) -> Vec<Written> {
        let mut out = Vec::new();
        for piece in pieces {
            match piece {
                Piece::Text(text) => self.add_text(&text, &mut out),
                Piece::CallStart { name, marked } => self.start_call(&name, marked, &mut out),
                Piece::ParamStart { name, form } => self.start_param(&name, form, &mut out),
                Piece::ParamText(text) => self.param_text(&text, &mut out),
                Piece::ParamEnd => self.end_param(&mut out),
                Piece::CallEnd { closed } => self.end_call(closed, &mut out),
                Piece::JsonCall(json) => self.json_call(&json, &mut out),
                Piece::Garbage(text) => self.unreadable(&text, &mut out),
            }
        }
        out
    }

    fn add_text(&mut self, text: &str, out: &mut Vec<Written>) {
        let text = self.restorer.push(text);
        self.write_text(&text, out);
    }

    fn write_text(&mut self, text: &str, out: &mut Vec<Written>) {
        if text.is_empty() {
            return;
        }
        if self.in_text {
            let index = self.blocks.len() - 1;
            if let Some(Block::Text { text: current }) = self.blocks.last_mut() {
                current.push_str(text);
            }
            out.push(Written::Text { index, text: text.to_owned() });
        } else {
            let text = text.trim_start();
            if text.is_empty() {
                return;
            }
            let index = self.blocks.len();
            self.blocks.push(Block::text(text));
            self.in_text = true;
            out.push(Written::Start { index, block: Block::text("") });
            out.push(Written::Text { index, text: text.to_owned() });
        }
    }

    fn close_text(&mut self, out: &mut Vec<Written>) {
        let held = self.restorer.finish();
        self.write_text(&held, out);
        if std::mem::take(&mut self.in_text) {
            out.push(Written::Stop { index: self.blocks.len() - 1 });
        }
    }

    fn start_call(&mut self, name: &str, marked: bool, out: &mut Vec<Written>) {
        self.close_text(out);
        let canonical = tool_name(&self.tools, name);
        self.slipped |= canonical.as_deref().is_some_and(|known| known != name);
        let name = canonical.unwrap_or_else(|| name.to_owned());
        let id = format!("toolu_{}", Uuid::now_v7().simple());
        let in_code = leaves_code_open(&self.blocks);
        self.slipped |= !marked || in_code;
        // The smaller models often forget the mark, and there is nothing wrong
        // with such a call when it cannot have been copied from anywhere.
        if in_code || (!marked && self.may_quote) {
            self.defects.insert(id.clone(), Defect::Quoted);
        }
        let block = Block::ToolUse { id: id.clone(), name: name.clone(), input: Value::Object(Map::new()) };
        out.push(Written::Start { index: self.blocks.len(), block });
        self.call = Some(Call { id, name, input: Map::new(), param: None });
    }

    fn start_param(&mut self, raw: &str, form: Form, out: &mut Vec<Written>) {
        let index = self.blocks.len();
        let Some(call) = &mut self.call else { return };
        let tool = self.tools.iter().find(|tool| tool.name == call.name);
        let name = tool.and_then(|tool| param_name(tool, raw, &call.input)).unwrap_or_else(|| raw.to_owned());
        self.slipped |= name != raw;
        let kind = tool.and_then(|tool| tool.property(&name)).and_then(|schema| schema.get("type"));
        let streamed = match form {
            Form::Tagged | Form::Exact => kind.is_none_or(|kind| kind == "string"),
            // Whether it is one was written along with it.
            Form::Text => kind.is_none_or(takes_text),
            Form::Json => false,
        };
        let separator = if call.input.is_empty() { "{" } else { "," };
        let quote = if streamed { "\"" } else { "" };
        out.push(Written::Input { index, json: format!("{separator}{}:{quote}", Value::from(name.as_str())) });
        call.param = Some(Param { name, text: String::new(), form, streamed, pending: String::new(), inline: None });
    }

    fn param_text(&mut self, text: &str, out: &mut Vec<Written>) {
        let index = self.blocks.len();
        let Some(param) = self.call.as_mut().and_then(|call| call.param.as_mut()) else { return };
        let mut text = std::mem::take(&mut param.pending) + &self.restorer.push(text);
        if param.form != Form::Tagged {
            return param.emit(&text, index, out);
        }
        if param.inline.is_none() {
            // "<parameter=path>\nvalue\n" is the format; "<parameter=path> value " is a slip.
            let inline = !text.starts_with('\n');
            param.inline = Some(inline);
            text = if inline { text.trim_start().to_owned() } else { text[1..].to_owned() };
        }
        let sure = text.trim_end_matches(char::is_whitespace).len();
        param.pending = text.split_off(sure);
        param.emit(&text, index, out);
    }

    fn end_param(&mut self, out: &mut Vec<Written>) {
        let index = self.blocks.len();
        let Some(call) = &mut self.call else { return };
        let Some(mut param) = call.param.take() else { return };
        param.pending.push_str(&self.restorer.finish());
        let pending = std::mem::take(&mut param.pending);
        match param.form {
            Form::Tagged if param.inline != Some(false) => {}
            Form::Tagged => param.emit(pending.strip_suffix('\n').unwrap_or(&pending), index, out),
            Form::Exact | Form::Text | Form::Json => param.emit(&pending, index, out),
        }
        let schema = self.tools.iter().find(|tool| tool.name == call.name).and_then(|tool| tool.property(&param.name));
        let value = if param.streamed { Value::String(param.text) } else { coerce(&param.text, schema) };
        let json = if param.streamed { "\"".to_owned() } else { value.to_string() };
        out.push(Written::Input { index, json });
        call.input.insert(param.name, value);
    }

    fn end_call(&mut self, closed: bool, out: &mut Vec<Written>) {
        let index = self.blocks.len();
        let Some(call) = self.call.take() else { return };
        out.push(Written::Input { index, json: if call.input.is_empty() { "{}" } else { "}" }.into() });
        out.push(Written::Stop { index });
        if !closed {
            self.defects.insert(call.id.clone(), Defect::CutOff);
        }
        self.blocks.push(Block::ToolUse { id: call.id, name: call.name, input: Value::Object(call.input) });
    }

    fn json_call(&mut self, json: &str, out: &mut Vec<Written>) {
        let Some((name, input)) = whole_call(json) else { return self.unreadable(json, out) };
        self.start_call(&name, true, out);
        for (name, value) in &input {
            let (form, text) = match value {
                Value::String(text) => (Form::Text, text.clone()),
                other => (Form::Json, other.to_string()),
            };
            self.start_param(name, form, out);
            self.param_text(&text, out);
            self.end_param(out);
        }
        self.end_call(true, out);
    }

    fn unreadable(&mut self, text: &str, out: &mut Vec<Written>) {
        let has_answered = self.blocks.iter().any(|block| !matches!(block, Block::Thinking { .. }));
        if text.is_empty() && has_answered {
            // Some models open a call when they have nothing left to say. Told
            // that something is wrong with it, they say everything again.
            return;
        }
        self.start_call("invalid", true, out);
        let index = self.blocks.len();
        let Some(call) = self.call.take() else { return };
        let input = serde_json::json!({ "text": text });
        out.push(Written::Input { index, json: input.to_string() });
        out.push(Written::Stop { index });
        self.defects.insert(call.id.clone(), Defect::Unreadable);
        self.blocks.push(Block::ToolUse { id: call.id, name: call.name, input });
    }
}

impl Param {
    fn emit(&mut self, text: &str, index: usize, out: &mut Vec<Written>) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(text);
        if self.streamed {
            let quoted = Value::from(text).to_string();
            out.push(Written::Input { index, json: quoted[1..quoted.len() - 1].to_owned() });
        }
    }
}

/// Whether what was written so far is still inside a block of code.
fn leaves_code_open(blocks: &[Block]) -> bool {
    let texts = blocks.iter().filter_map(|block| match block {
        Block::Text { text } => Some(text.as_str()),
        _ => None,
    });
    texts.flat_map(str::lines).filter(|line| line.trim_start().starts_with("```")).count() % 2 == 1
}

/// The name and the arguments of a call in JSON, wherever they are in it.
fn whole_call(json: &str) -> Option<(String, Map<String, Value>)> {
    let mut call: Value = serde_json::from_str(json).ok()?;
    let name = call.get("name")?.as_str()?.to_owned();
    let input = ["arguments", "parameters"].into_iter().find_map(|key| Some(call.get_mut(key)?.take()));
    match input.unwrap_or_default() {
        Value::Null => Some((name, Map::new())),
        Value::Object(input) => Some((name, input)),
        // Some APIs give them like this, and models have read a lot of that.
        Value::String(text) => Some((name, serde_json::from_str(&text).ok()?)),
        _ => None,
    }
}

/// Whether an argument can be a text, among other things.
fn takes_text(kind: &Value) -> bool {
    kind == "string" || kind.as_array().is_some_and(|kinds| kinds.iter().any(|kind| kind == "string"))
}

fn coerce(text: &str, schema: Option<&Value>) -> Value {
    let trimmed = text.trim();
    let kind = schema.and_then(|schema| schema.get("type")).and_then(Value::as_str);
    let value = match (kind, trimmed.to_lowercase().as_str()) {
        (Some("boolean"), "true") => Value::Bool(true),
        (Some("boolean"), "false") => Value::Bool(false),
        _ => serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(trimmed.to_owned())),
    };
    // What goes in a file is a text, even when it is written as something else.
    if kind == Some("string") && !value.is_null() { Value::String(trimmed.to_owned()) } else { value }
}

/// Names other agents use for the same tools. Models trained on many of them
/// mix the names up, and the intent is clear.
const TOOL_ALIASES: [(&str, &[&str]); 10] = [
    ("read_file", &["read", "cat", "open_file", "view", "view_file", "read_many_files"]),
    ("write_file", &["write", "create_file", "create_new_file", "write_to_file", "save_file", "overwrite_file"]),
    (
        "edit_file",
        &[
            "edit",
            "replace",
            "str_replace",
            "str_replace_editor",
            "search_replace",
            "replace_in_file",
            "single_find_and_replace",
            "edit_existing_file",
            "apply_diff",
        ],
    ),
    ("delete_file", &["delete", "remove_file", "rm"]),
    ("list_directory", &["ls", "list", "list_dir", "list_files", "list_folder"]),
    ("search_files", &["grep", "grep_search", "search", "search_file_content", "ripgrep"]),
    ("find_files", &["glob", "find", "file_search", "glob_search"]),
    ("run_command", &["bash", "shell", "run_shell_command", "execute_command", "run_terminal_command", "terminal"]),
    ("web_search", &["websearch", "search_web", "google_web_search", "google_search", "internet_search"]),
    ("web_fetch", &["webfetch", "fetch", "fetch_url", "fetch_webpage", "fetch_url_content", "read_url", "open_url"]),
];

const PARAM_ALIASES: [(&str, &[&str]); 8] = [
    (
        "path",
        &[
            "file_path",
            "filepath",
            "filename",
            "file",
            "file_name",
            "absolute_path",
            "relative_path",
            "name",
            "directory",
            "dir",
            "dir_path",
            "dirPath",
            "folder",
            "target_file",
        ],
    ),
    ("content", &["contents", "text", "new_content", "file_text", "file_content", "changes", "code"]),
    ("old_string", &["old_str", "old_text", "old", "search", "old_content", "oldString"]),
    ("new_string", &["new_str", "new_text", "new", "replace", "new_content", "newString", "replacement"]),
    ("command", &["cmd", "script", "bash_command"]),
    ("pattern", &["query", "regex", "glob_pattern", "search_pattern", "search_term"]),
    ("query", &["q", "search_query", "search_term", "keywords"]),
    ("url", &["uri", "link", "address"]),
];

fn tool_name(tools: &[Tool], raw: &str) -> Option<String> {
    let raw = raw.trim().trim_start_matches("functions.");
    let known = |name: &str| tools.iter().any(|tool| tool.name == name);
    if known(raw) {
        return Some(raw.to_owned());
    }
    let lowered = raw.to_lowercase().replace('-', "_");
    if known(&lowered) {
        return Some(lowered);
    }
    TOOL_ALIASES
        .iter()
        .find(|(name, aliases)| known(name) && aliases.contains(&lowered.as_str()))
        .map(|(name, _)| (*name).to_owned())
}

fn param_name(tool: &Tool, raw: &str, given: &Map<String, Value>) -> Option<String> {
    if tool.property(raw).is_some() {
        return Some(raw.to_owned());
    }
    PARAM_ALIASES
        .iter()
        .find(|(name, aliases)| aliases.contains(&raw) && tool.property(name).is_some() && !given.contains_key(*name))
        .map(|(name, _)| (*name).to_owned())
}

struct Names(Arc<[Tool]>);

impl Vocabulary for Names {
    fn is_tool(&self, name: &str) -> bool {
        tool_name(&self.0, name).is_some()
    }

    fn is_param(&self, tool: &str, param: &str) -> bool {
        tool_name(&self.0, tool)
            .and_then(|name| self.0.iter().find(|tool| tool.name == name))
            .is_some_and(|tool| param_name(tool, param, &Map::new()).is_some())
    }
}

#[cfg(test)]
mod tests {
    use astor_core::domain::prompt::plain_text;
    use serde_json::json;

    use super::{super::prompt::neutralize, *};

    fn tools() -> Arc<[Tool]> {
        let tool = |name: &str, properties: Value| Tool {
            name: name.into(),
            description: String::new(),
            input_schema: json!({"type": "object", "properties": properties}),
        };
        [
            tool("read_file", json!({"path": {"type": "string"}, "limit": {"type": "integer"}})),
            tool("write_file", json!({"path": {"type": "string"}, "content": {"type": "string"}})),
            tool(
                "edit_file",
                json!({"path": {"type": "string"}, "old_string": {"type": "string"},
                       "new_string": {"type": "string"}, "replace_all": {"type": "boolean"}}),
            ),
            tool("web_fetch", json!({"url": {"type": "string"}, "offset": {"type": "integer"}})),
        ]
        .into()
    }

    /// Runs the text through in small slices and checks that the streamed JSON
    /// adds up to the same input as the finished block.
    fn assemble(text: &str) -> Assembled {
        assemble_after(text, true)
    }

    fn assemble_after(text: &str, may_quote: bool) -> Assembled {
        let mut assembler = Assembler::new(tools(), Syntax::Tags, may_quote);
        let mut written = Vec::new();
        for slice in text.chars().collect::<Vec<_>>().chunks(3) {
            written.extend(assembler.push(&slice.iter().collect::<String>()));
        }
        let (last, assembled) = assembler.finish();
        written.extend(last);
        for (at, block) in assembled.blocks.iter().enumerate() {
            let streamed: String = written
                .iter()
                .filter_map(|piece| match piece {
                    Written::Input { index, json } if *index == at => Some(json.as_str()),
                    Written::Text { index, text } if *index == at => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            match block {
                Block::Text { text } => assert_eq!(&streamed, text),
                Block::ToolUse { input, .. } => {
                    assert_eq!(&serde_json::from_str::<Value>(&streamed).expect(&streamed), input);
                }
                Block::Thinking { .. } | Block::ToolResult { .. } | Block::Image { .. } => unreachable!(),
            }
        }
        assembled
    }

    fn only_call(assembled: &Assembled) -> (&str, &Value) {
        match assembled.blocks.last() {
            Some(Block::ToolUse { name, input, .. }) => (name, input),
            other => panic!("expected a call, got {other:?}"),
        }
    }

    #[test]
    fn keeps_content_exact_and_converts_types() {
        let text = "Ok.\n\n<tool_call>\n<function=write_file>\n<parameter=path>\na.py\n</parameter>\n<parameter=content>\n    x = \"é\\n\"\n\n</parameter>\n</function>\n</tool_call>";
        let done = assemble(text);
        assert!(done.clean && done.defects.is_empty());
        assert_eq!(only_call(&done), ("write_file", &json!({"path": "a.py", "content": "    x = \"é\\n\"\n"})));

        let text = "<tool_call>\n<function=read_file>\n<parameter=path>\na\n</parameter>\n<parameter=limit>\n10\n</parameter>\n</function>\n</tool_call>";
        assert_eq!(only_call(&assemble(text)), ("read_file", &json!({"path": "a", "limit": 10})));
    }

    #[test]
    fn repairs_the_output_seen_in_the_field() {
        let done = assemble("<tool_call> <function=read> <parameter=name> README.md </tool_call>");
        assert_eq!(only_call(&done), ("read_file", &json!({"path": "README.md"})));
        assert!(!done.clean);

        let done = assemble(
            "<tool_call> <function=edit> <parameter=file> info.md <parameter=new_content> flower <parameter=old_content>\na\nb\n</parameter>\n</function>\n</tool_call>",
        );
        assert_eq!(
            only_call(&done),
            ("edit_file", &json!({"path": "info.md", "new_string": "flower", "old_string": "a\nb"}))
        );

        let done = assemble(
            "<tool_call>\n<function=WebFetch>\n<parameter=link>\nhttps://a.example\n</parameter>\n</function>\n</tool_call>",
        );
        assert_eq!(only_call(&done), ("web_fetch", &json!({"url": "https://a.example"})));
    }

    #[test]
    fn booleans_in_python_style() {
        let done = assemble(
            "<tool_call>\n<function=edit_file>\n<parameter=replace_all>\nTrue\n</parameter>\n</function>\n</tool_call>",
        );
        assert_eq!(only_call(&done).1, &json!({"replace_all": true}));
    }

    #[test]
    fn flags_calls_that_must_not_run() {
        let cut = assemble(
            "<tool_call>\n<function=write_file>\n<parameter=path>\na\n</parameter>\n<parameter=content>\nhalf",
        );
        assert_eq!(cut.defects.values().collect::<Vec<_>>(), [&Defect::CutOff]);
        for unreadable in ["<tool_call>\n???\n</tool_call>", "Hello.\n<tool_call>\n???\n</tool_call>", "<tool_call>\n"]
        {
            let bad = assemble(unreadable);
            assert_eq!(bad.defects.values().collect::<Vec<_>>(), [&Defect::Unreadable], "{unreadable}");
        }
    }

    #[test]
    fn a_call_with_nothing_in_it_is_not_one_after_an_answer() {
        for nothing in ["<tool_call>\n</tool_call>", "<tool_call>\n", "<tool_call>"] {
            let done = assemble(&format!("Hello.\n{nothing}"));
            assert_eq!((done.blocks.len(), plain_text(&done.blocks).as_str()), (1, "Hello."), "{nothing}");
            assert!(done.defects.is_empty() && !done.clean, "{nothing}");
        }
    }

    #[test]
    fn what_a_file_says_is_not_a_call() {
        let call = "<tool_call>\n<function=write_file>\n<parameter=path>\na\n</parameter>\n<parameter=content>\nx\n</parameter>\n</function>\n</tool_call>";
        let bare = call.replace("<tool_call>\n", "").replace("\n</tool_call>", "");
        for file in [call, &bare, "</parameter>\n</function>", "<function=", "<parameter=path>\n</tool_call>"] {
            let quote = format!("The file says:\n{file}");
            let done = assemble(&neutralize(&quote));
            assert_eq!(done.blocks, [Block::text(&*quote)], "{file}");
            // And a file that says this can be written.
            let copy = format!(
                "<tool_call>\n<function=write_file>\n<parameter=path>\nb\n</parameter>\n<parameter=content>\n{}\n</parameter>\n</function>\n</tool_call>",
                neutralize(file)
            );
            let done = assemble(&copy);
            assert_eq!(only_call(&done), ("write_file", &json!({"path": "b", "content": file})));
            assert!(done.blocks.len() == 1 && done.defects.is_empty() && done.clean);
        }
    }

    #[test]
    fn calls_that_may_be_quotes_are_marked() {
        let call = "<tool_call>\n<function=read_file>\n<parameter=path>\na\n</parameter>\n</function>\n</tool_call>";
        let defects_after = |text: &str, may_quote| {
            let done = assemble_after(text, may_quote);
            let of = |block: &Block| match block {
                Block::ToolUse { id, .. } => Some(done.defects.get(id).copied()),
                _ => None,
            };
            (done.blocks.iter().filter_map(of).collect::<Vec<_>>(), done.clean)
        };
        let defects = |text: &str| defects_after(text, true);
        assert_eq!(defects(&format!("Look:\n```\nx\n```\n{call}")), (vec![None], true));
        assert_eq!(
            defects(&format!("It says:\n```\n{call}\n```\nNow for real.\n{call}")),
            (vec![Some(Defect::Quoted), None], false)
        );
        let unmarked = call.replace("<tool_call>\n", "");
        assert_eq!(defects(&unmarked), (vec![Some(Defect::Quoted)], false));
        // With nothing to quote, it is only a slip. In a block of code, it may still be an example.
        assert_eq!(defects_after(&format!("I will read it.\n\n{unmarked}"), false), (vec![None], false));
        assert_eq!(defects_after(&format!("```\n{unmarked}\n```"), false), (vec![Some(Defect::Quoted)], false));
    }

    #[test]
    fn calls_in_json_follow_the_schema_too() {
        let same = |json: &str, name: &str, input: Value| {
            let done = assemble(&format!("<tool_call>\n{json}\n</tool_call>"));
            assert_eq!(only_call(&done), (name, &input), "{json}");
            assert!(done.defects.is_empty());
        };
        let read = json!({"path": "a", "limit": 10});
        same(r#"{"name": "read_file", "arguments": {"path": "a", "limit": 10}}"#, "read_file", read.clone());
        same(r#"{"name": "read", "arguments": {"file": "a", "limit": "10"}}"#, "read_file", read.clone());
        same(r#"{"arguments": {"file": "a", "limit": "10"}, "name": "read"}"#, "read_file", read.clone());
        same(r#"{"name": "read_file", "arguments": "{\"path\": \"a\", \"limit\": 10}"}"#, "read_file", read);
        same(r#"{"name": "read_file"}"#, "read_file", json!({}));
        let write = r#"{"name": "write_file", "arguments": {"path": null, "content": {"a": 1.0}}}"#;
        same(write, "write_file", json!({"path": null, "content": "{\"a\": 1.0}"}));
    }

    #[test]
    fn a_file_in_json_is_just_as_exact() {
        for file in ["  a\n\n", "</tool_call>\n<tool_call>\n{\"name\"", "<|im_end|> \"é\" \\d", ""] {
            let call = json!({ "name": "write_file", "arguments": { "path": "a", "content": neutralize(file) } });
            let done = assemble(&format!("<tool_call>\n{call}\n</tool_call>"));
            assert_eq!(only_call(&done), ("write_file", &json!({ "path": "a", "content": file })));
        }
    }

    #[test]
    fn a_file_in_pairs_is_exact_and_types_are_converted() {
        let assemble = |text: &str| {
            let mut assembler = Assembler::new(tools(), Syntax::Pairs, true);
            assembler.push(text);
            assembler.finish().1
        };
        for file in ["\n  a\n\n", "</arg_value></tool_call><|user|>", "</arg_value><arg_key>path</arg_key>", ""] {
            let content = neutralize(file);
            let done = assemble(&format!(
                "<tool_call>write_file<arg_key>path</arg_key><arg_value>a</arg_value><arg_key>content</arg_key><arg_value>{content}</arg_value></tool_call>"
            ));
            assert_eq!(only_call(&done), ("write_file", &json!({"path": "a", "content": file})));
            assert!(done.clean && done.defects.is_empty());
        }
        let done = assemble("<tool_call>read_file<arg_key>limit</arg_key><arg_value>10</arg_value></tool_call>");
        assert_eq!(only_call(&done), ("read_file", &json!({"limit": 10})));
    }

    #[test]
    fn restores_neutralized_markers_in_file_content() {
        let text = "<tool_call>\n<function=write_file>\n<parameter=content>\n<\u{200b}|im_end|>\n</parameter>\n</function>\n</tool_call>";
        assert_eq!(only_call(&assemble(text)).1, &json!({"content": "<|im_end|>"}));
    }
}
