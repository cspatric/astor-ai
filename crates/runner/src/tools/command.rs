//! Starts shell commands, each one under a supervisor that leaves nothing of it
//! running, and streams what they write until they end, take too long, or are
//! no longer wanted.

use std::{
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use astor_protocol::CommandEvent;
use nix::{sys::prctl, unistd::Pid};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _},
    process::{Child, Command},
    sync::{mpsc, watch},
    task::JoinSet,
    time::{sleep, timeout},
};

use crate::{
    paths::Workspace,
    supervisor::{COMMAND, FOLDER, GRACE, SUPERVISE, Supervisors, kill_all},
};

const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
/// How long each step may take once the command is over. Only hundreds of
/// programs that keep starting others need nearly as much, or one that not even
/// SIGKILL ends, such as one stuck on a network disk.
const MAX_FAREWELL: Duration = Duration::from_secs(GRACE.as_secs() + 8);
const PASSED_ENV: [&str; 8] = ["PATH", "HOME", "LANG", "LC_ALL", "TZ", "USER", "CARGO_HOME", "RUSTUP_HOME"];

/// The commands of one runner.
pub struct Commands {
    program: PathBuf,
    stopping: watch::Sender<bool>,
    supervisors: Arc<Supervisors>,
}

impl Commands {
    /// `program` is where `astor-runner` is, to be started again as a supervisor.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), stopping: watch::Sender::new(false), supervisors: Arc::default() }
    }

    /// Stops the commands that are running, and any that start later.
    pub fn stop(&self) {
        self.stopping.send_replace(true);
    }

    pub(crate) async fn start(
        &self,
        ws: &Workspace,
        command: &str,
        limit: Duration,
    ) -> std::io::Result<mpsc::Receiver<CommandEvent>> {
        let mut program = Command::new(&self.program);
        program
            .arg(SUPERVISE)
            .env_clear()
            .envs(PASSED_ENV.iter().filter_map(|key| std::env::var(key).ok().map(|value| (*key, value))))
            .envs([("TERM", "dumb"), ("NO_COLOR", "1"), ("PAGER", "cat"), ("GIT_PAGER", "cat"), ("CI", "1")])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env(COMMAND, command)
            .env(FOLDER, ws.dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut supervisor = Supervisor::start(&mut program, self.supervisors.clone()).await?;

        let (events, receiver) = mpsc::channel(256);
        let sent = Arc::new(AtomicUsize::new(0));
        let mut output = JoinSet::new();
        if let Some(pipe) = supervisor.process.stdout.take() {
            output.spawn(relay(pipe, events.clone(), sent.clone()));
        }
        if let Some(pipe) = supervisor.process.stderr.take() {
            output.spawn(relay(pipe, events.clone(), sent));
        }
        tokio::spawn(follow(supervisor, output, limit, self.stopping.subscribe(), events));
        Ok(receiver)
    }
}

/// Waits for a command to end, or ends it, and reports how it went.
async fn follow(
    mut supervisor: Supervisor,
    mut output: JoinSet<()>,
    limit: Duration,
    mut stopping: watch::Receiver<bool>,
    events: mpsc::Sender<CommandEvent>,
) {
    // The supervisor stops when this is closed, even if it is because the runner died.
    let lifeline = supervisor.process.stdin.take();
    let (mut code, mut timed_out) = (None, false);
    tokio::select! {
        status = supervisor.process.wait() => code = status.ok().and_then(|status| status.code()),
        () = sleep(limit) => timed_out = true,
        () = events.closed() => {}
        Ok(_) = stopping.wait_for(|stopping| *stopping) => {}
    }
    drop(lifeline);
    supervisor.finish().await;
    // Whoever asked may have stopped reading without leaving.
    let _ = timeout(MAX_FAREWELL, async { while output.join_next().await.is_some() {} }).await;
    output.shutdown().await;
    let _ = events.send(CommandEvent::Exit { code, timed_out }).await;
}

/// The process that stands between the runner and one command.
struct Supervisor {
    process: Child,
    pid: Pid,
    all: Arc<Supervisors>,
}

impl Supervisor {
    async fn start(program: &mut Command, all: Arc<Supervisors>) -> std::io::Result<Self> {
        // Held from before it exists until it is known, or it would look like an orphan.
        let mut known = all.lock().await;
        let process = program.spawn()?;
        let pid = process.id().and_then(|id| id.try_into().ok()).map(Pid::from_raw);
        let pid = pid.ok_or_else(|| std::io::Error::other("the supervisor ended before it started"))?;
        known.insert(pid);
        drop(known);
        Ok(Self { process, pid, all })
    }

    /// Waits until nothing of the command is left. The supervisor sees to that,
    /// unless the command killed it or stopped it. Then what was below it comes
    /// to this process, which ends it instead.
    async fn finish(mut self) {
        if timeout(MAX_FAREWELL, self.process.wait()).await.is_err() {
            let _ = timeout(MAX_FAREWELL, self.process.kill()).await;
        }
        self.all.lock().await.remove(&self.pid);
        // Without this setting nothing comes, and other children are not ours to kill.
        if prctl::get_child_subreaper() == Ok(true) {
            let killing = tokio::spawn(async move { kill_all(&self.all).await });
            let _ = timeout(MAX_FAREWELL, killing).await;
        }
    }
}

/// Sends what comes from a pipe, up to the limit that both pipes share.
async fn relay(mut pipe: impl AsyncRead + Unpin, events: mpsc::Sender<CommandEvent>, sent: Arc<AtomicUsize>) {
    let mut decoder = encoding_rs::UTF_8.new_decoder_without_bom_handling();
    let mut buffer = vec![0; 8192];
    while let Ok(read @ 1..) = pipe.read(&mut buffer).await {
        let before = sent.fetch_add(read, Ordering::Relaxed);
        if before >= MAX_OUTPUT_BYTES {
            continue;
        }
        let mut data = String::with_capacity(decoder.max_utf8_buffer_length(read).unwrap_or(read * 3));
        let _ = decoder.decode_to_string(&buffer[..read], &mut data, false);
        if before + read >= MAX_OUTPUT_BYTES {
            data.push_str("\n[Output limit reached; the rest is not shown.]\n");
        }
        if !data.is_empty() && events.send(CommandEvent::Output { data }).await.is_err() {
            break;
        }
    }
}
