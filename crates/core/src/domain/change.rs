//! Changes made to files, kept whole so that any of them can be reverted.

use astor_protocol::FileChange;
use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::domain::{
    diff::{self, DiffStat},
    message::ChangeSummary,
};

/// A change without the contents of the file, which may be large.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ListedChange {
    #[serde(flatten)]
    pub summary: ChangeSummary,
    pub created_at: Timestamp,
    pub reverted_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub listed: ListedChange,
    pub workspace: String,
    pub file: FileChange,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewChange {
    pub conversation_id: Uuid,
    pub tool_use_id: String,
    pub workspace: String,
    pub file: FileChange,
    pub stat: DiffStat,
}

/// Many changes as one patch per file, from how it was before the first to how
/// it is after the last, so that corrected mistakes do not show up.
pub fn as_patch(changes: impl IntoIterator<Item = FileChange>) -> String {
    let mut files: Vec<FileChange> = Vec::new();
    for change in changes {
        match files.iter_mut().find(|file| file.path == change.path) {
            Some(file) => file.after = change.after,
            None => files.push(change),
        }
    }
    let patches: Vec<String> =
        files.iter().map(|file| diff::patch(&file.path, file.before.as_deref(), file.after.as_deref())).collect();
    patches.join("\n")
}

#[cfg(test)]
mod tests {
    use astor_protocol::ChangeKind;

    use super::*;

    fn change(path: &str, before: Option<&str>, after: Option<&str>) -> FileChange {
        FileChange {
            path: path.into(),
            kind: ChangeKind::Update,
            before: before.map(Into::into),
            after: after.map(Into::into),
        }
    }

    #[test]
    fn mistakes_corrected_on_the_way_do_not_show() {
        let patch = as_patch(vec![
            change("a.txt", Some("one\n"), Some("broken\n")),
            change("b.txt", None, Some("new\n")),
            change("a.txt", Some("broken\n"), Some("two\n")),
        ]);
        assert!(patch.contains("-one") && patch.contains("+two") && !patch.contains("broken"), "{patch}");
        assert_eq!(patch.matches("+++ ").count(), 2);
    }
}
