//! The tools offered to the model, and who has to agree before each one runs.

use std::sync::{Arc, LazyLock};

use astor_protocol::{LONGEST_COMMAND_SECONDS, tool};
use serde_json::{Value, json};

use crate::domain::{
    conversation::Mode,
    message::{Call, Defect},
    prompt::Tool,
};

const DEFAULT_COMMAND_SECONDS: u64 = 120;
/// Editors and git run what these folders say, on the user's computer and
/// without asking. That makes them a way out of the runner's container.
const RUN_BY_OTHERS: [&str; 3] = [".vscode", ".idea", ".husky"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Edit,
    Execute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Granted,
    AskUser,
    Forbidden,
}

static ALL: LazyLock<Arc<[Tool]>> = LazyLock::new(|| {
    let tool = |name: &str, description: &str, properties: Value, required: Value| Tool {
        name: name.into(),
        description: description.into(),
        input_schema: json!({ "type": "object", "properties": properties, "required": required }),
    };
    let time_limit =
        format!("Time limit in seconds: {DEFAULT_COMMAND_SECONDS} by default, {LONGEST_COMMAND_SECONDS} at most.");
    [
        tool(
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
            tool::LIST_DIRECTORY,
            "List the files and folders inside a folder.",
            json!({"path": {"type": "string", "description": "Folder path. Defaults to the working folder."}}),
            json!([]),
        ),
        tool(
            tool::FIND_FILES,
            "Find files by name.",
            json!({
                "pattern": {"type": "string", "description": "Glob such as *.py or src/**/*.ts, or part of the name."},
                "path": {"type": "string", "description": "Folder to look in. Defaults to the working folder."}
            }),
            json!(["pattern"]),
        ),
        tool(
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
            tool::WRITE_FILE,
            "Create a file, or replace everything in an existing one. The content must be complete.",
            json!({
                "path": {"type": "string", "description": "File path, relative to the working folder."},
                "content": {"type": "string", "description": "The full content of the file."}
            }),
            json!(["path", "content"]),
        ),
        tool(
            tool::DELETE_FILE,
            "Delete one file.",
            json!({"path": {"type": "string", "description": "File path, relative to the working folder."}}),
            json!(["path"]),
        ),
        tool(
            tool::RUN_COMMAND,
            "Run a bash command in the working folder and return its output. For tests, scripts, git, and builds. Never use it to read, create, or edit files.",
            json!({
                "command": {"type": "string", "description": "The command. It cannot ask for input."},
                "timeout_seconds": {"type": "integer", "description": time_limit}
            }),
            json!(["command"]),
        ),
    ]
    .into()
});

static READ_ONLY: LazyLock<Arc<[Tool]>> =
    LazyLock::new(|| ALL.iter().filter(|tool| access(&tool.name) == Access::Read).cloned().collect());

pub fn offered(mode: Mode) -> Arc<[Tool]> {
    if mode == Mode::Plan { READ_ONLY.clone() } else { ALL.clone() }
}

pub fn access(name: &str) -> Access {
    match name {
        tool::RUN_COMMAND => Access::Execute,
        tool::WRITE_FILE | tool::EDIT_FILE | tool::DELETE_FILE => Access::Edit,
        _ => Access::Read,
    }
}

/// Seconds that a command may take.
pub fn time_limit(input: &Value) -> u64 {
    let asked = input.get("timeout_seconds").and_then(Value::as_u64);
    asked.unwrap_or(DEFAULT_COMMAND_SECONDS).clamp(1, LONGEST_COMMAND_SECONDS)
}

/// Who has to agree before a call runs. `file` is the one that an edit would
/// change.
pub fn permission(mode: Mode, call: &Call, file: Option<&str>, allowed_commands: &[String]) -> Permission {
    let access = access(&call.name);
    if access == Access::Read {
        return Permission::Granted;
    }
    if mode == Mode::Plan {
        return Permission::Forbidden;
    }
    let granted = call.defect != Some(Defect::Quoted)
        && match (access, mode) {
            (_, Mode::Auto) => true,
            (Access::Edit, Mode::AcceptEdits) => !file.is_some_and(is_run_by_others),
            // Exact match only: a prefix rule would let "npm test; rm -rf ." through.
            (Access::Execute, _) => {
                let command = call.input.get("command").and_then(Value::as_str).unwrap_or_default().trim();
                allowed_commands.iter().any(|allowed| allowed == command)
            }
            _ => false,
        };
    if granted { Permission::Granted } else { Permission::AskUser }
}

fn is_run_by_others(file: &str) -> bool {
    file.split('/').any(|part| RUN_BY_OTHERS.iter().any(|folder| part.eq_ignore_ascii_case(folder)))
}

/// Explains what is wrong with a call in words the model can act on.
pub fn validate(tools: &[Tool], name: &str, input: &Value) -> Result<(), String> {
    let Some(tool) = tools.iter().find(|tool| tool.name == name) else {
        let names: Vec<_> = tools.iter().map(|tool| tool.name.as_str()).collect();
        return Err(format!("The function {name} is not available. Available functions: {}.", names.join(", ")));
    };
    for required in tool.required() {
        match input.get(required) {
            None => return Err(format!("The required parameter {required} is missing. Call {name} again with it.")),
            Some(Value::String(text)) if text.trim().is_empty() && !["content", "new_string"].contains(&required) => {
                return Err(format!("The parameter {required} is empty."));
            }
            Some(_) => {}
        }
    }
    for (key, value) in input.as_object().into_iter().flatten() {
        let expected = tool.property(key).and_then(|schema| schema.get("type")).and_then(Value::as_str);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, input: Value) -> Call {
        Call { id: "1".into(), name: name.into(), input, defect: None }
    }

    #[test]
    fn permissions_follow_the_mode() {
        let table = [
            (Mode::Plan, tool::READ_FILE, Permission::Granted),
            (Mode::Plan, tool::WRITE_FILE, Permission::Forbidden),
            (Mode::Plan, tool::RUN_COMMAND, Permission::Forbidden),
            (Mode::Ask, tool::READ_FILE, Permission::Granted),
            (Mode::Ask, tool::EDIT_FILE, Permission::AskUser),
            (Mode::Ask, tool::RUN_COMMAND, Permission::AskUser),
            (Mode::AcceptEdits, tool::DELETE_FILE, Permission::Granted),
            (Mode::AcceptEdits, tool::RUN_COMMAND, Permission::AskUser),
            (Mode::Auto, tool::RUN_COMMAND, Permission::Granted),
        ];
        for (mode, name, expected) in table {
            let call = call(name, json!({"command": "npm test"}));
            assert_eq!(permission(mode, &call, None, &[]), expected, "{mode:?} {name}");
        }
    }

    #[test]
    fn some_edits_are_asked_about_even_when_edits_are_accepted() {
        let call = call(tool::WRITE_FILE, json!({"path": "docs/link"}));
        let asked = |mode, file| permission(mode, &call, Some(file), &[]) == Permission::AskUser;
        assert!(asked(Mode::AcceptEdits, ".vscode/tasks.json") && asked(Mode::AcceptEdits, "web/.Husky/pre-commit"));
        assert!(!asked(Mode::AcceptEdits, "src/vscode.rs") && !asked(Mode::Auto, ".vscode/tasks.json"));
    }

    #[test]
    fn what_may_be_a_quote_never_runs_by_itself() {
        let quoted = |name| Call { defect: Some(Defect::Quoted), ..call(name, json!({"command": "npm test"})) };
        let check = |mode, name| permission(mode, &quoted(name), Some("a.md"), &["npm test".to_owned()]);
        assert_eq!(check(Mode::Auto, tool::RUN_COMMAND), Permission::AskUser);
        assert_eq!(check(Mode::Ask, tool::RUN_COMMAND), Permission::AskUser);
        assert_eq!(check(Mode::AcceptEdits, tool::DELETE_FILE), Permission::AskUser);
        assert_eq!(check(Mode::Plan, tool::DELETE_FILE), Permission::Forbidden);
        assert_eq!(check(Mode::Ask, tool::READ_FILE), Permission::Granted);
    }

    #[test]
    fn commands_do_not_run_for_ever() {
        assert_eq!(time_limit(&json!({})), 120);
        assert_eq!(time_limit(&json!({"timeout_seconds": 600})), 600);
        assert_eq!(time_limit(&json!({"timeout_seconds": 999_999})), LONGEST_COMMAND_SECONDS);
        assert_eq!(time_limit(&json!({"timeout_seconds": 0})), 1);
    }

    #[test]
    fn remembered_commands_match_exactly() {
        let allowed = ["npm test".to_owned()];
        let check = |command: &str| {
            permission(Mode::Ask, &call(tool::RUN_COMMAND, json!({ "command": command })), None, &allowed)
        };
        assert_eq!(check("npm test"), Permission::Granted);
        assert_eq!(check("npm test; rm -rf ."), Permission::AskUser);
    }

    #[test]
    fn plan_mode_offers_no_way_to_write() {
        assert!(offered(Mode::Plan).iter().all(|tool| access(&tool.name) == Access::Read));
        assert_eq!(offered(Mode::Ask).len(), 8);
    }

    #[test]
    fn validation_explains_the_problem() {
        let tools = offered(Mode::Ask);
        let error = |name: &str, input: Value| validate(&tools, name, &input).unwrap_err();
        assert!(error("write_file", json!({"path": "a"})).contains("content is missing"));
        assert!(error("read_file", json!({"path": "a", "offset": "x"})).contains("offset must be a valid integer"));
        assert!(error("fly", json!({})).contains("Available functions: read_file"));
        assert!(validate(&tools, "write_file", &json!({"path": "a", "content": ""})).is_ok());
    }
}
