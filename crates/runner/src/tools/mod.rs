mod edit;
mod files;
mod pictures;
mod search;
mod walk;

pub mod command;

use astor_protocol::{FileChange, ToolOutcome, ToolRequest, tool};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub use search::{folders, suggest, summary};

use crate::{error::ToolError, paths::Workspace};
use files::Plan;

/// `Preview` computes the same result without touching the disk.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Apply,
    Preview,
}

pub fn call(ws: &Workspace, request: &ToolRequest, mode: Mode) -> ToolOutcome {
    dispatch(ws, request, mode).unwrap_or_else(|error| ToolOutcome::error(error.to_string()))
}

fn dispatch(ws: &Workspace, request: &ToolRequest, mode: Mode) -> Result<ToolOutcome, ToolError> {
    let max = request.max_output_bytes.max(1000);
    let input = &request.input;
    match request.name.as_str() {
        tool::LIST_DIRECTORY => search::list(ws, &parse(input)?).map(ToolOutcome::ok),
        tool::READ_FILE => files::read(ws, &parse(input)?, max).map(ToolOutcome::ok),
        tool::FIND_FILES => search::find(ws, &parse(input)?).map(ToolOutcome::ok),
        tool::SEARCH_FILES => search::search(ws, &parse(input)?, max).map(ToolOutcome::ok),
        // It gets a name that was free, so there is nothing that it could replace.
        tool::CREATE_IMAGE | tool::EDIT_IMAGE => {
            let made = request.made.as_deref().unwrap_or_default();
            change(pictures::plan(ws, &parse(input)?, made), None, mode)
        }
        name => change(plan(ws, name, input), request.approved.as_ref(), mode),
    }
}

fn plan(ws: &Workspace, name: &str, input: &Value) -> Result<Plan, ToolError> {
    match name {
        tool::WRITE_FILE => files::plan_write(ws, &parse(input)?),
        tool::EDIT_FILE => files::plan_edit(ws, &parse(input)?),
        tool::DELETE_FILE => files::plan_delete(ws, &parse(input)?),
        other => Err(ToolError::new(format!("The tool {other} does not exist."))),
    }
}

fn change(plan: Result<Plan, ToolError>, approved: Option<&FileChange>, mode: Mode) -> Result<ToolOutcome, ToolError> {
    if let Some(approved) = approved
        && plan.as_ref().ok().and_then(|plan| plan.change.as_ref()) != Some(approved)
    {
        return Err(files::changed_meanwhile(&approved.path));
    }
    match mode {
        Mode::Apply => files::commit(plan?),
        Mode::Preview => plan.map(Plan::into_outcome),
    }
}

pub fn revert(ws: &Workspace, change: &FileChange) -> ToolOutcome {
    files::revert(ws, change).unwrap_or_else(|error| ToolOutcome::error(error.to_string()))
}

fn parse<T: DeserializeOwned>(input: &Value) -> Result<T, ToolError> {
    T::deserialize(input).map_err(|e| ToolError::new(format!("Invalid parameters: {e}.")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Root;
    use astor_protocol::ChangeKind;
    use nix::{sys::stat::Mode as Permissions, unistd::mkfifo};
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink, sync::mpsc, thread, time::Duration};

    struct Fixture {
        _tmp: tempfile::TempDir,
        ws: Workspace,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            fs::create_dir_all(tmp.path().join("src")).unwrap();
            fs::create_dir_all(tmp.path().join("node_modules/lib")).unwrap();
            fs::write(tmp.path().join("info.md"), "# Title\nline 2\nline 3\n").unwrap();
            fs::write(tmp.path().join("src/util.py"), "def double(x):\n    return 2 * x\n").unwrap();
            fs::write(tmp.path().join("node_modules/lib/util.py"), "def double(): pass\n").unwrap();
            let ws = Root::new(tmp.path()).unwrap().workspace("").unwrap();
            Self { _tmp: tmp, ws }
        }

        fn call(&self, name: &str, input: Value) -> ToolOutcome {
            self.call_as(name, input, Mode::Apply)
        }

        fn call_as(&self, name: &str, input: Value, mode: Mode) -> ToolOutcome {
            call(&self.ws, &request(name, input, None), mode)
        }

        /// Asks first, lets `meanwhile` happen, and only then gets the permission.
        fn call_after(&self, name: &str, input: &Value, meanwhile: impl FnOnce()) -> ToolOutcome {
            let shown = self.call_as(name, input.clone(), Mode::Preview).change;
            assert!(shown.is_some());
            meanwhile();
            call(&self.ws, &request(name, input.clone(), shown), Mode::Apply)
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.ws.dir().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn link(&self, path: &str, target: &str) {
            symlink(target, self.ws.dir().join(path)).unwrap();
        }

        /// A file that a careless reader would never finish: a pipe, or a link to something.
        fn trap(&self, path: &str, kind: &str) {
            match kind {
                "pipe" => mkfifo(&self.ws.dir().join(path), Permissions::S_IRWXU).unwrap(),
                target => self.link(path, target),
            }
        }

        /// Fails, instead of hanging, when the work never ends.
        fn soon<T: Send + 'static>(&self, work: impl FnOnce(&Workspace) -> T + Send + 'static) -> T {
            let (done, result) = mpsc::channel();
            let ws = self.ws.clone();
            thread::spawn(move || done.send(work(&ws)));
            result.recv_timeout(Duration::from_secs(5)).expect("it ends soon")
        }

        fn found(&self, input: Value) -> Vec<String> {
            self.call(tool::FIND_FILES, input).content.lines().map(ToOwned::to_owned).collect()
        }

        fn file(&self, path: &str) -> String {
            fs::read_to_string(self.ws.dir().join(path)).unwrap()
        }
    }

    fn request(name: &str, input: Value, approved: Option<FileChange>) -> ToolRequest {
        ToolRequest {
            workspace: String::new(),
            name: name.into(),
            input,
            max_output_bytes: 20_000,
            approved,
            hide_secrets: false,
            made: None,
        }
    }

    /// Texts made of the same few parts, in another order for each seed, are
    /// the hardest ones to compare.
    fn digits(seed: u64) -> Vec<String> {
        (1..200_000_u64).map(|n| ((n.wrapping_mul(n).wrapping_mul(seed) >> 7) % 16).to_string()).collect()
    }

    /// One call of each tool that changes files.
    fn changes(path: &str) -> [(&'static str, Value); 3] {
        [
            (tool::WRITE_FILE, json!({"path": path, "content": "new"})),
            (tool::EDIT_FILE, json!({"path": path, "old_string": "old", "new_string": "new"})),
            (tool::DELETE_FILE, json!({"path": path})),
        ]
    }

    #[test]
    fn replaces_a_whole_file_and_undoes_it() {
        let f = Fixture::new();
        let original = f.file("info.md");
        let outcome = f.call(tool::WRITE_FILE, json!({"path": "info.md", "content": "flower"}));
        assert!(!outcome.is_error, "{}", outcome.content);
        assert_eq!(f.file("info.md"), "flower\n");
        let change = outcome.change.unwrap();
        assert_eq!(change.kind, ChangeKind::Update);
        assert!(!revert(&f.ws, &change).is_error);
        assert_eq!(f.file("info.md"), original);
    }

    #[test]
    fn preview_does_not_write() {
        let f = Fixture::new();
        let input = json!({"path": "src/util.py", "old_string": "2 * x", "new_string": "x + x"});
        let outcome = f.call_as(tool::EDIT_FILE, input, Mode::Preview);
        assert!(outcome.change.is_some());
        assert!(f.file("src/util.py").contains("2 * x"));
    }

    #[test]
    fn undo_refuses_to_discard_newer_work() {
        let f = Fixture::new();
        let change = f.call(tool::WRITE_FILE, json!({"path": "info.md", "content": "flower"})).change.unwrap();
        fs::write(f.ws.dir().join("info.md"), "edited by hand").unwrap();
        assert!(revert(&f.ws, &change).is_error);
        assert_eq!(f.file("info.md"), "edited by hand");
    }

    #[test]
    fn undo_finds_the_very_same_file() {
        let f = Fixture::new();
        f.write("@info.md", "other\n");
        let change = f.call(tool::DELETE_FILE, json!({"path": "@info.md"})).change.unwrap();
        assert_eq!(change.path, "@info.md");
        let outcome = revert(&f.ws, &change);
        assert!(!outcome.is_error, "{}", outcome.content);
        assert_eq!(f.file("@info.md"), "other\n");
    }

    #[test]
    fn undo_does_not_delete_through_a_link() {
        let f = Fixture::new();
        let change = f.call(tool::WRITE_FILE, json!({"path": "new.md", "content": "same"})).change.unwrap();
        f.write("mine.md", "same\n");
        fs::remove_file(f.ws.dir().join("new.md")).unwrap();
        f.link("new.md", "mine.md");
        assert!(revert(&f.ws, &change).is_error);
        assert_eq!(f.file("mine.md"), "same\n");
    }

    #[test]
    fn undo_does_not_wait_for_a_file_that_never_ends() {
        let f = Fixture::new();
        let change = f.call(tool::WRITE_FILE, json!({"path": "info.md", "content": "flower"})).change.unwrap();
        fs::remove_file(f.ws.dir().join("info.md")).unwrap();
        f.trap("info.md", "pipe");
        assert!(f.soon(move |ws| revert(ws, &change)).is_error);
    }

    #[test]
    fn writes_what_was_approved_and_nothing_else() {
        let f = Fixture::new();
        for (name, input) in changes("notes.md") {
            f.write("notes.md", "old\n");
            let outcome = f.call_after(name, &input, || {});
            assert!(!outcome.is_error, "{}", outcome.content);
            assert!(!fs::read_to_string(f.ws.dir().join("notes.md")).is_ok_and(|text| text.contains("old")), "{name}");

            f.write("notes.md", "old\n");
            let outcome = f.call_after(name, &input, || f.write("notes.md", "old, and saved by the user\n"));
            assert!(outcome.is_error && outcome.change.is_none());
            assert!(outcome.content.contains("notes.md changed") && outcome.content.contains("read_file"));
            assert_eq!(f.file("notes.md"), "old, and saved by the user\n", "{name}");

            // Here the change cannot even be planned any more.
            f.write("notes.md", "old\n");
            let outcome = f.call_after(name, &input, || f.write("notes.md", "binary\0"));
            assert!(outcome.content.contains("notes.md changed"), "{name}: {}", outcome.content);
            assert_eq!(f.file("notes.md"), "binary\0");
        }
    }

    #[test]
    fn a_file_saved_after_the_change_was_planned_is_kept() {
        let f = Fixture::new();
        for (name, input) in changes("notes.md") {
            f.write("notes.md", "old\n");
            let plan = plan(&f.ws, name, &input).unwrap();
            f.write("notes.md", "old, and saved by the user\n");
            assert!(files::commit(plan).unwrap_err().to_string().contains("notes.md changed"), "{name}");
            assert_eq!(f.file("notes.md"), "old, and saved by the user\n", "{name}");
        }
        let plan = plan(&f.ws, tool::WRITE_FILE, &json!({"path": "new.md", "content": "new"})).unwrap();
        f.write("new.md", "from the user\n");
        assert!(files::commit(plan).is_err());
        assert_eq!(f.file("new.md"), "from the user\n");
    }

    #[test]
    fn an_approved_file_that_appeared_meanwhile_is_kept() {
        let f = Fixture::new();
        let input = json!({"path": "new.md", "content": "new"});
        assert!(f.call_after(tool::WRITE_FILE, &input, || f.write("new.md", "from the user\n")).is_error);
        assert_eq!(f.file("new.md"), "from the user\n");
    }

    #[test]
    fn what_belongs_to_git_is_never_changed() {
        let f = Fixture::new();
        fs::create_dir_all(f.ws.dir().join("docs")).unwrap();
        for file in [".git/config", ".git/hooks/run", ".bare/HEAD", ".bare/refs/a", ".bare/objects/a", ".bare/config"] {
            f.write(file, "old\n");
        }
        f.write("tree/.git", "gitdir: ../.git/worktrees/tree\n");
        f.link("docs/settings", "../.git/config");
        f.link("hooks", ".git/hooks");
        let paths = [
            ".git/config",
            "docs/settings",
            "hooks/run",
            "hooks/pre-commit",
            ".GIT/config",
            "src/../.git/config",
            "src/.git/config",
            "src/.git",
            "tree/.git",
            ".bare/config",
        ];
        for path in paths {
            for (name, input) in changes(path) {
                for mode in [Mode::Preview, Mode::Apply] {
                    let outcome = f.call_as(name, input.clone(), mode);
                    assert!(outcome.is_error && outcome.change.is_none(), "{name} {path}: {}", outcome.content);
                }
            }
            let outcome = f.call(tool::WRITE_FILE, json!({"path": path, "content": "new"}));
            assert!(outcome.content.contains("belongs to Git"), "{path}: {}", outcome.content);
        }
        assert_eq!((f.file(".git/config"), f.file(".bare/config")), ("old\n".into(), "old\n".into()));
        assert!(!f.ws.dir().join(".git/hooks/pre-commit").exists() && !f.ws.dir().join("src/.git").exists());
        assert_eq!(f.call(tool::READ_FILE, json!({"path": ".git/config"})).content, "old");
    }

    #[test]
    fn files_that_keep_secrets_are_not_shown_while_they_are_hidden() {
        let f = Fixture::new();
        f.write(".env", "TOKEN=tulip\n");
        f.write("src/notes.md", "TOKEN is in .env\n");
        f.link("settings.txt", ".env");
        let hiding = f.ws.clone().hiding_secrets(true);
        let hidden = |name: &str, input: Value| call(&hiding, &request(name, input, None), Mode::Preview);

        for path in [".env", "settings.txt"] {
            let outcome = hidden(tool::READ_FILE, json!({ "path": path }));
            assert!(outcome.is_error && !outcome.content.contains("tulip"), "{path}: {}", outcome.content);
            let edit = json!({"path": path, "old_string": "TOKEN=rose", "new_string": "TOKEN=lily"});
            let outcome = hidden(tool::EDIT_FILE, edit);
            assert!(outcome.is_error && !outcome.content.contains("tulip"), "{path}: {}", outcome.content);
        }
        let found = hidden(tool::SEARCH_FILES, json!({"pattern": "TOKEN"})).content;
        assert!(found.contains("notes.md") && !found.contains("tulip") && found.contains("left out"), "{found}");
        let found = hidden(tool::SEARCH_FILES, json!({"pattern": "tulip"})).content;
        assert!(found.starts_with("No matches for tulip.\n") && found.contains("left out"), "{found}");
        let found = hidden(tool::SEARCH_FILES, json!({"pattern": "TOKEN", "path": ".env"})).content;
        assert!(!found.contains("tulip"), "{found}");
        assert!(f.call(tool::READ_FILE, json!({"path": ".env"})).content.contains("tulip"));
    }

    #[test]
    fn undo_does_not_change_what_belongs_to_git() {
        let f = Fixture::new();
        f.write(".git/config", "old\n");
        let bytes = |text: &str| Some(text.as_bytes().to_vec());
        let change = FileChange {
            path: ".git/config".into(),
            kind: ChangeKind::Update,
            before: bytes("new\n"),
            after: bytes("old\n"),
        };
        assert!(revert(&f.ws, &change).is_error);
        assert_eq!(f.file(".git/config"), "old\n");
    }

    #[test]
    fn a_working_folder_inside_git_is_read_only() {
        let f = Fixture::new();
        f.write(".git/hooks/run", "old\n");
        let ws = Root::new(f.ws.dir()).unwrap().workspace(".git/hooks").unwrap();
        for (name, input) in changes("run") {
            assert!(call(&ws, &request(name, input, None), Mode::Apply).content.contains("belongs to Git"), "{name}");
        }
        assert_eq!(f.file(".git/hooks/run"), "old\n");
    }

    #[test]
    fn files_that_only_sound_like_git_can_be_changed() {
        let f = Fixture::new();
        // A tree inside a bare repository, as `git worktree add` makes it.
        for file in ["site/HEAD", "site/refs/a", "site/objects/a", "site/main/.git"] {
            f.write(file, "x\n");
        }
        for path in [".gitignore", ".github/ci.yml", "notes.git/a.md", "refs/a", "site/main/src/a.md"] {
            let outcome = f.call(tool::WRITE_FILE, json!({"path": path, "content": "new"}));
            assert!(!outcome.is_error, "{path}: {}", outcome.content);
        }
    }

    #[test]
    fn deleting_a_link_leaves_the_file_it_points_to() {
        let f = Fixture::new();
        f.link("alias.md", "info.md");
        f.link("broken.md", "nowhere.md");
        f.link("code", "src");
        for (path, target) in [("alias.md", "info.md"), ("broken.md", "nowhere.md"), ("code", "src")] {
            let outcome = f.call(tool::DELETE_FILE, json!({"path": path}));
            assert!(
                outcome.is_error && outcome.content.contains(&format!("a link to {target}")),
                "{}",
                outcome.content
            );
            assert!(f.ws.dir().join(path).is_symlink());
        }
        assert!(f.file("info.md").starts_with("# Title"));
        assert!(!f.call(tool::DELETE_FILE, json!({"path": "code/util.py"})).is_error, "a folder may be a link");
        assert!(f.call(tool::DELETE_FILE, json!({"path": "."})).content.contains("is a folder"));
    }

    #[test]
    fn a_name_that_is_not_text_is_not_mistaken_for_another() {
        use std::os::unix::ffi::OsStrExt as _;
        let f = Fixture::new();
        let real = std::ffi::OsStr::from_bytes(b"caf\xE9.md");
        fs::write(f.ws.dir().join(real), "old\n").unwrap();
        symlink(real, f.ws.dir().join("cafe.md")).unwrap();
        let files = || fs::read_dir(f.ws.dir()).unwrap().count();
        let before = files();
        assert!(f.call(tool::WRITE_FILE, json!({"path": "cafe.md", "content": "new"})).is_error);
        assert_eq!(files(), before);
    }

    #[test]
    fn creates_nested_files_and_undo_removes_them() {
        let f = Fixture::new();
        let outcome = f.call(tool::WRITE_FILE, json!({"path": "docs/a/b.md", "content": "hi\n"}));
        let change = outcome.change.unwrap();
        assert_eq!((change.kind, f.file("docs/a/b.md").as_str()), (ChangeKind::Create, "hi\n"));
        revert(&f.ws, &change);
        assert!(!f.ws.dir().join("docs/a/b.md").exists());
    }

    #[test]
    fn a_picture_takes_the_place_of_no_other_and_can_be_undone() {
        let f = Fixture::new();
        let paint = |path: &str, made: &[u8]| {
            let asked = request(tool::CREATE_IMAGE, json!({ "path": path }), None);
            call(&f.ws, &ToolRequest { made: Some(made.to_vec()), ..asked }, Mode::Apply)
        };
        let saved = |outcome: &ToolOutcome| outcome.change.as_ref().map(|change| change.path.clone()).unwrap();
        for (path, expected) in [
            ("art/cat.png", "art/cat.png"),
            ("art/cat.png", "art/cat-2.png"),
            ("art/cat-2.JPG", "art/cat-3.png"),
            ("Mr. Whiskers", "Mr. Whiskers.png"),
            ("trip-2024.png", "trip-2024.png"),
            ("trip-2024.png", "trip-2024-2.png"),
        ] {
            let planned = f.call_as(tool::CREATE_IMAGE, json!({ "path": path }), Mode::Preview);
            assert!(!f.ws.dir().join(expected).exists(), "{path}: it was only planned");
            let outcome = paint(path, b"\x89PNG\0one");
            assert_eq!((saved(&planned).as_str(), saved(&outcome).as_str()), (expected, expected), "{path}");
        }
        let change = paint("dog.png", b"\x89PNG\0dog").change.unwrap();
        assert_eq!(fs::read(f.ws.dir().join("dog.png")).unwrap(), b"\x89PNG\0dog");
        assert!(!revert(&f.ws, &change).is_error && !f.ws.dir().join("dog.png").exists());

        let change = paint("dog.png", b"\x89PNG\0dog").change.unwrap();
        fs::write(f.ws.dir().join("dog.png"), b"\x89PNG\0retouched").unwrap();
        assert!(revert(&f.ws, &change).is_error, "somebody has worked on it since");
    }

    #[test]
    fn a_picture_goes_only_where_a_file_may_go() {
        let f = Fixture::new();
        f.write(".git/config", "old\n");
        f.link("next.png", "nowhere.png");
        for path in ["../cat.png", ".git/cat.png", ".", "src", "next.png"] {
            let outcome = f.call_as(tool::CREATE_IMAGE, json!({ "path": path }), Mode::Preview);
            assert!(outcome.is_error && outcome.change.is_none(), "{path}: {}", outcome.content);
        }
    }

    #[test]
    fn only_a_picture_that_is_there_can_be_changed() {
        let f = Fixture::new();
        f.write("beach.png", "photo");
        f.write("logo.svg", "<svg/>");
        let change = |picture: &str| {
            f.call_as(tool::EDIT_IMAGE, json!({ "picture": picture, "path": "pink.png" }), Mode::Preview)
        };
        assert_eq!(change("beach.png").change.unwrap().path, "pink.png");
        assert!(change("beech.png").content.contains("Did you mean: beach.png?"));
        assert!(change("logo.svg").content.contains("use edit_file"));
        assert!(f.call(tool::READ_FILE, json!({ "path": "beach.png" })).content.contains("call it without reading"));
        assert_eq!(f.call(tool::READ_FILE, json!({ "path": "logo.svg" })).content, "<svg/>");
        let icon = f.call_as(tool::CREATE_IMAGE, json!({ "path": "gear.SVG" }), Mode::Preview);
        assert!(icon.is_error && icon.content.contains("with write_file"));
        // One that the user sent, which others look for.
        assert!(!change("0190f6a4-0000-7000-8000-000000000001").is_error);
    }

    #[test]
    fn keeps_file_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let f = Fixture::new();
        let script = f.ws.dir().join("run.sh");
        fs::write(&script, "echo 1\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        f.call(tool::EDIT_FILE, json!({"path": "run.sh", "old_string": "1", "new_string": "2"}));
        assert_eq!(fs::metadata(&script).unwrap().permissions().mode() & 0o777, 0o755);
    }

    #[test]
    fn deletes_and_restores() {
        let f = Fixture::new();
        let change = f.call(tool::DELETE_FILE, json!({"path": "info.md"})).change.unwrap();
        assert!(!f.ws.dir().join("info.md").exists());
        assert!(!revert(&f.ws, &change).is_error);
        assert!(f.file("info.md").starts_with("# Title"));
        assert!(f.call(tool::DELETE_FILE, json!({"path": "src"})).is_error);
    }

    #[test]
    fn refuses_abbreviated_rewrites() {
        let f = Fixture::new();
        let input = json!({"path": "src/util.py", "content": "import os\n# ... rest of the code unchanged ...\n"});
        assert!(f.call(tool::WRITE_FILE, input).is_error);
        assert!(f.file("src/util.py").contains("def double"));
    }

    #[test]
    fn missing_files_get_a_suggestion() {
        let f = Fixture::new();
        let outcome = f.call(tool::READ_FILE, json!({"path": "infos.md"}));
        assert!(outcome.is_error && outcome.content.contains("info.md"), "{}", outcome.content);
    }

    #[test]
    fn special_files_are_refused_instead_of_blocking() {
        let f = Fixture::new();
        f.trap("pipe", "pipe");
        assert!(f.call(tool::READ_FILE, json!({"path": "pipe"})).content.contains("not a regular file"));
        assert!(f.call(tool::WRITE_FILE, json!({"path": "pipe", "content": "x"})).is_error);
    }

    #[test]
    fn reads_in_pages() {
        let f = Fixture::new();
        let page = f.call(tool::READ_FILE, json!({"path": "info.md", "offset": 2, "limit": 1})).content;
        assert_eq!(page, "line 2\n[Lines 2-2 of 3. To continue, call read_file with offset=3.]");
        let whole = f.call(tool::READ_FILE, json!({"path": "info.md"})).content;
        assert_eq!(whole, "# Title\nline 2\nline 3");
    }

    #[test]
    fn search_and_find_skip_dependencies() {
        let f = Fixture::new();
        assert_eq!(
            f.call(tool::SEARCH_FILES, json!({"pattern": "def double"})).content,
            "src/util.py:1: def double(x):"
        );
        assert_eq!(f.call(tool::FIND_FILES, json!({"pattern": "*.py"})).content, "src/util.py");
        assert_eq!(f.call(tool::FIND_FILES, json!({"pattern": "util"})).content, "src/util.py");
        assert_eq!(f.call(tool::FIND_FILES, json!({"pattern": "src/**/*.py"})).content, "src/util.py");
        let invalid_regex = f.call(tool::SEARCH_FILES, json!({"pattern": "double(x"}));
        assert!(invalid_regex.content.contains("src/util.py:1"), "{}", invalid_regex.content);
    }

    #[test]
    fn ignore_files_are_followed_the_way_git_does() {
        let f = Fixture::new();
        f.write(".gitignore", "# note\n*.log\n!keep.log\n/top.txt\nout/\nbroken[\ndocs/*.tmp\n");
        f.write(".git/info/exclude", "mine.txt\n");
        f.write("src/.gitignore", "\u{feff}!deep.log\r\n/only.txt\r\n");
        f.write("src/.ignore", "*.py\n");
        for file in ["a.log", "keep.log", "top.txt", "mine.txt", "out/a.txt", "docs/a.tmp", "docs/top.txt"] {
            f.write(file, "x\n");
        }
        for file in ["b.log", "deep.log", "only.txt", "out", "sub/only.txt", "sub/a.log", "sub/mine.txt"] {
            f.write(&format!("src/{file}"), "x\n");
        }
        let everywhere = [
            ".gitignore",
            "docs/top.txt",
            "info.md",
            "keep.log",
            "src/.gitignore",
            "src/.ignore",
            "src/deep.log",
            "src/out",
            "src/sub/only.txt",
        ];
        assert_eq!(f.found(json!({"pattern": "*"})), everywhere);
        assert_eq!(f.found(json!({"pattern": "*", "path": "src/sub"})), ["src/sub/only.txt"]);
        assert_eq!(f.found(json!({"pattern": "*", "path": "out"})), ["out/a.txt"], "asked for by name");
    }

    #[test]
    fn ignore_files_that_never_end_are_left_alone() {
        for file in [".gitignore", ".ignore", ".git/info/exclude", "src/.gitignore"] {
            for endless in ["/dev/zero", "pipe"] {
                let f = Fixture::new();
                fs::create_dir_all(f.ws.dir().join(".git/info")).unwrap();
                f.trap(file, endless);
                assert_eq!(f.soon(|ws| suggest(ws, "info", 5)), ["info.md"], "{file}");
            }
        }
        let f = Fixture::new();
        f.write(".gitignore", &"info.md\n".repeat(1 << 20));
        assert_eq!(f.soon(|ws| suggest(ws, "info", 5)), ["info.md"], "far too long to be real");
    }

    #[test]
    fn long_ignore_files_inside_each_other_do_not_add_up() {
        let f = Fixture::new();
        let patterns = (0..5000).fold(String::new(), |text, n| text + &format!("a{n}?*[bc]x*/**/d*{n}\n"));
        for depth in 0..40 {
            f.write(&format!("{}.gitignore", "d/".repeat(depth)), &patterns);
        }
        f.write("info/.gitignore", "*.log\n");
        f.write("info/a.log", "x\n");
        assert_eq!(f.soon(|ws| suggest(ws, "info", 5)), ["info.md", "info/.gitignore"], "the short ones still count");
    }

    #[test]
    fn a_very_deep_folder_is_walked() {
        let f = Fixture::new();
        f.write(&format!("{}/deep.md", "d/".repeat(1500)), "x\n");
        assert_eq!(f.soon(|ws| suggest(ws, "deep.md", 1)).len(), 1);
    }

    #[test]
    fn folders_do_not_stay_open_while_what_is_inside_them_is_visited() {
        let f = Fixture::new();
        for depth in 0..50 {
            f.write(&format!("{}later.md", "d/".repeat(depth)), "x\n");
        }
        let still_open = || {
            let files = fs::read_dir("/proc/self/fd").unwrap().flatten();
            files.filter(|file| fs::read_link(file.path()).is_ok_and(|path| path.starts_with(f.ws.dir()))).count()
        };
        let mut most = 0;
        walk::walk(&f.ws, f.ws.dir(), |_| {
            most = most.max(still_open());
            true
        });
        assert_eq!(most, 0, "a deep tree would use up what the whole runner may have open");
    }

    #[test]
    fn instructions_come_from_the_folder_and_are_short() {
        let instructions = |f: &Fixture| f.soon(summary).instructions.map(|found| found.text);
        let f = Fixture::new();
        f.write("CLAUDE.md", "use tabs\n");
        f.link("AGENTS.md", "CLAUDE.md");
        assert_eq!(instructions(&f).as_deref(), Some("use tabs\n"));

        for endless in ["/dev/zero", "/etc/passwd", "pipe"] {
            let f = Fixture::new();
            f.trap("AGENTS.md", endless);
            assert_eq!(instructions(&f), None, "{endless}");
            f.write("CLAUDE.md", "use tabs\n");
            assert_eq!(instructions(&f).as_deref(), Some("use tabs\n"), "the next one counts");
        }

        let f = Fixture::new();
        f.write("AGENTS.md", &format!("a{}", "é".repeat(5 << 20)));
        let text = instructions(&f).unwrap();
        assert!(text.len() < 100_000 && text.starts_with("aéé") && text.ends_with('é'), "{}", text.len());
    }

    #[test]
    fn lists_special_files_as_what_they_are() {
        let f = Fixture::new();
        f.trap("pipe", "pipe");
        let listing = f.call(tool::LIST_DIRECTORY, json!({})).content;
        assert_eq!(listing, "node_modules/\nsrc/\ninfo.md (22 B)\npipe");
    }

    #[test]
    fn a_wrong_name_or_text_does_not_take_forever() {
        let f = Fixture::new();
        f.write("wide.txt", &digits(2_654_435_761).concat());
        let input = json!({"path": "wide.txt", "old_string": digits(3_266_489_917).concat(), "new_string": "x"});
        assert!(f.soon(move |ws| call(ws, &request(tool::EDIT_FILE, input, None), Mode::Preview)).is_error);
    }

    #[test]
    fn replacing_a_long_file_does_not_take_forever() {
        let f = Fixture::new();
        f.write("long.txt", &digits(2_654_435_761).join("\n"));
        let input = json!({"path": "long.txt", "content": digits(3_266_489_917).join("\n")});
        assert!(!f.soon(move |ws| call(ws, &request(tool::WRITE_FILE, input, None), Mode::Preview)).is_error);
    }

    #[test]
    fn lists_folders_first() {
        let f = Fixture::new();
        let listing = f.call(tool::LIST_DIRECTORY, json!({})).content;
        assert_eq!(listing, "node_modules/\nsrc/\ninfo.md (22 B)");
    }

    #[test]
    fn suggests_files_for_mentions() {
        let f = Fixture::new();
        assert_eq!(suggest(&f.ws, "info", 5), ["info.md"]);
        assert_eq!(suggest(&f.ws, "util", 5), ["src/util.py"]);
        assert_eq!(suggest(&f.ws, "", 5).len(), 2);
    }
}
