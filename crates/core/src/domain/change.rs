//! Changes made to files, kept whole so that any of them can be reverted.

use astor_protocol::{FileChange, secrets::is_secret};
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
/// it is after the last, so that corrected mistakes do not show up. Whoever reads
/// it may have no business with what is in a file that keeps passwords.
pub fn as_patch(changes: impl IntoIterator<Item = FileChange>, hides_secrets: bool) -> String {
    let mut files: Vec<FileChange> = Vec::new();
    for change in changes {
        match files.iter_mut().find(|file| file.path == change.path) {
            Some(file) => file.after = change.after,
            None => files.push(change),
        }
    }
    let patch = |file: &FileChange| match &file.path {
        path if hides_secrets && is_secret(path) => {
            format!("{path}: changed, but not shown, as it keeps passwords or keys")
        }
        path => diff::patch(path, file.before.as_deref(), file.after.as_deref()),
    };
    files.iter().map(patch).collect::<Vec<_>>().join("\n")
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
        let changes = vec![
            change("a.txt", Some("one\n"), Some("broken\n")),
            change("b.txt", None, Some("new\n")),
            change("a.txt", Some("broken\n"), Some("two\n")),
        ];
        let patch = as_patch(changes, true);
        assert!(patch.contains("-one") && patch.contains("+two") && !patch.contains("broken"), "{patch}");
        assert_eq!(patch.matches("+++ ").count(), 2);
    }

    #[test]
    fn what_is_in_a_file_with_passwords_shows_only_to_whoever_may_see_it() {
        let changed = |hides| as_patch([change("api/.env", Some("KEY=one\n"), Some("KEY=two\n"))], hides);
        assert!(changed(true).starts_with("api/.env: changed") && !changed(true).contains("KEY"));
        assert!(changed(false).contains("-KEY=one") && changed(false).contains("+KEY=two"));
    }
}
