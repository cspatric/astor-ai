//! Pictures, which somebody else paints and which are kept here. Each one is a
//! new file: nobody knows how a picture will look until it is there, and the
//! one before may turn out to be better.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use astor_protocol::{ChangeKind, FileChange};
use serde::Deserialize;
use uuid::Uuid;

use super::files::{Plan, check_file};
use crate::{error::ToolError, paths::Workspace};

/// The pictures that can be changed.
const CHANGEABLE: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
/// What the name of a picture may end in. Anything else after a dot is a part
/// of the name.
const ENDINGS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// Whoever asks for an `.svg` nearly always wants an icon, which is written in a
/// moment and looks better than one that took minutes to paint.
const NOT_PAINTED: &str = "An .svg cannot be painted. An icon, a logo, or a simple drawing is written, with write_file. \
                           A photo, a painting, or an illustration needs a path that ends in .png.";

#[derive(Deserialize)]
pub struct Input {
    path: String,
    /// The one that it is made from: a file, or the id of one that the user sent,
    /// which is in no folder.
    picture: Option<String>,
}

pub fn plan(ws: &Workspace, input: &Input, made: &[u8]) -> Result<Plan, ToolError> {
    if let Some(picture) = input.picture.as_deref().filter(|picture| Uuid::parse_str(picture).is_err()) {
        check_original(ws, picture)?;
    }
    if ends_in(Path::new(&input.path), &["svg"]) {
        return Err(ToolError::new(NOT_PAINTED));
    }
    let asked = ws.resolve_for_writing(&input.path)?;
    if asked.is_dir() {
        return Err(ToolError::new(format!("{} is a folder. Include the file name in the path.", input.path)));
    }
    let path = free_name(&asked);
    let name = ws.display(&path);
    let message = format!("Saved as {name}.");
    let change = FileChange { path: name, kind: ChangeKind::Create, before: None, after: Some(made.to_vec()) };
    Ok(Plan { path, message, change: Some(change) })
}

fn check_original(ws: &Workspace, raw: &str) -> Result<(), ToolError> {
    let path = ws.resolve(raw)?;
    check_file(ws, &path, raw)?;
    if can_change(&path) {
        return Ok(());
    }
    Err(ToolError::new(format!(
        "{raw} cannot be painted over: only .png, .jpg, and .webp can. An .svg is text, so use edit_file."
    )))
}

pub fn can_change(path: &Path) -> bool {
    ends_in(path, &CHANGEABLE)
}

fn ends_in(path: &Path, endings: &[&str]) -> bool {
    path.extension().is_some_and(|ending| endings.iter().any(|known| ending.eq_ignore_ascii_case(known)))
}

/// `cat.png`, or `cat-2.png` when there is one already, and so on.
fn free_name(asked: &Path) -> PathBuf {
    let stem = if ends_in(asked, &ENDINGS) { asked.file_stem() } else { asked.file_name() };
    let stem = stem.map_or_default(OsStr::to_string_lossy);
    // After `cat-2` comes `cat-3`, while `trip-2024` is only a name.
    let numbered = stem.rsplit_once('-').filter(|(name, number)| !name.is_empty() && number.len() < 3);
    let numbered = numbered.and_then(|(name, number)| Some((name, number.parse::<u32>().ok()?)));
    let (name, last) = numbered.unwrap_or((&stem, 1));
    let more = (last + 1..).map(|number| format!("{name}-{number}"));
    let mut names = std::iter::once(stem.to_string()).chain(more).map(|name| asked.with_file_name(name + ".png"));
    names.find(|path| path.symlink_metadata().is_err()).expect("there is always another number")
}
