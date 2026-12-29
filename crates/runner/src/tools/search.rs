//! Listing, finding, and searching. Dependency and build folders are skipped
//! unless the model asks for a path inside one.

use std::{fmt::Write as _, path::Path};

use astor_protocol::{Folder, FolderListing, WorkspaceInstructions, WorkspaceSummary};
use globset::{GlobBuilder, GlobMatcher};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use similar::TextDiff;

use super::walk::{SKIPPED, walk};
use crate::{
    error::ToolError,
    paths::{Root, Workspace},
    text::{TextFile, read_start, start_of_text},
};

const MAX_ENTRIES: usize = 200;
const MAX_MATCHES: usize = 100;
const MAX_SEARCHED_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INSTRUCTION_BYTES: u64 = 64 * 1024;
const INSTRUCTION_FILES: [&str; 3] = ["AGENTS.md", "ASTOR.md", "CLAUDE.md"];
const PROJECT_MARKERS: [&str; 8] =
    [".git", "package.json", "Cargo.toml", "pyproject.toml", "requirements.txt", "go.mod", "composer.json", "pom.xml"];

#[derive(Deserialize)]
pub struct ListInput {
    path: Option<String>,
}

#[derive(Deserialize)]
pub struct FindInput {
    pattern: String,
    path: Option<String>,
}

#[derive(Deserialize)]
pub struct SearchInput {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
}

pub fn list(ws: &Workspace, input: &ListInput) -> Result<String, ToolError> {
    let raw = input.path.as_deref().unwrap_or(".");
    let dir = ws.resolve(raw)?;
    if dir.is_file() {
        return Err(ToolError::new(format!("{raw} is a file. Use read_file to see its content.")));
    }
    if !dir.is_dir() {
        return Err(ToolError::new(format!("The folder {raw} does not exist.")));
    }
    let entries = entries(&dir)?;
    if entries.is_empty() {
        return Ok("[The folder is empty.]".into());
    }
    let mut out = entries.iter().take(MAX_ENTRIES).cloned().collect::<Vec<_>>().join("\n");
    if entries.len() > MAX_ENTRIES {
        let _ = write!(out, "\n[{} more entries not shown.]", entries.len() - MAX_ENTRIES);
    }
    Ok(out)
}

fn entries(dir: &Path) -> Result<Vec<String>, ToolError> {
    let mut found: Vec<(bool, String, String)> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| {
            let meta = std::fs::metadata(entry.path()).ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let shown = match &meta {
                meta if meta.is_dir() => format!("{name}/"),
                meta if meta.is_file() => format!("{name} ({})", human(meta.len())),
                _ => name.clone(),
            };
            (name != ".git").then_some((!meta.is_dir(), name.to_lowercase(), shown))
        })
        .collect();
    found.sort();
    Ok(found.into_iter().map(|(_, _, shown)| shown).collect())
}

pub fn find(ws: &Workspace, input: &FindInput) -> Result<String, ToolError> {
    let base = ws.resolve(input.path.as_deref().unwrap_or("."))?;
    let matcher = Matcher::new(&input.pattern)?;
    let mut found = Vec::new();
    let complete = walk(ws, &base, |path| {
        if matcher.matches(path.strip_prefix(&base).unwrap_or(path)) {
            found.push(ws.display(path));
        }
        found.len() < MAX_ENTRIES
    });
    if found.is_empty() {
        return Ok(format!("No files match {}.", input.pattern));
    }
    found.sort();
    let mut out = found.join("\n");
    if !complete {
        out.push_str("\n[More files match. Use a more specific pattern.]");
    }
    Ok(out)
}

pub fn search(ws: &Workspace, input: &SearchInput, max_bytes: usize) -> Result<String, ToolError> {
    let base = ws.resolve(input.path.as_deref().unwrap_or("."))?;
    if !base.exists() {
        return Err(ToolError::new("That path does not exist."));
    }
    let regex = compile(&input.pattern)?;
    let glob = input.glob.as_deref().filter(|g| !g.trim().is_empty()).map(Matcher::new).transpose()?;
    let mut out = String::new();
    let mut matches = 0;
    let mut hidden = false;
    let complete = walk(ws, &base, |path| {
        if ws.hides(path) {
            hidden = true;
            return true;
        }
        if glob.as_ref().is_some_and(|g| !g.matches(path.strip_prefix(&base).unwrap_or(path))) {
            return true;
        }
        let Some(file) = read_start(path, MAX_SEARCHED_BYTES + 1)
            .ok()
            .filter(|bytes| bytes.len() as u64 <= MAX_SEARCHED_BYTES)
            .and_then(|bytes| TextFile::decode(&bytes).ok())
        else {
            return true;
        };
        for (number, line) in file.text.lines().enumerate().filter(|(_, line)| regex.is_match(line)) {
            let shown: String = line.trim().chars().take(240).collect();
            let _ = writeln!(out, "{}:{}: {shown}", ws.display(path), number + 1);
            matches += 1;
            if matches >= MAX_MATCHES || out.len() >= max_bytes {
                return false;
            }
        }
        true
    });
    if matches == 0 {
        out = format!("No matches for {}.\n", input.pattern);
    } else if !complete {
        out.push_str("[More matches exist. Narrow the search with path or glob.]\n");
    }
    if hidden {
        out.push_str("[Files that keep passwords or keys were left out.]\n");
    }
    out.pop();
    Ok(out)
}

/// Fuzzy file lookup, to complete a mention such as `@main` while it is typed.
pub fn suggest(ws: &Workspace, query: &str, limit: usize) -> Vec<String> {
    let query = query.to_lowercase();
    let mut scored = Vec::new();
    let mut seen = 0;
    walk(ws, ws.dir(), |path| {
        seen += 1;
        let shown = ws.display(path);
        if let Some(score) = score(&shown.to_lowercase(), &query) {
            scored.push((score, shown.len(), shown));
        }
        seen < 50_000
    });
    scored.sort();
    scored.into_iter().take(limit).map(|(_, _, path)| path).collect()
}

fn score(path: &str, query: &str) -> Option<u8> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if query.is_empty() {
        return Some(u8::try_from(path.matches('/').count()).unwrap_or(u8::MAX));
    }
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else if path.contains(query) {
        Some(3)
    } else {
        let mut rest = path.chars();
        query.chars().all(|wanted| rest.any(|c| c == wanted)).then_some(4)
    }
}

pub fn similar_names(ws: &Workspace, missing: &Path) -> Vec<String> {
    let Some(name) = missing.file_name().map(|n| n.to_string_lossy().to_lowercase()) else { return Vec::new() };
    let mut scored = Vec::new();
    let mut seen = 0;
    walk(ws, ws.dir(), |path| {
        seen += 1;
        let candidate = path.file_name().map_or_default(|n| n.to_string_lossy().to_lowercase());
        let ratio = if candidate == name { 1.0 } else { TextDiff::from_chars(name.as_str(), &candidate).ratio() };
        if ratio >= 0.75 {
            scored.push((ratio, ws.display(path)));
        }
        seen < 20_000
    });
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().take(3).map(|(_, path)| path).collect()
}

pub fn summary(ws: &Workspace) -> WorkspaceSummary {
    let mut entries = entries(ws.dir()).unwrap_or_default();
    if entries.len() > 60 {
        let more = entries.len() - 60;
        entries.truncate(60);
        entries.push(format!("[{more} more]"));
    }
    let instructions = INSTRUCTION_FILES.iter().find_map(|file| {
        let text = start_of_text(&ws.resolve(file).ok()?, MAX_INSTRUCTION_BYTES).ok()?;
        Some(WorkspaceInstructions { file: (*file).into(), text })
    });
    WorkspaceSummary { path: ws.dir().to_string_lossy().into_owned(), entries, instructions }
}

pub fn folders(root: &Root, path: &str) -> Result<FolderListing, ToolError> {
    let ws = root.workspace(path)?;
    let mut folders: Vec<Folder> = std::fs::read_dir(ws.dir())?
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || SKIPPED.contains(&name.as_str()) {
                return None;
            }
            let path = entry.path();
            let is_project = PROJECT_MARKERS.iter().any(|marker| path.join(marker).exists());
            Some(Folder { name, path: path.to_string_lossy().into_owned(), is_project })
        })
        .collect();
    folders.sort_by_cached_key(|folder| folder.name.to_lowercase());
    let parent =
        (ws.dir() != root.path()).then(|| ws.dir().parent().map(|p| p.to_string_lossy().into_owned())).flatten();
    Ok(FolderListing { path: ws.dir().to_string_lossy().into_owned(), parent, folders })
}

struct Matcher {
    glob: GlobMatcher,
    by_name: bool,
}

impl Matcher {
    fn new(pattern: &str) -> Result<Self, ToolError> {
        let pattern = pattern.trim().trim_start_matches("./");
        let has_wildcard = pattern.contains(['*', '?', '[', '{']);
        let glob = if has_wildcard { pattern.to_owned() } else { format!("*{pattern}*") };
        let compiled = GlobBuilder::new(&glob)
            .literal_separator(pattern.contains('/'))
            .case_insensitive(true)
            .build()
            .map_err(|e| ToolError::new(format!("Invalid file pattern: {e}")))?;
        Ok(Self { glob: compiled.compile_matcher(), by_name: !pattern.contains('/') })
    }

    fn matches(&self, relative: &Path) -> bool {
        if self.by_name {
            relative.file_name().is_some_and(|name| self.glob.is_match(name))
        } else {
            self.glob.is_match(relative)
        }
    }
}

fn compile(pattern: &str) -> Result<Regex, ToolError> {
    let build = |p: &str| RegexBuilder::new(p).case_insensitive(true).size_limit(1 << 20).build();
    build(pattern)
        .or_else(|_| build(&regex::escape(pattern)))
        .map_err(|e| ToolError::new(format!("Invalid search pattern: {e}")))
}

fn human(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let size = bytes as f64;
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.0} KB", size / 1024.0),
        _ => format!("{:.1} MB", size / 1_048_576.0),
    }
}
