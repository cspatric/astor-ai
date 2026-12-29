//! Keeps every path the model supplies inside the workspace it was given.

use std::path::{Component, Path, PathBuf};

use astor_protocol::secrets::is_secret;

use crate::error::ToolError;

/// The only directory tree this process may touch.
#[derive(Debug, Clone)]
pub struct Root(PathBuf);

/// A folder inside [`Root`] chosen for one conversation.
#[derive(Debug, Clone)]
pub struct Workspace {
    dir: PathBuf,
    hides_secrets: bool,
}

impl Root {
    pub fn new(path: &Path) -> std::io::Result<Self> {
        path.canonicalize().map(Self)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn workspace(&self, path: &str) -> Result<Workspace, ToolError> {
        let requested = if path.is_empty() { self.0.clone() } else { self.0.join(path) };
        let dir = requested.canonicalize().map_err(|_| ToolError::new(format!("The folder {path} does not exist.")))?;
        if !dir.starts_with(&self.0) {
            return Err(ToolError::new(format!("The folder {path} is outside the allowed area.")));
        }
        if !dir.is_dir() {
            return Err(ToolError::new(format!("{path} is not a folder.")));
        }
        Ok(Workspace { dir, hides_secrets: false })
    }
}

impl Workspace {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[must_use]
    pub fn hiding_secrets(self, hides_secrets: bool) -> Self {
        Self { hides_secrets, ..self }
    }

    /// Whether nothing of what is in a file may be told. It goes by where the
    /// file is, whatever the links that lead to it are called.
    pub fn hides(&self, resolved: &Path) -> bool {
        self.hides_secrets && is_secret(&resolved.to_string_lossy())
    }

    /// Resolves a model-supplied path. Symlinks are followed before the check,
    /// so a link that points outside the workspace is refused too.
    pub fn resolve(&self, raw: &str) -> Result<PathBuf, ToolError> {
        self.follow(raw, &self.locate(raw)?)
    }

    /// Resolves the path of a file that is about to be written.
    pub fn resolve_for_writing(&self, raw: &str) -> Result<PathBuf, ToolError> {
        writable(raw, self.resolve(raw)?)
    }

    /// Resolves the path of a file that is about to be deleted. A link is
    /// refused, because the file that it points to is not what was named.
    pub fn resolve_for_deleting(&self, raw: &str) -> Result<PathBuf, ToolError> {
        let place = self.locate(raw)?;
        if place != self.dir
            && let (Some(folder), Some(name)) = (place.parent(), place.file_name())
            && let Ok(target) = self.follow(raw, folder)?.join(name).read_link()
        {
            return Err(ToolError::new(format!(
                "{raw} is a link to {}. Delete that file by its own path, or remove only the link with run_command.",
                target.display()
            )));
        }
        writable(raw, self.follow(raw, &place)?)
    }

    /// Resolves the path of a change that was made before. It was exact and had
    /// no links, so a link that is there now leads to some other file.
    pub fn resolve_change(&self, path: &str) -> Result<PathBuf, ToolError> {
        let place = normalize(&self.dir.join(path));
        let resolved = writable(path, self.follow(path, &place)?)?;
        if resolved != place {
            return Err(ToolError::new(format!("{path} became a link to another file after this change.")));
        }
        Ok(resolved)
    }

    /// The place that a model-supplied path names, before links are followed.
    /// Models add spaces around it, and mentions start with `@`, but the names
    /// of some files do too, and then the path is taken as it was written.
    fn locate(&self, raw: &str) -> Result<PathBuf, ToolError> {
        if raw.contains('\0') {
            return Err(ToolError::new("The path contains an invalid character."));
        }
        let place = |path: &str| normalize(&self.dir.join(path));
        let exists = |path: &str| place(path).symlink_metadata().is_ok();
        let written = if exists(raw) { raw } else { raw.trim() };
        let start = written.split('/').next().unwrap_or_default();
        match written.strip_prefix('@') {
            Some(mentioned) if !exists(start) && exists(mentioned) => Ok(place(mentioned)),
            _ => Ok(place(written)),
        }
    }

    fn follow(&self, raw: &str, path: &Path) -> Result<PathBuf, ToolError> {
        let resolved =
            canonicalize_existing_part(path).map_err(|e| ToolError::new(format!("Cannot resolve {raw}: {e}")))?;
        if !resolved.starts_with(&self.dir) {
            return Err(ToolError::new(format!(
                "{raw} is outside the working folder {}. Use a path relative to the working folder.",
                self.dir.display()
            )));
        }
        Ok(resolved)
    }

    /// Path shown to the model and the user: relative, `/`-separated.
    pub fn display(&self, path: &Path) -> String {
        match path.strip_prefix(&self.dir) {
            Ok(relative) if relative.as_os_str().is_empty() => ".".into(),
            Ok(relative) => relative.to_string_lossy().into_owned(),
            Err(_) => path.to_string_lossy().into_owned(),
        }
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Refuses Git's own files, since its settings and hooks are programs that run
/// later, when nobody is looking.
fn writable(raw: &str, resolved: PathBuf) -> Result<PathBuf, ToolError> {
    if belongs_to_git(&resolved) {
        return Err(ToolError::new(format!(
            "{raw} belongs to Git, so it cannot be changed directly. Use git through run_command."
        )));
    }
    if resolved.to_str().is_none() {
        return Err(ToolError::new(format!("The real name of {raw} is not valid text. Use run_command to change it.")));
    }
    Ok(resolved)
}

/// Whether Git keeps its data there. That is not always in a `.git`: a bare
/// repository can have any name, and can have working trees inside it.
fn belongs_to_git(path: &Path) -> bool {
    let is_repository = |dir: &Path| {
        dir.join("HEAD").symlink_metadata().is_ok() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
    };
    path.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git"))
        || path.ancestors().skip(1).take_while(|dir| !dir.join(".git").exists()).any(is_repository)
}

/// Canonicalizes the deepest ancestor that exists and re-appends the rest, so
/// a file about to be created gets the same symlink check as one that exists.
fn canonicalize_existing_part(path: &Path) -> std::io::Result<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match existing.canonicalize() {
            Ok(mut resolved) => {
                resolved.extend(missing.iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if existing.is_symlink() {
                    return Err(std::io::Error::other("broken symbolic link"));
                }
                match (existing.file_name().map(std::ffi::OsStr::to_owned), existing.parent()) {
                    (Some(name), Some(parent)) => {
                        missing.push(name);
                        existing = parent.to_path_buf();
                    }
                    _ => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, Root) {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("root/project/src")).unwrap();
        fs::write(tmp.path().join("root/project/src/a.txt"), "a").unwrap();
        fs::write(tmp.path().join("secret.txt"), "secret").unwrap();
        let root = Root::new(&tmp.path().join("root")).unwrap();
        (tmp, root)
    }

    #[test]
    fn resolves_relative_absolute_and_mention_paths() {
        let (_tmp, root) = setup();
        let ws = root.workspace("project").unwrap();
        let expected = ws.dir().join("src/a.txt");
        for raw in ["src/a.txt", "./src/../src/a.txt", "@src/a.txt", " src/a.txt\n"] {
            assert_eq!(ws.resolve(raw).unwrap(), expected, "{raw}");
        }
        assert_eq!(ws.resolve(expected.to_str().unwrap()).unwrap(), expected);
        assert_eq!(ws.display(&expected), "src/a.txt");
    }

    #[test]
    fn an_at_sign_can_be_part_of_the_name() {
        let (_tmp, root) = setup();
        let ws = root.workspace("project").unwrap();
        for file in ["@types/a.d.ts", "types/a.d.ts", "types/b.d.ts", "types/new.d.ts"] {
            fs::create_dir_all(ws.dir().join(file).parent().unwrap()).unwrap();
            if file != "types/new.d.ts" {
                fs::write(ws.dir().join(file), "x").unwrap();
            }
        }
        for (raw, expected) in [
            ("@types/a.d.ts", "@types/a.d.ts"),
            ("@types/new.d.ts", "@types/new.d.ts"),
            ("@scope/new.d.ts", "@scope/new.d.ts"),
            ("@types/b.d.ts", "@types/b.d.ts"),
            ("@@types/a.d.ts", "@types/a.d.ts"),
            ("@", ""),
        ] {
            assert_eq!(ws.resolve(raw).unwrap(), ws.dir().join(expected), "{raw}");
        }
        assert!(ws.resolve("@/etc/passwd").is_err());
    }

    #[test]
    fn spaces_can_be_part_of_the_name() {
        let (_tmp, root) = setup();
        let ws = root.workspace("project").unwrap();
        fs::write(ws.dir().join("a.md"), "x").unwrap();
        fs::write(ws.dir().join("a.md "), "x").unwrap();
        fs::write(ws.dir().join("@a.md "), "x").unwrap();
        for (raw, expected) in [("a.md ", "a.md "), ("a.md", "a.md"), ("a.md\n", "a.md"), ("@a.md ", "@a.md ")] {
            assert_eq!(ws.resolve(raw).unwrap(), ws.dir().join(expected), "{raw:?}");
        }
    }

    #[test]
    fn allows_files_that_do_not_exist_yet() {
        let (_tmp, root) = setup();
        let ws = root.workspace("project").unwrap();
        assert_eq!(ws.resolve("new/dir/b.txt").unwrap(), ws.dir().join("new/dir/b.txt"));
    }

    #[test]
    fn refuses_to_leave_the_workspace() {
        let (_tmp, root) = setup();
        let ws = root.workspace("project").unwrap();
        for raw in ["../../secret.txt", "/etc/passwd", "../sibling", "src/../../../secret.txt"] {
            assert!(ws.resolve(raw).is_err(), "{raw}");
        }
        assert!(root.workspace("..").is_err());
        assert!(root.workspace("/etc").is_err());
    }

    #[test]
    fn refuses_symlinks_that_point_outside() {
        let (tmp, root) = setup();
        let ws = root.workspace("project").unwrap();
        std::os::unix::fs::symlink(tmp.path(), ws.dir().join("escape")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("nowhere"), ws.dir().join("dangling")).unwrap();
        assert!(ws.resolve("escape/secret.txt").is_err());
        assert!(ws.resolve("escape/created.txt").is_err());
        assert!(ws.resolve("dangling").is_err());
    }
}
