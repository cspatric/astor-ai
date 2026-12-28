//! Commands, as whoever calls the runner sees them.

use std::{
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use astor_protocol::CommandEvent;
use astor_runner::{Commands, Root, Runner, router};
use axum::{
    Router,
    body::{Body, BodyDataStream},
    http::{Request, StatusCode, header},
};
use futures_util::{StreamExt as _, future::join_all};
use serde_json::json;
use tokio::time::sleep;
use tower::ServiceExt as _;

const TOKEN: &str = "a token for the tests";
const PROGRAM: &str = env!("CARGO_BIN_EXE_astor-runner");

struct Hands {
    folder: tempfile::TempDir,
    app: Router,
}

/// A command that was started, and what it has said so far.
struct Running {
    body: BodyDataStream,
    output: String,
}

impl Hands {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let root = Root::new(folder.path()).unwrap();
        let app = router(Arc::new(Runner { root, token: TOKEN.into(), commands: Commands::new(PROGRAM) }));
        Self { folder, app }
    }

    async fn start(&self, command: &str, seconds: u64) -> Running {
        let request = Request::post("/v1/commands")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"workspace": "", "command": command, "timeout_seconds": seconds}).to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        Running { body: response.into_body().into_data_stream(), output: String::new() }
    }

    async fn run(&self, command: &str, seconds: u64) -> (String, CommandEvent) {
        let mut running = self.start(command, seconds).await;
        let exit = running.exit().await;
        (running.output, exit)
    }

    fn has(&self, file: &str) -> bool {
        self.folder.path().join(file).exists()
    }
}

impl Running {
    /// One line of JSON always comes in one piece.
    async fn next(&mut self) -> Option<CommandEvent> {
        let line = self.body.next().await?.unwrap();
        assert!(line.ends_with(b"\n"));
        Some(serde_json::from_slice(&line).unwrap())
    }

    async fn until(&mut self, text: &str) {
        while !self.output.contains(text) {
            match self.next().await {
                Some(CommandEvent::Output { data }) => self.output.push_str(&data),
                other => panic!("{text:?} never came: {:?} {other:?}", self.output),
            }
        }
    }

    async fn exit(&mut self) -> CommandEvent {
        loop {
            match self.next().await.expect("an exit event") {
                CommandEvent::Output { data } => self.output.push_str(&data),
                exit @ CommandEvent::Exit { .. } => return exit,
            }
        }
    }
}

/// Checks that whatever wrote to the file `beat` in this folder is gone.
async fn assert_silence(folder: &Path) {
    let beats = || std::fs::metadata(folder.join("beat")).unwrap().len();
    let before = beats();
    sleep(Duration::from_millis(500)).await;
    assert!(before > 10, "it never ran");
    assert_eq!(beats(), before, "it is still running");
}

const fn ended(code: i32) -> CommandEvent {
    CommandEvent::Exit { code: Some(code), timed_out: false }
}

const TIMED_OUT: CommandEvent = CommandEvent::Exit { code: None, timed_out: true };
const LONG_ENOUGH: Duration = Duration::from_millis(4500);

/// Ways in which a program leaves the command that started it. Each of them
/// writes a file within four seconds, if it is still there.
const ESCAPES: [&str; 4] = [
    "setsid sh -c 'sleep 1.5; touch survived' >/dev/null 2>&1 &",
    "(setsid sh -c '(sleep 1.5; touch survived) &' &) >/dev/null 2>&1",
    "setsid sh -c 'trap \"\" TERM HUP; sleep 2; sleep 2; touch survived' &",
    "python3 -c '
import os, time
if os.fork(): os._exit(0)
os.setsid()
if os.fork(): os._exit(0)
os.closerange(0, 100)
time.sleep(1.5)
open(\"survived\", \"w\")'",
];

#[tokio::test]
async fn output_and_exit_code_come_as_they_are() {
    let hands = Hands::new();
    let (output, exit) = hands.run("echo café; echo broken >&2; exit 3", 5).await;
    assert!(output.contains("café\n") && output.contains("broken\n"), "{output}");
    assert_eq!(exit, ended(3));
    assert_eq!(hands.run("true", 5).await, (String::new(), ended(0)));
    assert_eq!(hands.run("pwd", 5).await.0.trim(), hands.folder.path().to_str().unwrap());
}

#[tokio::test]
async fn output_comes_while_the_command_runs() {
    let hands = Hands::new();
    let mut running = hands.start("echo ready; until [ -e go ]; do sleep 0.05; done; echo done", 10).await;
    running.until("ready").await;
    std::fs::write(hands.folder.path().join("go"), "").unwrap();
    assert_eq!(running.exit().await, ended(0));
    assert_eq!(running.output, "ready\ndone\n");
}

#[tokio::test]
async fn long_output_is_cut_and_the_command_goes_on() {
    let hands = Hands::new();
    let (output, exit) = hands.run("head -c 5000000 /dev/zero | tr '\\0' a; touch reached", 10).await;
    assert!(output.len() < 1_100_000 && output.ends_with("the rest is not shown.]\n"), "{}", output.len());
    assert_eq!((exit, hands.has("reached")), (ended(0), true));
}

#[tokio::test]
async fn a_shell_killed_by_a_signal_has_the_usual_code() {
    let hands = Hands::new();
    assert_eq!(hands.run("kill -9 $$", 5).await.1, ended(137));
    let started = Instant::now();
    assert_eq!(hands.run("sleep 30 & kill -s RTMIN+1 $$", 20).await.1, ended(128));
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[tokio::test]
async fn stops_at_the_time_limit() {
    let hands = Hands::new();
    let started = Instant::now();
    let (output, exit) = hands.run("echo first; sleep 30 & sleep 30", 1).await;
    assert_eq!((output.as_str(), exit), ("first\n", TIMED_OUT));
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

#[tokio::test]
async fn does_not_wait_for_background_children() {
    let hands = Hands::new();
    let started = Instant::now();
    let (output, exit) = hands.run("sleep 30 & echo ready", 20).await;
    assert_eq!((output.as_str(), exit), ("ready\n", ended(0)));
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[tokio::test]
async fn nothing_outlives_the_command() {
    let attempts = ESCAPES.map(|escape| async move {
        let hands = Hands::new();
        assert_eq!(hands.run(&format!("{escape}\nsleep 0.2"), 5).await.1, ended(0), "{escape}");
        sleep(LONG_ENOUGH).await;
        assert!(!hands.has("survived"), "{escape}");
    });
    join_all(attempts).await;
}

#[tokio::test]
async fn nothing_outlives_the_time_limit() {
    let attempts = ESCAPES.map(|escape| async move {
        let hands = Hands::new();
        assert_eq!(hands.run(&format!("{escape}\nsleep 30"), 1).await.1, TIMED_OUT, "{escape}");
        sleep(LONG_ENOUGH).await;
        assert!(!hands.has("survived"), "{escape}");
    });
    join_all(attempts).await;
}

#[tokio::test]
async fn nothing_outlives_whoever_asked() {
    let attempts = ESCAPES.map(|escape| async move {
        let hands = Hands::new();
        let mut running = hands.start(&format!("{escape}\necho ready; sleep 1.5; touch survived"), 20).await;
        running.until("ready").await;
        drop(running);
        sleep(LONG_ENOUGH).await;
        assert!(!hands.has("survived"), "{escape}");
    });
    join_all(attempts).await;
}

#[tokio::test]
async fn the_time_limit_also_counts_when_nobody_reads() {
    let hands = Hands::new();
    let mut running = hands.start("for _ in {1..400}; do echo; sleep 0.001; done; sleep 1.5; touch survived", 2).await;
    sleep(LONG_ENOUGH).await;
    assert_eq!(running.exit().await, TIMED_OUT);
    assert!(!hands.has("survived"));
}

#[tokio::test]
async fn a_program_that_never_stops_forking_is_caught() {
    let hands = Hands::new();
    let chain = "import os, time
while True:
    open('beat', 'a').write('.')
    if os.fork(): os._exit(0)
    os.setsid()
";
    std::fs::write(hands.folder.path().join("chain.py"), chain).unwrap();
    assert_eq!(hands.run("for _ in {1..5}; do python3 chain.py & done; sleep 0.5", 10).await.1, ended(0));
    assert_silence(hands.folder.path()).await;
}

#[tokio::test]
async fn programs_deep_inside_each_other_are_caught() {
    // With the second flag, `CLONE_VFORK`, a parent cannot even be stopped while its child runs.
    let chain = "import ctypes, os, signal, sys, time
clone = {'x86_64': 56, 'aarch64': 220}[os.uname().machine]
signal.signal(signal.SIGTERM, signal.SIG_IGN)
for _ in range(int(sys.argv[1])):
    if ctypes.CDLL(None).syscall(clone, int(sys.argv[2], 16) | signal.SIGCHLD, 0, 0, 0, 0):
        os.wait()
        os._exit(0)
while True:
    open('beat', 'a').write('.')
    time.sleep(0.01)
";
    let attempts = ["300 0x0", "30 0x4000"].map(|kind| async move {
        let hands = Hands::new();
        std::fs::write(hands.folder.path().join("chain.py"), chain).unwrap();
        let started = Instant::now();
        assert_eq!(hands.run(&format!("python3 chain.py {kind}"), 2).await.1, TIMED_OUT);
        assert!(started.elapsed() < Duration::from_secs(8), "{kind}: {:?}", started.elapsed());
        assert_silence(hands.folder.path()).await;
    });
    join_all(attempts).await;
}

#[tokio::test]
async fn programs_have_time_to_leave_things_tidy() {
    let hands = Hands::new();
    let tidy =
        |name: &str| format!("trap 'sleep 0.5; touch {name}; exit' TERM; echo ready; while :; do sleep 0.1; done");
    std::fs::write(hands.folder.path().join("server.sh"), tidy("server")).unwrap();
    assert_eq!(hands.run(&format!("setsid bash server.sh & {}", tidy("shell")), 1).await.1, TIMED_OUT);
    assert!(hands.has("shell") && hands.has("server"));
}

#[tokio::test]
async fn programs_that_refuse_to_leave_are_killed() {
    let hands = Hands::new();
    let started = Instant::now();
    assert_eq!(hands.run("trap '' TERM; while :; do sleep 0.1; done", 1).await.1, TIMED_OUT);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[tokio::test]
async fn only_what_the_command_started_is_killed() {
    let mut neighbour = Command::new("sleep").arg("30").spawn().unwrap();
    let hands = Hands::new();
    let mut other = hands.start("echo ready; until [ -e go ]; do sleep 0.05; done", 20).await;
    other.until("ready").await;
    assert_eq!(hands.run("setsid sleep 30 & sleep 30", 1).await.1, TIMED_OUT);
    assert_eq!(hands.run("trap 'kill 0' EXIT; sleep 30 & true", 10).await.1, ended(143));
    assert!(neighbour.try_wait().unwrap().is_none());
    neighbour.kill().unwrap();
    neighbour.wait().unwrap();
    std::fs::write(hands.folder.path().join("go"), "").unwrap();
    assert_eq!(other.exit().await, ended(0));
}

#[tokio::test]
async fn orphans_do_not_pile_up_while_the_command_runs() {
    let hands = Hands::new();
    let command = "for _ in {1..50}; do (true &); done; sleep 0.5; ps -eo ppid=,stat= | grep -c \"^ *$PPID Z\"";
    assert_eq!(hands.run(command, 10).await.0, "0\n");
}

#[tokio::test]
async fn hides_the_runner_environment() {
    let hands = Hands::new();
    let output = hands.run("env", 5).await.0;
    let allowed = "PATH HOME LANG LC_ALL TZ USER CARGO_HOME RUSTUP_HOME TERM NO_COLOR PAGER GIT_PAGER CI \
                   GIT_TERMINAL_PROMPT PWD SHLVL _";
    for line in output.lines() {
        let name = line.split_once('=').unwrap().0;
        assert!(allowed.split_whitespace().any(|allowed| allowed == name), "{line}");
    }
}

/// The program itself, as it is started in the container.
struct Process {
    child: std::process::Child,
    folder: tempfile::TempDir,
}

impl Process {
    async fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let child = Command::new(PROGRAM)
            .env("LISTEN", format!("unix:{}", folder.path().join("socket").display()))
            .env("WORKSPACE_ROOT", folder.path())
            .env("RUNNER_TOKEN", TOKEN)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        while !folder.path().join("socket").exists() {
            sleep(Duration::from_millis(20)).await;
        }
        Self { child, folder }
    }

    /// Sends a command by hand, and returns the connection where its events come.
    async fn send(&self, command: &str) -> tokio::net::UnixStream {
        self.send_for(command, 30).await
    }

    async fn send_for(&self, command: &str, seconds: u64) -> tokio::net::UnixStream {
        use tokio::io::AsyncWriteExt as _;
        let body = json!({"workspace": "", "command": command, "timeout_seconds": seconds}).to_string();
        let mut stream = tokio::net::UnixStream::connect(self.folder.path().join("socket")).await.unwrap();
        let head = format!(
            "POST /v1/commands HTTP/1.1\r\nHost: runner\r\nAuthorization: Bearer {TOKEN}\r\n\
             Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all((head + &body).as_bytes()).await.unwrap();
        stream
    }

    fn signal(&self, name: &str) {
        let pid = self.child.id().to_string();
        assert!(Command::new("kill").args(["-s", name, &pid]).status().unwrap().success());
    }

    async fn wait(&mut self) -> std::process::ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(started.elapsed() < Duration::from_secs(8), "the runner is still there");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn wait_for(path: &Path) {
    let started = Instant::now();
    while !path.exists() {
        assert!(started.elapsed() < Duration::from_secs(5), "{} never appeared", path.display());
        sleep(Duration::from_millis(20)).await;
    }
}

async fn read_all(mut stream: tokio::net::UnixStream) -> String {
    use tokio::io::AsyncReadExt as _;
    let mut text = Vec::new();
    stream.read_to_end(&mut text).await.unwrap();
    String::from_utf8(text).unwrap()
}

#[tokio::test]
async fn the_token_is_out_of_reach_for_commands() {
    let runner = Process::start().await;
    let pid = runner.child.id();
    let command = format!("cat /proc/{pid}/environ /proc/$PPID/environ | tr '\\0' '\\n'; echo $PPID; echo the end");
    let answer = read_all(runner.send(&command).await).await;
    assert!(answer.contains("the end") && !answer.contains(TOKEN), "{answer}");
}

#[tokio::test]
async fn a_command_cannot_get_rid_of_its_supervisor() {
    let attempts = ["KILL", "HUP", "STOP"].map(|signal| async move {
        let runner = Process::start().await;
        let folder = runner.folder.path();
        let beat = "while :; do echo >> beat; sleep 0.01; done";
        let other = runner.send("touch ready; until [ -e go ]; do sleep 0.05; done; echo went well").await;
        wait_for(&folder.join("ready")).await;
        let command = format!("trap '' TERM HUP; setsid bash -c '{beat}' & sleep 0.5; kill -s {signal} $PPID; {beat}");
        let stream = runner.send_for(&command, 2).await;
        assert!(read_all(stream).await.contains(r#"{"type":"exit""#), "{signal}");
        assert_silence(folder).await;

        std::fs::write(folder.join("go"), "").unwrap();
        assert!(read_all(other).await.contains("went well"), "{signal} reached another command");
    });
    join_all(attempts).await;
}

#[tokio::test]
async fn a_runner_that_dies_takes_its_commands_along() {
    let mut runner = Process::start().await;
    let _stream = runner.send(&format!("{}\ntouch ready; sleep 1.5; touch survived", ESCAPES[0])).await;
    wait_for(&runner.folder.path().join("ready")).await;
    runner.signal("KILL");
    runner.wait().await;
    sleep(LONG_ENOUGH).await;
    assert!(!runner.folder.path().join("survived").exists());
}

#[tokio::test]
async fn a_runner_told_to_stop_ends_its_commands_first() {
    let mut runner = Process::start().await;
    let stream = runner.send("trap 'touch tidy; exit' TERM; touch ready; while :; do sleep 0.1; done").await;
    wait_for(&runner.folder.path().join("ready")).await;
    runner.signal("TERM");
    assert!(read_all(stream).await.contains(r#"{"type":"exit","code":null,"timed_out":false}"#));
    assert!(runner.folder.path().join("tidy").exists());
    assert!(runner.wait().await.success());
}
