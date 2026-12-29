//! Tools that read or change a single file. Changes are planned first and
//! applied second, so the user can review exactly what will be written.

use std::{
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use astor_protocol::{ChangeKind, FileChange, ToolOutcome};
use serde::Deserialize;
use similar::TextDiff;

use super::{edit, pictures::can_change};
use crate::{
    error::ToolError,
    paths::Workspace,
    text::{MAX_TEXT_BYTES, TextFile, read_bytes, read_start, truncate},
};

const MAX_DIFF_TIME: Duration = Duration::from_millis(500);

#[derive(Deserialize)]
pub struct ReadInput {
    path: String,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
pub struct WriteInput {
    path: String,
    content: String,
}

#[derive(Deserialize)]
pub struct EditInput {
    path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

#[derive(Deserialize)]
pub struct DeleteInput {
    path: String,
}

pub fn read(ws: &Workspace, input: &ReadInput, max_bytes: usize) -> Result<String, ToolError> {
    let path = ws.resolve(&input.path)?;
    check_file(ws, &path, &input.path)?;
    if ws.hides(&path) {
        return Err(ToolError::new(format!(
            "{} keeps passwords or keys, so it is not shown. Work without what is in it, or ask the user.",
            input.path
        )));
    }
    if can_change(&path) {
        return Err(ToolError::new(format!(
            "{} is a picture, which cannot be read as text. If you have edit_image, call it without reading this first.",
            input.path
        )));
    }
    let file = TextFile::decode(&read_bytes(&path)?)?;
    if file.text.is_empty() {
        return Ok("[The file is empty.]".into());
    }
    let lines: Vec<&str> = file.text.lines().collect();
    let first = input.offset.unwrap_or(1).max(1);
    if first > lines.len() {
        return Err(ToolError::new(format!("The file has only {} lines.", lines.len())));
    }
    let wanted = input.limit.unwrap_or(usize::MAX).max(1);
    let mut out = String::new();
    let mut shown = 0;
    for line in lines[first - 1..].iter().take(wanted) {
        if shown > 0 && out.len() + line.len() > max_bytes {
            break;
        }
        let kept = truncate(line, max_bytes);
        out.push_str(kept);
        if kept.len() < line.len() {
            out.push_str(" [line truncated]");
        }
        out.push('\n');
        shown += 1;
    }
    let last = first + shown - 1;
    if last < lines.len() {
        let _ = write!(
            out,
            "[Lines {first}-{last} of {}. To continue, call read_file with offset={}.]",
            lines.len(),
            last + 1
        );
    } else if out.ends_with('\n') {
        out.pop();
    }
    Ok(out)
}

/// The message for the model, and the change to apply to `path`, if there is one.
pub struct Plan {
    pub path: PathBuf,
    pub message: String,
    pub change: Option<FileChange>,
}

pub fn plan_write(ws: &Workspace, input: &WriteInput) -> Result<Plan, ToolError> {
    let path = ws.resolve_for_writing(&input.path)?;
    if path.is_dir() {
        return Err(ToolError::new(format!("{} is a folder. Include the file name in the path.", input.path)));
    }
    if path.exists() && !path.is_file() {
        return Err(ToolError::new(format!("{} is not a regular file.", input.path)));
    }
    let name = ws.display(&path);
    let before = path.exists().then(|| read_bytes(&path)).transpose()?;
    let original = before.as_deref().map(TextFile::decode).transpose()?;

    if let Some(original) = &original
        && let Some(line) = edit::abbreviation(&original.text, &input.content)
    {
        return Err(abbreviated(&line));
    }

    let mut content = input.content.clone();
    let ends_bare = original.as_ref().is_some_and(|o| !o.text.is_empty() && !o.text.ends_with('\n'));
    if !content.is_empty() && !content.ends_with('\n') && !ends_bare {
        content.push('\n');
    }
    let after = original.as_ref().unwrap_or(&TextFile::empty()).encode(&content);
    if before.as_ref() == Some(&after) {
        return Ok(Plan {
            path,
            message: format!("{name} already has exactly this content. Nothing changed."),
            change: None,
        });
    }
    let lines = content.lines().count();
    let (kind, message) = match &original {
        Some(old) => {
            let (added, removed) = count_changes(&old.text, &content);
            (ChangeKind::Update, format!("Replaced the content of {name} ({lines} lines, +{added} -{removed})."))
        }
        None => (ChangeKind::Create, format!("Created {name} ({lines} lines).")),
    };
    Ok(Plan { path, message, change: Some(FileChange { path: name, kind, before, after: Some(after) }) })
}

pub fn plan_edit(ws: &Workspace, input: &EditInput) -> Result<Plan, ToolError> {
    let path = ws.resolve_for_writing(&input.path)?;
    check_file(ws, &path, &input.path)?;
    let name = ws.display(&path);
    let before = read_bytes(&path)?;
    let original = TextFile::decode(&before)?;
    if let Some(line) = edit::abbreviation(&original.text, &input.new_string) {
        return Err(abbreviated(&line));
    }
    // The explanation of a failure quotes the file.
    let explain =
        |error| if ws.hides(&path) { ToolError::new("old_string is not in the file exactly once.") } else { error };
    let applied =
        edit::replace(&original.text, &input.old_string, &input.new_string, input.replace_all).map_err(explain)?;
    let after = original.encode(&applied.text);
    let times = if applied.replacements == 1 {
        format!("line {}", applied.first_line)
    } else {
        format!("{} replacements, first at line {}", applied.replacements, applied.first_line)
    };
    let (added, removed) = count_changes(&original.text, &applied.text);
    Ok(Plan {
        path,
        message: format!("Edited {name} ({times}, +{added} -{removed})."),
        change: Some(FileChange { path: name, kind: ChangeKind::Update, before: Some(before), after: Some(after) }),
    })
}

pub fn plan_delete(ws: &Workspace, input: &DeleteInput) -> Result<Plan, ToolError> {
    let path = ws.resolve_for_deleting(&input.path)?;
    if path.is_dir() {
        return Err(ToolError::new(format!(
            "{} is a folder, and delete_file only removes files. Use run_command for folders.",
            input.path
        )));
    }
    check_file(ws, &path, &input.path)?;
    if fs::metadata(&path)?.len() > MAX_TEXT_BYTES {
        return Err(ToolError::new(
            "The file is too large to be restored later, so delete_file refuses it. Use run_command if the user agrees.",
        ));
    }
    let name = ws.display(&path);
    let before = read_bytes(&path)?;
    Ok(Plan {
        path,
        message: format!("Deleted {name}."),
        change: Some(FileChange { path: name, kind: ChangeKind::Delete, before: Some(before), after: None }),
    })
}

impl Plan {
    pub fn into_outcome(self) -> ToolOutcome {
        ToolOutcome { content: self.message, is_error: false, change: self.change }
    }
}

pub fn commit(plan: Plan) -> Result<ToolOutcome, ToolError> {
    if let Some(change) = &plan.change {
        // Comparing long texts for the message takes long enough for the user to save the file.
        if !holds(&plan.path, change.before.as_deref())? {
            return Err(changed_meanwhile(&change.path));
        }
        store(&plan.path, change.after.as_deref())?;
    }
    Ok(plan.into_outcome())
}

pub fn changed_meanwhile(path: &str) -> ToolError {
    ToolError::new(format!(
        "{path} changed in the meantime, so nothing was written. Read it again with read_file, and ask for the \
         change that it needs now."
    ))
}

/// Undoes a change, unless the file moved on since then.
pub fn revert(ws: &Workspace, change: &FileChange) -> Result<ToolOutcome, ToolError> {
    let path = ws.resolve_change(&change.path)?;
    if !holds(&path, change.after.as_deref())? {
        return Err(ToolError::new("The file changed after this edit, so undoing it would lose newer work."));
    }
    store(&path, change.before.as_deref())?;
    Ok(ToolOutcome::ok(format!("Restored {}.", change.path)))
}

/// Whether the file has exactly this content, or does not exist if there is none.
fn holds(path: &Path, content: Option<&[u8]>) -> Result<bool, ToolError> {
    Ok(match content {
        Some(bytes) => path.exists() && read_start(path, bytes.len() as u64 + 1)? == bytes,
        None => !path.exists(),
    })
}

fn store(path: &Path, content: Option<&[u8]>) -> Result<(), ToolError> {
    let Some(bytes) = content else {
        return Ok(fs::remove_file(path)?);
    };
    let parent = path.parent().unwrap_or(path);
    fs::create_dir_all(parent)?;
    let permissions = fs::metadata(path).ok().map(|meta| meta.permissions());
    write_atomically(parent, path, bytes, permissions)
}

/// Writes beside the target and renames, so a crash never leaves half a file.
fn write_atomically(
    parent: &Path,
    path: &Path,
    bytes: &[u8],
    permissions: Option<fs::Permissions>,
) -> Result<(), ToolError> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut temp = tempfile::Builder::new().prefix(".astor-").tempfile_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().set_permissions(permissions.unwrap_or_else(|| fs::Permissions::from_mode(0o644)))?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| ToolError::from(e.error))?;
    Ok(())
}

/// Explains to the model why `path`, which it wrote as `raw`, is not a file.
pub fn check_file(ws: &Workspace, path: &Path, raw: &str) -> Result<(), ToolError> {
    if path.is_dir() {
        return Err(ToolError::new(format!("{raw} is a folder. Use list_directory to see what is inside.")));
    }
    if path.exists() && !path.is_file() {
        return Err(ToolError::new(format!("{raw} is not a regular file.")));
    }
    if !path.exists() {
        let similar = super::search::similar_names(ws, path);
        let hint = if similar.is_empty() {
            " Use find_files or list_directory to locate it.".to_owned()
        } else {
            format!(" Did you mean: {}?", similar.join(", "))
        };
        return Err(ToolError::new(format!("{raw} does not exist in the working folder.{hint}")));
    }
    Ok(())
}

fn abbreviated(line: &str) -> ToolError {
    ToolError::new(format!(
        "The new content contains the placeholder \"{line}\", which would erase real code. \
         Nothing was written. Write the complete text, or use edit_file to change only the lines that differ."
    ))
}

/// Lines added and removed: the fewest there can be, or close to it when the
/// texts are so long and so different that finding them would take minutes.
fn count_changes(before: &str, after: &str) -> (usize, usize) {
    let diff = TextDiff::configure().timeout(MAX_DIFF_TIME).diff_lines(before, after);
    diff.iter_all_changes().fold((0, 0), |(added, removed), change| match change.tag() {
        similar::ChangeTag::Insert => (added + 1, removed),
        similar::ChangeTag::Delete => (added, removed + 1),
        similar::ChangeTag::Equal => (added, removed),
    })
}
