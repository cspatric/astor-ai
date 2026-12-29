//! What Astor says over HTTP to the parts of it that touch the outside: the
//! runner, which works with files, the browser, which reaches the internet, and
//! the painter, which takes the whole graphics card.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod painting;
pub mod secrets;
pub mod web;

pub mod tool {
    pub const LIST_DIRECTORY: &str = "list_directory";
    pub const READ_FILE: &str = "read_file";
    pub const WRITE_FILE: &str = "write_file";
    pub const EDIT_FILE: &str = "edit_file";
    pub const DELETE_FILE: &str = "delete_file";
    pub const SEARCH_FILES: &str = "search_files";
    pub const FIND_FILES: &str = "find_files";
    pub const RUN_COMMAND: &str = "run_command";
    pub const DRAW_DIAGRAM: &str = "draw_diagram";
    pub const SEARCH_CONVERSATIONS: &str = "search_conversations";
    pub const CREATE_IMAGE: &str = "create_image";
    pub const EDIT_IMAGE: &str = "edit_image";
    /// As Anthropic calls its own, which do the same.
    pub const WEB_SEARCH: &str = "web_search";
    pub const WEB_FETCH: &str = "web_fetch";
}

/// The longest time that a command may take, whatever was asked for.
pub const LONGEST_COMMAND_SECONDS: u64 = 1800;

/// A tool call, already validated against the schema of the tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRequest {
    pub workspace: String,
    pub name: String,
    pub input: Value,
    #[serde(default = "default_output_chars")]
    pub max_output_bytes: usize,
    /// The change that the user saw and agreed to. If the file moved on since
    /// then and the change would be another one, nothing is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<FileChange>,
    /// Show nothing of what is in the files that keep secrets.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_secrets: bool,
    /// What came out of a call that somebody else carries out and that leaves a
    /// file here: a picture.
    #[serde(default, with = "opt_base64", skip_serializing_if = "Option::is_none")]
    pub made: Option<Vec<u8>>,
}

fn default_output_chars() -> usize {
    20_000
}

/// What the model reads back, plus the file change (if any) for diffs and undo.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutcome {
    pub content: String,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<FileChange>,
}

impl ToolOutcome {
    pub fn ok(content: impl Into<String>) -> Self {
        Self { content: content.into(), is_error: false, change: None }
    }

    pub fn error(content: impl Into<String>) -> Self {
        Self { content: content.into(), is_error: true, change: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Create,
    Update,
    Delete,
}

impl ChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

/// Full before/after snapshots, so any edit can be shown as a diff and undone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// Path relative to the workspace, as shown to the user.
    pub path: String,
    pub kind: ChangeKind,
    #[serde(default, with = "opt_base64", skip_serializing_if = "Option::is_none")]
    pub before: Option<Vec<u8>>,
    #[serde(default, with = "opt_base64", skip_serializing_if = "Option::is_none")]
    pub after: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevertRequest {
    pub workspace: String,
    pub change: FileChange,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandRequest {
    pub workspace: String,
    pub command: String,
    pub timeout_seconds: u64,
}

/// One NDJSON line of a running command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandEvent {
    Output { data: String },
    Exit { code: Option<i32>, timed_out: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderListing {
    pub path: String,
    pub parent: Option<String>,
    pub folders: Vec<Folder>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    pub path: String,
    /// Has a `.git`, `Cargo.toml`, `package.json`, or similar at its top level.
    pub is_project: bool,
}

/// Facts about a workspace that go into the model's context.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub path: String,
    pub entries: Vec<String>,
    pub instructions: Option<WorkspaceInstructions>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceInstructions {
    pub file: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

mod base64_text {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD.decode(String::deserialize(d)?).map_err(D::Error::custom)
    }
}

mod opt_base64 {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    #[allow(clippy::ref_option)]
    pub fn serialize<S: Serializer>(value: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => s.serialize_str(&STANDARD.encode(bytes)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        Option::<String>::deserialize(d)?.map(|text| STANDARD.decode(text).map_err(D::Error::custom)).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_change_round_trips_binary_content() {
        let change = FileChange {
            path: "a.bin".into(),
            kind: ChangeKind::Delete,
            before: Some(vec![0, 159, 146, 150]),
            after: None,
        };
        let json = serde_json::to_string(&change).unwrap();
        assert_eq!(serde_json::from_str::<FileChange>(&json).unwrap(), change);
    }

    #[test]
    fn a_request_without_approval_does_not_mention_it() {
        let json = r#"{"workspace":"","name":"read_file","input":{},"max_output_bytes":5}"#;
        let request: ToolRequest = serde_json::from_str(json).unwrap();
        assert_eq!(request.approved, None);
        assert_eq!(serde_json::to_string(&request).unwrap(), json);
    }
}
