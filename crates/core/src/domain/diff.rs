//! What changed in a file, for people to see and for the model to review.

use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

const CONTEXT_LINES: usize = 3;
const MAX_LINES: usize = 600;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStat {
    pub added: i32,
    pub removed: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diff {
    pub hunks: Vec<Hunk>,
    pub truncated: bool,
    pub binary: bool,
    #[serde(flatten)]
    pub stat: DiffStat,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hunk {
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Line {
    pub tag: &'static str,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
}

pub fn between(before: Option<&[u8]>, after: Option<&[u8]>) -> Diff {
    let (Some(before), Some(after)) = (text(before), text(after)) else {
        return Diff { hunks: Vec::new(), truncated: false, binary: true, stat: DiffStat::default() };
    };
    let diff = TextDiff::from_lines(&before, &after);
    let mut stat = DiffStat::default();
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => stat.added += 1,
            ChangeTag::Delete => stat.removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let mut remaining = MAX_LINES;
    let mut truncated = false;
    let mut hunks = Vec::new();
    for group in diff.grouped_ops(CONTEXT_LINES) {
        let mut lines = Vec::new();
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            if remaining == 0 {
                truncated = true;
                break;
            }
            remaining -= 1;
            lines.push(Line {
                tag: match change.tag() {
                    ChangeTag::Insert => "add",
                    ChangeTag::Delete => "del",
                    ChangeTag::Equal => "ctx",
                },
                old: change.old_index().map(|at| at + 1),
                new: change.new_index().map(|at| at + 1),
                text: change.value().trim_end_matches(['\n', '\r']).to_owned(),
            });
        }
        if !lines.is_empty() {
            hunks.push(Hunk { lines });
        }
    }
    Diff { hunks, truncated, binary: false, stat }
}

/// The same change as a patch, for the model to read.
pub fn patch(path: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> String {
    let (Some(old), Some(new)) = (text(before), text(after)) else { return format!("{path}: binary file changed") };
    let from = if before.is_some() { format!("a/{path}") } else { "/dev/null".into() };
    let to = if after.is_some() { format!("b/{path}") } else { "/dev/null".into() };
    TextDiff::from_lines(&old, &new).unified_diff().context_radius(CONTEXT_LINES).header(&from, &to).to_string()
}

fn text(bytes: Option<&[u8]>) -> Option<String> {
    let bytes = bytes.unwrap_or_default();
    (!bytes.contains(&0)).then(|| String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_changes_with_context() {
        let before: String = (1..=30).map(|n| format!("l{n}\n")).collect::<Vec<_>>().concat();
        let after = before.replace("l5\n", "five\n").replace("l25\n", "");
        let diff = between(Some(before.as_bytes()), Some(after.as_bytes()));
        assert_eq!((diff.stat.added, diff.stat.removed, diff.hunks.len()), (1, 2, 2));
        assert_eq!(diff.hunks[0].lines[0].text, "l2");
    }

    #[test]
    fn writes_patches() {
        assert_eq!(
            patch("a.txt", Some(b"x\ny\n"), Some(b"x\nz\n")),
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n x\n-y\n+z\n"
        );
        assert!(patch("n.txt", None, Some(b"hi\n")).starts_with("--- /dev/null\n+++ b/n.txt\n"));
    }

    #[test]
    fn handles_new_and_binary_files() {
        assert_eq!(between(None, Some(b"a\nb\n")).stat, DiffStat { added: 2, removed: 0 });
        assert!(between(Some(b"\0"), None).binary);
    }
}
