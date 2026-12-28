//! Visits the files of a folder, without the ones that nobody wrote by hand:
//! dependencies, build results, and what the ignore files leave out.

use std::{
    fs::{self, FileType},
    path::{Path, PathBuf},
    time::{Duration, Instant},
    vec,
};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::{paths::Workspace, text::start_of_text};

pub const SKIPPED: [&str; 10] = [
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".next",
];
/// The first one decides when two in the same folder disagree.
const IGNORE_FILES: [&str; 3] = [".ignore", ".gitignore", ".git/info/exclude"];
/// For all that are in use at the same time: as patterns ready to be used, they
/// take hundreds of times more memory.
const MAX_IGNORE_BYTES: u64 = 256 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(20);

/// Visits files until `visit` returns false. Returns whether it saw them all.
pub fn walk(ws: &Workspace, base: &Path, mut visit: impl FnMut(&Path) -> bool) -> bool {
    if base.is_file() {
        return visit(base);
    }
    let started = Instant::now();
    let mut rules = Rules::down_to(ws, base);
    // Not a recursive function: a tree can be deeper than the stack of a thread.
    let mut open = vec![entries(base)];
    while let Some(folder) = open.last_mut() {
        let Some((path, kind)) = folder.next() else {
            open.pop();
            rules.leave();
            continue;
        };
        if started.elapsed() > TIME_LIMIT {
            return false;
        }
        if SKIPPED.iter().any(|name| path.ends_with(name)) || rules.ignore(&path, kind.is_dir()) {
            continue;
        }
        if kind.is_dir() {
            rules.enter(&path);
            open.push(entries(&path));
        } else if kind.is_file() && !visit(&path) {
            return false;
        }
    }
    true
}

/// Not the entries themselves: each one keeps its folder open.
fn entries(dir: &Path) -> vec::IntoIter<(PathBuf, FileType)> {
    let mut entries: Vec<_> = fs::read_dir(dir).map_or_default(|entries| {
        entries.flatten().filter_map(|entry| Some((entry.path(), entry.file_type().ok()?))).collect()
    });
    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    entries.into_iter()
}

/// The ignore files of each folder, from the working folder to the one that is
/// being visited. The deepest one with something to say about a path decides.
#[derive(Default)]
struct Rules(Vec<Vec<IgnoreFile>>);

struct IgnoreFile {
    size: u64,
    rules: Gitignore,
}

impl Rules {
    fn down_to(ws: &Workspace, base: &Path) -> Self {
        let mut rules = Self::default();
        let folders: Vec<_> = base.ancestors().take_while(|dir| dir.starts_with(ws.dir())).collect();
        folders.into_iter().rev().for_each(|dir| rules.enter(dir));
        rules
    }

    fn enter(&mut self, dir: &Path) {
        let mut room = MAX_IGNORE_BYTES - self.0.iter().flatten().map(|file| file.size).sum::<u64>();
        let mut found = Vec::new();
        for name in IGNORE_FILES {
            if let Some(file) = IgnoreFile::read(dir, name, room) {
                room -= file.size;
                found.push(file);
            }
        }
        self.0.push(found);
    }

    fn leave(&mut self) {
        self.0.pop();
    }

    fn ignore(&self, path: &Path, is_dir: bool) -> bool {
        let mut verdicts = self.0.iter().rev().flatten().map(|file| file.rules.matched(path, is_dir));
        verdicts.find(|verdict| !verdict.is_none()).is_some_and(|verdict| verdict.is_ignore())
    }
}

impl IgnoreFile {
    /// Read here because the library would follow a link to a device that never ends.
    fn read(dir: &Path, name: &str, limit: u64) -> Option<Self> {
        let path = dir.join(name);
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > limit {
            return None;
        }
        let text = start_of_text(&path, limit).ok()?;
        let mut rules = GitignoreBuilder::new(dir);
        for line in text.lines() {
            // A pattern that makes no sense does not spoil the others.
            let _ = rules.add_line(None, line);
        }
        Some(Self { size: meta.len(), rules: rules.build().ok()? })
    }
}
