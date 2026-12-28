//! Stands between the runner and one command: this same program, started again
//! as a process of its own. Whatever the command starts stays below it, even
//! what leaves the group or loses its parent, and it only ends after all of
//! that has ended.

use std::{
    collections::HashSet,
    env, fs, io, iter,
    os::{fd::AsFd as _, unix::process::CommandExt as _},
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant},
};

use anyhow::Context as _;
use nix::{
    errno::Errno,
    sys::{
        prctl,
        signal::{Signal, kill, killpg},
        wait::{WaitPidFlag, WaitStatus, waitpid},
    },
    unistd::{Pid, getpgid, getpgrp, getpid, setsid},
};
use tokio::{
    io::AsyncReadExt as _,
    net::unix::pipe,
    signal::unix::{self, SignalKind},
    sync::Mutex,
    time::{sleep, timeout},
};

/// The argument that makes a supervisor of this program.
pub const SUPERVISE: &str = "supervise";
/// The variables that hold the command, and the folder where it runs. If they
/// were arguments, `pkill -f` would find its own text there and kill the
/// supervisor.
pub const COMMAND: &str = "ASTOR_COMMAND";
pub const FOLDER: &str = "ASTOR_FOLDER";
/// The time to leave things tidy between SIGTERM and SIGKILL.
pub const GRACE: Duration = Duration::from_secs(2);
/// How long to insist on stopping programs before killing the ones found so far.
const MAX_FREEZE: Duration = Duration::from_secs(1);
const SHORTEST_PAUSE: Duration = Duration::from_millis(5);
/// Some programs cannot be killed for a while, such as one stuck on a network
/// disk, and looking at them all the time would keep the processor busy.
const LONGEST_PAUSE: Duration = Duration::from_millis(500);

/// The supervisors that a runner has started and not reaped yet.
pub type Supervisors = Mutex<HashSet<Pid>>;

/// Runs one command and ends with its exit code. It is told to stop by the end
/// of its standard input, which also comes when the runner dies.
#[tokio::main(flavor = "current_thread")]
pub async fn supervise() -> anyhow::Result<ExitCode> {
    // From here on, only descendants can be in the groups that are signalled.
    setsid().context("cannot start a session")?;
    prctl::set_child_subreaper(true)?;
    let mut child_ended = unix::signal(SignalKind::child())?;
    let mut told_to_stop = unix::signal(SignalKind::terminate())?;
    let mut runner = pipe::Receiver::from_owned_fd(io::stdin().as_fd().try_clone_to_owned()?)?;

    let shell = start_shell().context("cannot start bash")?;
    let code = tokio::select! {
        code = end_of(shell, &mut child_ended) => code,
        _ = told_to_stop.recv() => killed_by(Signal::SIGTERM),
        _ = runner.read_u8() => killed_by(Signal::SIGTERM),
    };
    if timeout(GRACE, ask_all_to_end(&mut child_ended)).await.is_err() {
        kill_all(&Supervisors::default()).await;
    }
    Ok(ExitCode::from(code))
}

fn start_shell() -> anyhow::Result<Pid> {
    let shell = Command::new("bash")
        .arg("-c")
        .arg(env::var_os(COMMAND).context("there is no command")?)
        .current_dir(env::var_os(FOLDER).context("there is no folder")?)
        .env_remove(COMMAND)
        .env_remove(FOLDER)
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()?;
    Ok(Pid::from_raw(shell.id().try_into()?))
}

/// The code that shells give to a program that ended by a signal.
fn killed_by(signal: Signal) -> u8 {
    u8::try_from(128 + signal as i32).unwrap_or(u8::MAX)
}

/// Waits for the shell, and reaps the orphans that end before it.
async fn end_of(shell: Pid, child_ended: &mut unix::Signal) -> u8 {
    loop {
        match waitpid(None, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => {
                child_ended.recv().await;
            }
            Ok(WaitStatus::Exited(pid, code)) if pid == shell => return u8::try_from(code).unwrap_or(u8::MAX),
            Ok(WaitStatus::Signaled(pid, signal, _)) if pid == shell => return killed_by(signal),
            // Real-time signals have no name in `nix`, which then does not say who ended.
            Err(_) if kill(shell, None).is_err() => return 128,
            _ => {}
        }
    }
}

/// Asks everything below this process to end, until nothing is left. What a
/// child leaves behind when it ends becomes a child of this process.
async fn ask_all_to_end(child_ended: &mut unix::Signal) {
    let mut asked = HashSet::new();
    let mut pause = SHORTEST_PAUSE;
    while anyone_left() {
        for child in processes().filter(|process| process.parent == getpid()) {
            ask_to_end(child.pid, &mut asked);
        }
        let _ = timeout(pause, child_ended.recv()).await;
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// Asks a child and its whole group, and only once: some programs take a second
/// SIGTERM as an order to leave things as they are.
fn ask_to_end(child: Pid, asked: &mut HashSet<Pid>) {
    let group = getpgid(Some(child)).ok().filter(|group| *group != getpgrp());
    if asked.insert(group.unwrap_or(child)) {
        let _ = group.map_or_else(|| kill(child, Signal::SIGTERM), |group| killpg(group, Signal::SIGTERM));
    }
}

/// Kills everything below this process, until nothing is left. The supervisors
/// in `spared` stay, with everything that is below them.
pub async fn kill_all(spared: &Supervisors) {
    let mut pause = SHORTEST_PAUSE;
    loop {
        // What has ended still counts until it is reaped here. That is why a
        // program cannot hide by leaving a copy and ending while we look.
        let family = freeze(spared).await;
        if family.is_empty() {
            return;
        }
        for pid in family {
            let _ = kill(pid, Signal::SIGKILL);
            let _ = waitpid(pid, Some(WaitPidFlag::WNOHANG));
        }
        sleep(pause).await;
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// Stops everything below this process, and returns what has to be killed. A
/// program that only starts copies of itself would do it faster than they can
/// be killed, but the ones that are stopped still count towards the system's limit.
async fn freeze(spared: &Supervisors) -> HashSet<Pid> {
    let deadline = Instant::now() + MAX_FREEZE;
    let mut family = HashSet::new();
    loop {
        let (now, still) = stop_family(&*spared.lock().await);
        let finished = still && now == family;
        family = now;
        if finished || Instant::now() > deadline {
            return family;
        }
        sleep(SHORTEST_PAUSE).await;
    }
}

/// Tells everything below this process to stop. Returns all of it, and whether
/// it was already still.
fn stop_family(spared: &HashSet<Pid>) -> (HashSet<Pid>, bool) {
    let mut family = HashSet::new();
    let mut still = true;
    let mut others = Vec::new();
    for process in processes() {
        if process.parent != getpid() {
            others.push(process);
        } else if !spared.contains(&process.pid) {
            still &= process.stop();
            family.insert(process.pid);
        }
    }
    // Parents are usually older than their children, so once is almost always enough.
    others.reverse();
    let mut known = 0;
    while family.len() > known {
        known = family.len();
        for process in &others {
            if family.contains(&process.parent) && family.insert(process.pid) {
                still &= process.stop();
            }
        }
    }
    (family, still)
}

fn anyone_left() -> bool {
    loop {
        match waitpid(None, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => return true,
            Err(Errno::ECHILD) => return false,
            _ => {}
        }
    }
}

struct Process {
    pid: Pid,
    parent: Pid,
    state: char,
}

impl Process {
    /// Returns whether it could not do anything when it was looked at: stopped,
    /// ended, or in a wait that it can only leave to stop.
    fn stop(&self) -> bool {
        let _ = kill(self.pid, Signal::SIGSTOP);
        matches!(self.state, 'T' | 't' | 'Z' | 'X' | 'D')
    }
}

/// Every process there is, each one looked at as soon as it is found, to catch
/// a program that replaces itself with a copy all the time. That copy is always
/// the newest child of this process, so the children are here twice: first, if
/// the kernel lists them apart, and then with all the others.
fn processes() -> impl Iterator<Item = Process> {
    let children = fs::read_to_string(format!("/proc/self/task/{}/children", getpid())).unwrap_or_default();
    let children: Vec<i32> = children.split_whitespace().rev().filter_map(|pid| pid.parse().ok()).collect();
    let everyone = iter::once_with(|| {
        let mut pids: Vec<i32> = fs::read_dir("/proc").map_or_default(|entries| {
            entries.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect()
        });
        pids.sort_unstable();
        pids.into_iter().rev()
    });
    children.into_iter().chain(everyone.flatten()).filter_map(look_at)
}

fn look_at(pid: i32) -> Option<Process> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    // "pid (name) state parent ...", where the name can have anything in it.
    let stat = String::from_utf8_lossy(&stat);
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let state = fields.next()?.chars().next()?;
    Some(Process { pid: Pid::from_raw(pid), parent: Pid::from_raw(fields.next()?.parse().ok()?), state })
}
