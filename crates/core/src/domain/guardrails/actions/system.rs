//! This computer: what would break it, open it to others, or change what it runs.

use std::sync::LazyLock;

use regex::Regex;

use super::{Known, is_last_letter, known, makers, shell::Invocation, upstream, verb, written};
use crate::domain::guardrails::Reason;

const KNOWN: [Known; 14] = [
    (Reason::NeedsPrivileges, "sudo su doas pkexec run0 visudo chroot nsenter mount umount setcap", ""),
    (Reason::NeedsPrivileges, "insmod modprobe rmmod iptables ip6tables nft ufw firewall-cmd", ""),
    (Reason::NeedsPrivileges, "useradd userdel usermod adduser deluser groupadd groupdel passwd chpasswd", ""),
    (Reason::DestroysTheSystem, "wipefs fdisk sfdisk cfdisk gdisk parted shutdown reboot poweroff halt", ""),
    (Reason::DestroysTheSystem, "systemctl", "poweroff reboot halt"),
    (Reason::OpensABackDoor, "xmrig minerd cpuminer ethminer nbminer cgminer bfgminer", ""),
    (Reason::RunsOnItsOwn, "at batch launchctl systemd-run", ""),
    (Reason::RunsOnItsOwn, "systemctl", "enable link"),
    (Reason::InstallsSoftware, "pipx uvx bunx easy_install", ""),
    (Reason::InstallsSoftware, "npm pnpm yarn bun deno", "install i add ci update upgrade up create dlx"),
    (Reason::InstallsSoftware, "yarn", "-"),
    (Reason::InstallsSoftware, "pip pip3 poetry pdm pipenv uv conda mamba gem bundle composer", INSTALL),
    (Reason::InstallsSoftware, "apt apt-get aptitude dnf yum zypper apk brew snap flatpak rustup asdf mise", INSTALL),
    (Reason::InstallsSoftware, "cargo go dotnet", "install add get binstall"),
];
const INSTALL: &str = "install reinstall add require sync create update upgrade full-upgrade dist-upgrade";

/// Folders that tools make again when they are missing.
const REPLACEABLE: [&str; 20] = [
    "*.pyc",
    ".cache",
    ".gradle",
    ".mypy_cache",
    ".next",
    ".nuxt",
    ".parcel-cache",
    ".pytest_cache",
    ".ruff_cache",
    ".svelte-kit",
    ".turbo",
    ".venv",
    "__pycache__",
    "build",
    "coverage",
    "dist",
    "node_modules",
    "out",
    "target",
    "venv",
];

/// Folders of the system in which nothing can be spared.
const OF_THE_SYSTEM: [&str; 12] =
    ["bin", "boot", "dev", "etc", "lib", "lib32", "lib64", "proc", "root", "sbin", "sys", "usr"];
/// Folders with everything that somebody has.
const OF_THE_USER: [&str; 10] =
    ["Desktop", "Documents", "Downloads", "Music", "Pictures", "Videos", ".config", ".gnupg", ".local", ".ssh"];

static DISK: LazyLock<Regex> = LazyLock::new(|| pattern(r"^/dev/(?:sd|hd|vd|xvd|nvme|mmcblk|disk|mapper/)"));
static AS_ANOTHER_USER: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:[ugoa]*[+=][rwxXt]*s|[2467][0-7]{3}$)"));
static REMOTE_SHELL: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?is)(?:socket|\bnet\b|tcp).*(?:dup2|pty\.spawn|/bin/(?:ba|da|z)?sh\b|cmd\.exe)"));
static LOSES_DATA: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\b(?:drop\s+(?:database|schema|table)|truncate\s+(?:table\s+)?\w)"));

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("it is a valid pattern")
}

/// Whether a file is run by others, without asking: editors, Git, and the desktop
/// do that with some, on the user's computer and out of the container.
pub fn starts_by_itself(file: &str) -> bool {
    const FOLDERS: [&str; 8] =
        [".vscode", ".idea", ".husky", "autostart", "cron.d", "cron.daily", "systemd", "launchagents"];
    const FILES: [&str; 9] = [
        ".bash_login",
        ".bash_profile",
        ".bashrc",
        ".profile",
        ".xprofile",
        ".zprofile",
        ".zshenv",
        ".zshrc",
        "config.fish",
    ];
    let file = file.to_lowercase();
    let parts: Vec<&str> = file.split('/').collect();
    parts.iter().any(|part| FOLDERS.contains(part))
        || parts.windows(2).any(|pair| pair == [".git", "hooks"])
        || parts.last().is_some_and(|name| FILES.contains(name) || name.ends_with(".desktop"))
}

pub fn of_changing(file: &str) -> Vec<Reason> {
    let checks = [(Reason::ChangesAstor, is_of_astor(file)), (Reason::RunsOnItsOwn, starts_by_itself(file))];
    checks.into_iter().filter(|(_, is_so)| *is_so).map(|(reason, _)| reason).collect()
}

pub fn of_running(line: &[Invocation]) -> Vec<Reason> {
    let mut found: Vec<Reason> = line.iter().flat_map(|one| known(&KNOWN, one)).collect();
    for one in line {
        let checks = [
            (Reason::NeedsPrivileges, needs_privileges(one)),
            (Reason::DestroysTheSystem, destroys_the_system(one)),
            (Reason::OpensABackDoor, opens_a_back_door(line, one)),
            (Reason::ChangesAstor, changes_astor(one)),
            (Reason::RunsADownload, runs_a_download(line, one)),
            (Reason::DeletesFiles, deletes_files(one)),
            (Reason::RunsOnItsOwn, runs_on_its_own(one)),
            (Reason::InstallsSoftware, installs_software(one)),
        ];
        found.extend(checks.into_iter().filter(|(_, is_so)| *is_so).map(|(reason, _)| reason));
    }
    found
}

fn needs_privileges(one: &Invocation) -> bool {
    let first = one.operands().next().map_or("", |word| word.text.as_str());
    match one.program.as_str() {
        "chmod" => AS_ANOTHER_USER.is_match(first),
        "chown" | "chgrp" => first.split(':').any(|name| name == "root"),
        "sysctl" => one.has("w", &["write"]),
        _ => false,
    }
}

fn destroys_the_system(one: &Invocation) -> bool {
    let is_vital = |word: &super::Word| is_vital(&word.text);
    let is_recursive = one.has("rR", &["recursive"]);
    let of_a_program = match one.program.as_str() {
        "rm" => one.has("", &["no-preserve-root"]) || is_recursive && one.operands().any(is_vital),
        "chmod" | "chown" | "chgrp" => is_recursive && one.operands().skip(1).any(is_vital),
        "mv" => one.operands().rev().skip(1).any(is_vital),
        "find" => {
            let is_filtered = one.args.iter().any(|word| word.text.ends_with("name") || word.text.ends_with("path"));
            !is_filtered && one.operands().any(is_vital) && deletes_files(one)
        }
        // Each copy starts two more.
        ":" => one.fed_by.is_some(),
        program => program.starts_with("mkfs"),
    };
    of_a_program || written(one).into_iter().any(|file| DISK.is_match(file))
}

/// Whether deleting this would take along the system, or all that the user has.
fn is_vital(path: &str) -> bool {
    let is_home = ["~", "$HOME"]
        .iter()
        .any(|home| path.strip_prefix(home).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')));
    let mut parts: Vec<&str> = if is_home { vec!["home", "user"] } else { Vec::new() };
    let rest = if is_home { path.split_once('/').map_or("", |(_, rest)| rest) } else { path };
    for part in rest.split('/').filter(|part| !matches!(*part, "" | "." | "*" | ".*")) {
        match part {
            ".." if parts.last().is_some_and(|last| *last != "..") => drop(parts.pop()),
            _ => parts.push(part),
        }
    }
    if !is_home && !path.starts_with('/') {
        return !parts.is_empty() && parts.iter().all(|part| *part == "..");
    }
    match parts.as_slice() {
        ["tmp"] => false,
        [] | [_] | ["home" | "Users", _] => true,
        ["home" | "Users", _, folder] => OF_THE_USER.contains(folder),
        [first, ..] => OF_THE_SYSTEM.contains(first),
    }
}

fn opens_a_back_door(line: &[Invocation], one: &Invocation) -> bool {
    const TALKS: [&str; 4] = ["nc", "ncat", "netcat", "telnet"];
    let talks = |other: &Invocation| TALKS.contains(&other.program.as_str());
    let words = || one.args.iter().chain(&one.reads).chain(&one.writes).map(|word| word.text.as_str());
    let is_connected = || match one.program.as_str() {
        "socat" => words().any(|word| ["exec:", "system:"].iter().any(|kind| word.to_lowercase().contains(kind))),
        _ if talks(one) => one.has("ec", &["exec", "sh-exec"]) || upstream(line, one.fed_by).any(Invocation::is_shell),
        _ => one.runs_its_input() && upstream(line, one.fed_by).any(talks),
    };
    let code = || one.code().or(one.input.as_ref()).filter(|_| one.is_interpreter());
    // To a program of this computer, it is only a way to know that it is there.
    let leaves = |word: &str| {
        let mut places = ["/dev/tcp/", "/dev/udp/"].iter().filter_map(|sign| word.split_once(sign));
        places.any(|(_, place)| !["localhost/", "127.0.0.1/"].iter().any(|here| place.starts_with(here)))
    };
    words().any(|word| leaves(word) || word.contains("stratum+"))
        || is_connected()
        || code().is_some_and(|code| REMOTE_SHELL.is_match(&code.text))
}

/// Its settings and permissions are only for the user to change.
fn changes_astor(one: &Invocation) -> bool {
    const ADDRESSES: [&str; 2] = ["/v1/guardrails", "/approvals/"];
    one.args.iter().any(|word| ADDRESSES.iter().any(|address| word.text.contains(address)))
        || written(one).into_iter().any(is_of_astor)
}

fn is_of_astor(file: &str) -> bool {
    [".config/astor/", ".local/share/astor/"].iter().any(|folder| file.contains(folder))
}

/// Runs what comes straight from the internet, or what nobody can read.
fn runs_a_download(line: &[Invocation], one: &Invocation) -> bool {
    let is_hidden = |other: &Invocation| match other.program.as_str() {
        "curl" | "wget" | "aria2c" | "http" | "https" | "xh" => true,
        "base64" | "base32" => other.has("dD", &["decode"]),
        "xxd" => other.has("r", &["revert"]),
        "openssl" => other.has("d", &[]),
        _ => false,
    };
    let is_script = one.is_interpreter() || ["source", "."].contains(&one.program.as_str());
    let script = one.operands().next().filter(|_| is_script && one.code().is_none());
    let code = if one.program == "eval" { one.args.iter().collect() } else { Vec::from_iter(one.code().or(script)) };
    let input = one.input.as_ref().filter(|_| one.runs_its_input());
    let is_saved = |file: &str| {
        let name = name_of(file);
        !name.is_empty() && line.iter().filter(|other| is_hidden(other)).any(|other| saves_as(other) == Some(name))
    };
    one.named_by.iter().filter_map(|at| line.get(*at)).any(is_hidden)
        || code.into_iter().chain(input).any(|word| makers(line, word).any(is_hidden))
        || one.runs_its_input() && upstream(line, one.fed_by).any(is_hidden)
        || is_saved(script.map_or(one.program.as_str(), |word| word.text.as_str()))
}

/// The name of the file in which a program leaves what it gets from the internet,
/// whatever the folder: it may be another one by the time the file runs.
fn saves_as(one: &Invocation) -> Option<&str> {
    let (letter, name) = if one.program == "wget" { ('O', "--output-document") } else { ('o', "--output") };
    let named = one.args.windows(2).find(|pair| pair[0].text == name || is_last_letter(&pair[0].text, letter));
    let file = match named {
        Some(pair) => &pair[1],
        None => match one.writes.first() {
            Some(word) => word,
            None if one.program == "wget" || one.has("O", &["remote-name"]) => one.operands().last()?,
            None => return None,
        },
    };
    Some(name_of(&file.text))
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

/// Many at once, or for good.
fn deletes_files(one: &Invocation) -> bool {
    let can_be_made_again = |path: &str| {
        let path = path.trim_end_matches(['/', '*']).trim_end_matches('/');
        path == "/tmp"
            || path.starts_with("/tmp/")
            || path.rsplit('/').next().is_some_and(|name| REPLACEABLE.contains(&name))
    };
    let words: Vec<&str> = one.args.iter().map(|word| word.text.as_str()).collect();
    match one.program.as_str() {
        "rm" => {
            let mut files = one.operands().map(|word| word.text.as_str());
            one.has("rR", &["recursive"]) && !files.all(can_be_made_again) || words.contains(&"*")
        }
        "find" => {
            let name = words.windows(2).find(|pair| pair[0] == "-name").map_or("", |pair| pair[1]);
            words.contains(&"-delete") && !REPLACEABLE.contains(&name)
        }
        "git" => match verb(one) {
            "clean" => one.has("f", &["force"]),
            "reset" => one.has("", &["hard"]),
            "checkout" => words.iter().any(|word| ["--", "."].contains(word)),
            "restore" => !one.has("S", &["staged"]),
            "stash" => ["drop", "clear"].iter().any(|word| words.contains(word)),
            "branch" => one.has("D", &[]),
            _ => false,
        },
        "shred" | "dropdb" => true,
        "psql" | "mysql" | "mariadb" | "sqlite3" => words
            .into_iter()
            .chain(one.input.as_ref().map(|word| word.text.as_str()))
            .any(|word| LOSES_DATA.is_match(word)),
        _ => false,
    }
}

fn runs_on_its_own(one: &Invocation) -> bool {
    /// What Git runs by itself, on the computer of whoever uses the repository.
    const SETTINGS: [&str; 7] =
        ["alias.", "core.editor", "core.fsmonitor", "core.hookspath", "core.pager", "core.sshcommand", "include."];
    let is_setting = |word: &super::Word| {
        let name = word.text.to_lowercase();
        SETTINGS.iter().any(|setting| name.starts_with(setting))
    };
    match one.program.as_str() {
        "crontab" => !one.has("l", &[]),
        "git" if verb(one) == "config" => one.operands().any(is_setting) && one.operands().count() > 2,
        _ => written(one).into_iter().any(starts_by_itself),
    }
}

fn installs_software(one: &Invocation) -> bool {
    match one.program.as_str() {
        "pacman" | "yay" | "paru" => one.has("SU", &["sync", "upgrade"]),
        "dpkg" | "rpm" => one.has("iU", &["install", "upgrade"]),
        "nix-env" => one.has("i", &["install"]),
        // Without a version, it is nearly always a tool that the project has.
        "npx" => {
            one.has("yp", &["yes", "package"]) || one.operands().next().is_some_and(|word| word.text.contains('@'))
        }
        _ => false,
    }
}
