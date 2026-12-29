//! The tools offered to the model, and what each one can do.

use std::sync::Arc;

use astor_protocol::{LONGEST_COMMAND_SECONDS, tool};
use serde::Serialize;
use serde_json::{Value, json};

use crate::domain::{conversation::Mode, prompt::Tool};

const DEFAULT_COMMAND_SECONDS: u64 = 120;

/// The most that a tool can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    Edit,
    #[serde(rename = "run")]
    Execute,
    /// Reaches the internet, and changes nothing there.
    Web,
    /// Puts something before the user, and touches nothing else.
    Show,
    /// Finds what was said in other conversations.
    Recall,
}

/// Where the agent may look, besides the folder that it works in.
#[derive(Debug, Clone, Copy)]
pub struct Reach {
    pub internet: bool,
    pub conversations: bool,
}

/// Every tool there is. What is not here does not exist for the agent, whatever
/// a model calls for.
pub struct ToolRegistry(Vec<(Tool, Access)>);

impl ToolRegistry {
    pub fn new(tools: impl IntoIterator<Item = (Tool, Access)>) -> Self {
        Self(tools.into_iter().collect())
    }

    /// The ones that take the runner, or nothing at all.
    pub fn builtin() -> Self {
        Self::new(builtin())
    }

    /// And the ones that take somebody who paints.
    #[must_use]
    pub fn with_pictures(self) -> Self {
        Self::new(self.0.into_iter().chain(pictures()))
    }

    /// And the ones that take a browser.
    #[must_use]
    pub fn with_web(self) -> Self {
        Self::new(self.0.into_iter().chain(web()))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Tool, Access)> {
        self.0.iter().map(|(tool, access)| (tool, *access))
    }

    pub fn offered(&self, mode: Mode, reach: Reach) -> Arc<[Tool]> {
        let is_offered = |access| match access {
            Access::Read | Access::Show => true,
            Access::Web => reach.internet,
            Access::Recall => reach.conversations,
            Access::Edit | Access::Execute => mode != Mode::Plan,
        };
        self.iter().filter(|(_, access)| is_offered(*access)).map(|(tool, _)| tool.clone()).collect()
    }

    /// `None` for a tool that does not exist.
    pub fn access(&self, name: &str) -> Option<Access> {
        self.iter().find(|(tool, _)| tool.name == name).map(|(_, access)| access)
    }

    /// Explains what is wrong with a call in words the model can act on.
    pub fn validate(&self, mode: Mode, reach: Reach, name: &str, input: &Value) -> Result<(), String> {
        let tools = self.offered(mode, reach);
        let Some(tool) = tools.iter().find(|tool| tool.name == name) else {
            let names: Vec<_> = tools.iter().map(|tool| tool.name.as_str()).collect();
            return Err(format!("The function {name} is not available. Available functions: {}.", names.join(", ")));
        };
        for required in tool.required() {
            match input.get(required) {
                None => {
                    return Err(format!("The required parameter {required} is missing. Call {name} again with it."));
                }
                Some(Value::String(text))
                    if text.trim().is_empty() && !["content", "new_string"].contains(&required) =>
                {
                    return Err(format!("The parameter {required} is empty."));
                }
                Some(_) => {}
            }
        }
        for (key, value) in input.as_object().into_iter().flatten() {
            let schema = tool.property(key);
            let choices = schema.and_then(|schema| schema.get("enum")).and_then(Value::as_array);
            if let Some(choices) = choices.filter(|choices| !choices.contains(value)) {
                let names: Vec<_> = choices.iter().filter_map(Value::as_str).collect();
                return Err(format!("The parameter {key} must be one of these: {}.", names.join(", ")));
            }
            let expected = schema.and_then(|schema| schema.get("type")).and_then(Value::as_str);
            let fits = match expected {
                Some("integer") => value.is_u64(),
                Some("boolean") => value.is_boolean(),
                Some("string") => value.is_string(),
                _ => true,
            };
            if !fits {
                return Err(format!("The parameter {key} must be a valid {}.", expected.unwrap_or("value")));
            }
        }
        Ok(())
    }
}

/// Seconds that a command may take.
pub fn time_limit(input: &Value) -> u64 {
    let asked = input.get("timeout_seconds").and_then(Value::as_u64);
    asked.unwrap_or(DEFAULT_COMMAND_SECONDS).clamp(1, LONGEST_COMMAND_SECONDS)
}

#[allow(clippy::needless_pass_by_value, reason = "as json! gives them")]
fn tool(access: Access, name: &str, description: &str, properties: Value, required: Value) -> (Tool, Access) {
    let input_schema = json!({ "type": "object", "properties": properties, "required": required });
    (Tool { name: name.into(), description: description.into(), input_schema }, access)
}

fn pictures() -> [(Tool, Access); 2] {
    let caption = json!({"type": "string", "description": "One sentence for the user, in their language, shown under the picture."});
    let last_step = json!({"type": "boolean", "description": "true if the user only wants the picture. false if you have to do something else after it, such as a page that shows it."});
    [
        tool(
            Access::Edit,
            tool::CREATE_IMAGE,
            "Paint a new picture: a photo, a painting, a poster, an illustration. It takes minutes, so do it only if the user asks for one of those. Icons, logos, charts, and simple drawings go in an .svg file with write_file, and diagrams in draw_diagram.",
            json!({
                "path": {"type": "string", "description": "Where to save it, such as beach.png."},
                "prompt": {"type": "string", "description": "What to paint, in English and in detail: the subject, the place, the light, the colors, the style. Words to be written in the picture go in double quotes, in the language of the user."},
                "shape": {"type": "string", "enum": ["square", "wide", "tall"], "description": "tall for a phone or a poster, wide for a computer or the top of a page."},
                "caption": caption,
                "last_step": last_step
            }),
            json!(["path", "prompt", "shape", "caption", "last_step"]),
        ),
        tool(
            Access::Edit,
            tool::EDIT_IMAGE,
            "Change a photo or another picture that is already there: a color, some words, the background, something to add or to take away. It takes minutes, and the original stays as it is. An .svg is changed with edit_file.",
            json!({
                "picture": {"type": "string", "description": "The picture to change: its path, or its name if the user sent it, such as Picture 1."},
                "path": {"type": "string", "description": "Where to save the new one, such as beach-pink.png."},
                "prompt": {"type": "string", "description": "What to change, as an order in English that names each thing: Make the sky pink. Keep everything else as it is. Words to be written in the picture go in double quotes."},
                "caption": caption,
                "last_step": last_step
            }),
            json!(["picture", "path", "prompt", "caption", "last_step"]),
        ),
    ]
}

fn web() -> [(Tool, Access); 2] {
    [
        tool(
            Access::Web,
            tool::WEB_SEARCH,
            "Search the internet. For news, releases, versions, prices, people, and anything else that you do not know or that may have changed. Returns titles, addresses, dates, and excerpts of pages.",
            json!({"query": {"type": "string", "description": "What to look for, in a few words, as typed in a search engine. If you are asked what you think of something, or whether it is good, end it with the word for reviews in the language of the user: review, crítica, reseña. If it needs a year, take it from <context>."}}),
            json!(["query"]),
        ),
        tool(
            Access::Web,
            tool::WEB_FETCH,
            "Read a page of the internet. For when the excerpts of a search are not enough, or the user gives an address. Long pages come in parts, and the first one is usually enough.",
            json!({
                "url": {"type": "string", "description": "Address of the page, copied exactly from the user or from a search."},
                "offset": {"type": "integer", "description": "Where to continue, as told at the end of the part before."}
            }),
            json!(["url"]),
        ),
    ]
}

fn builtin() -> [(Tool, Access); 10] {
    let time_limit =
        format!("Time limit in seconds: {DEFAULT_COMMAND_SECONDS} by default, {LONGEST_COMMAND_SECONDS} at most.");
    [
        tool(
            Access::Read,
            tool::READ_FILE,
            "Read a text file. Long files come in pages: use offset to continue.",
            json!({
                "path": {"type": "string", "description": "File path, relative to the working folder."},
                "offset": {"type": "integer", "description": "First line to read, starting at 1."},
                "limit": {"type": "integer", "description": "Maximum number of lines to read."}
            }),
            json!(["path"]),
        ),
        tool(
            Access::Read,
            tool::LIST_DIRECTORY,
            "List the files and folders inside a folder.",
            json!({"path": {"type": "string", "description": "Folder path. Defaults to the working folder."}}),
            json!([]),
        ),
        tool(
            Access::Read,
            tool::FIND_FILES,
            "Find files by name.",
            json!({
                "pattern": {"type": "string", "description": "Glob such as *.py or src/**/*.ts, or part of the name."},
                "path": {"type": "string", "description": "Folder to look in. Defaults to the working folder."}
            }),
            json!(["pattern"]),
        ),
        tool(
            Access::Read,
            tool::SEARCH_FILES,
            "Search inside files with a regular expression. Returns lines as path:line: text.",
            json!({
                "pattern": {"type": "string", "description": "Regular expression, case-insensitive."},
                "path": {"type": "string", "description": "Folder or file to search. Defaults to the working folder."},
                "glob": {"type": "string", "description": "Only search files whose name matches, such as *.py."}
            }),
            json!(["pattern"]),
        ),
        tool(
            Access::Edit,
            tool::EDIT_FILE,
            "Change part of an existing file by replacing one piece of text with another.",
            json!({
                "path": {"type": "string", "description": "File path, relative to the working folder."},
                "old_string": {"type": "string", "description": "Text to replace, copied exactly from the file, with enough lines to be unique."},
                "new_string": {"type": "string", "description": "Text to put in its place."},
                "replace_all": {"type": "boolean", "description": "Replace every occurrence instead of just one."}
            }),
            json!(["path", "old_string", "new_string"]),
        ),
        tool(
            Access::Edit,
            tool::WRITE_FILE,
            "Create a file, or replace everything in an existing one. The content must be complete.",
            json!({
                "path": {"type": "string", "description": "File path, relative to the working folder."},
                "content": {"type": "string", "description": "The full content of the file."}
            }),
            json!(["path", "content"]),
        ),
        tool(
            Access::Edit,
            tool::DELETE_FILE,
            "Delete one file.",
            json!({"path": {"type": "string", "description": "File path, relative to the working folder."}}),
            json!(["path"]),
        ),
        tool(
            Access::Execute,
            tool::RUN_COMMAND,
            "Run a bash command in the working folder and return its output. For tests, scripts, git, and builds. Never use it to read, create, or edit files.",
            json!({
                "command": {"type": "string", "description": "The command. It cannot ask for input."},
                "timeout_seconds": {"type": "integer", "description": time_limit}
            }),
            json!(["command"]),
        ),
        tool(
            Access::Show,
            tool::DRAW_DIAGRAM,
            "Draw a diagram for the user to see: a flowchart, a sequence, classes, states, tables, a timeline, a mind map, a pie chart. The app draws it at once. Not for a picture of something, such as an animal: that goes in an .svg file.",
            json!({
                "mermaid": {"type": "string", "description": "The diagram in Mermaid, with each text in double quotes. No colors or styles: the app chooses them."},
                "last_step": {"type": "boolean", "description": "true if the user only wants the diagram, which ends your answer. false if you have something else to say or to do after it."}
            }),
            json!(["mermaid"]),
        ),
        tool(
            Access::Recall,
            tool::SEARCH_CONVERSATIONS,
            "Find what the user and you said in other conversations. For when the user asks if you remember something, or speaks of something from before that is not in this one, such as \"what did we decide about the logo?\". Not for files, and not for facts about the world.",
            json!({"query": {"type": "string", "description": "What to look for, as a question or in a few words, in the language of the user."}}),
            json!(["query"]),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERYWHERE: Reach = Reach { internet: true, conversations: true };

    #[test]
    fn commands_do_not_run_for_ever() {
        assert_eq!(time_limit(&json!({})), 120);
        assert_eq!(time_limit(&json!({"timeout_seconds": 600})), 600);
        assert_eq!(time_limit(&json!({"timeout_seconds": 999_999})), LONGEST_COMMAND_SECONDS);
        assert_eq!(time_limit(&json!({"timeout_seconds": 0})), 1);
    }

    #[test]
    fn plan_mode_offers_no_way_to_write() {
        let tools = ToolRegistry::builtin().with_web();
        let writes = |tool: &Tool| matches!(tools.access(&tool.name), Some(Access::Edit | Access::Execute));
        assert!(!tools.offered(Mode::Plan, EVERYWHERE).iter().any(writes));
        assert_eq!((tools.offered(Mode::Plan, EVERYWHERE).len(), tools.offered(Mode::Ask, EVERYWHERE).len()), (8, 12));
        assert_eq!(tools.access("fly"), None);
    }

    #[test]
    fn the_internet_is_there_only_with_a_browser_and_if_the_user_wants_it() {
        let offline = Reach { internet: false, ..EVERYWHERE };
        let has_web =
            |tools: &ToolRegistry, reach| tools.offered(Mode::Ask, reach).iter().any(|tool| tool.name == "web_search");
        let tools = ToolRegistry::builtin().with_web();
        assert!(has_web(&tools, EVERYWHERE) && !has_web(&tools, offline));
        assert!(!has_web(&ToolRegistry::builtin(), EVERYWHERE));
        let search = json!({"query": "doom"});
        assert!(tools.validate(Mode::Plan, EVERYWHERE, "web_search", &search).is_ok());
        assert!(tools.validate(Mode::Auto, offline, "web_search", &search).unwrap_err().contains("not available"));
        // One has nothing to do with the other.
        assert!(tools.validate(Mode::Plan, offline, "search_conversations", &search).is_ok());
        let alone = Reach { conversations: false, ..EVERYWHERE };
        assert!(has_web(&tools, alone) && tools.validate(Mode::Plan, alone, "search_conversations", &search).is_err());
    }

    #[test]
    fn a_picture_says_all_that_there_is_to_say_before_it_is_painted() {
        let tools = ToolRegistry::builtin().with_pictures();
        assert_eq!(
            tools.offered(Mode::Plan, EVERYWHERE).len(),
            ToolRegistry::builtin().offered(Mode::Plan, EVERYWHERE).len()
        );
        let asked =
            json!({"path": "a.png", "prompt": "A cat", "shape": "wide", "caption": "Um gato", "last_step": true});
        let check = |input: &Value| tools.validate(Mode::Ask, EVERYWHERE, "create_image", input);
        assert_eq!(check(&asked), Ok(()));
        let mut unclear = asked.clone();
        unclear["shape"] = json!("landscape");
        assert!(check(&unclear).unwrap_err().ends_with("must be one of these: square, wide, tall."));
        unclear.as_object_mut().unwrap().remove("last_step");
        assert!(check(&unclear).unwrap_err().contains("last_step is missing"));
    }

    #[test]
    fn validation_explains_the_problem() {
        let tools = ToolRegistry::builtin();
        let error = |name: &str, input: Value| tools.validate(Mode::Ask, EVERYWHERE, name, &input).unwrap_err();
        assert!(error("write_file", json!({"path": "a"})).contains("content is missing"));
        assert!(error("read_file", json!({"path": "a", "offset": "x"})).contains("offset must be a valid integer"));
        assert!(error("fly", json!({})).contains("Available functions: read_file"));
        let empty = json!({"path": "a", "content": ""});
        assert!(tools.validate(Mode::Ask, EVERYWHERE, "write_file", &empty).is_ok());
        assert!(tools.validate(Mode::Plan, EVERYWHERE, "write_file", &empty).is_err());
    }
}
