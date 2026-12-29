//! The program itself, which no setting can talk into going further.

use std::{
    net::TcpListener,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use astor_protocol::{ErrorBody, web::ReadRequest};
use reqwest::Client;
use tempfile::TempDir;
use tokio::time::sleep;

const PROGRAM: &str = env!("CARGO_BIN_EXE_astor-browser");
/// Where nobody answers.
const NO_ENGINE: &str = "http://127.0.0.1:9";

struct Running {
    program: Child,
    socket: PathBuf,
}

impl Running {
    async fn inside(folder: &TempDir, settings: &[(&str, &str)]) -> Self {
        let socket = folder.path().join("browser.sock");
        let program = Command::new(PROGRAM)
            .env("LISTEN", format!("unix:{}", socket.display()))
            .env("SEARXNG_URL", NO_ENGINE)
            .envs(settings.iter().copied())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let running = Self { program, socket };
        let started = Instant::now();
        while !running.is_healthy() {
            assert!(started.elapsed() < Duration::from_secs(10), "it never started");
            sleep(Duration::from_millis(20)).await;
        }
        running
    }

    fn is_healthy(&self) -> bool {
        let listen = format!("unix:{}", self.socket.display());
        let health = Command::new(PROGRAM).arg("health").env("LISTEN", listen).stderr(Stdio::null()).status();
        health.unwrap().success()
    }

    async fn refusal(&self, url: &str) -> (u16, String) {
        let client = Client::builder().unix_socket(self.socket.as_path()).no_proxy().build().unwrap();
        let request = ReadRequest { url: url.into(), offset: 0, max_chars: 1000 };
        let answer = client.post("http://localhost/v1/read").json(&request).send().await.unwrap();
        (answer.status().as_u16(), answer.json::<ErrorBody>().await.unwrap().error)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

#[tokio::test]
async fn no_setting_opens_the_way_to_this_computer() {
    let trap = TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let address = format!("http://{}", trap.local_addr().unwrap());
    let proxies = ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"];
    let folder = tempfile::tempdir().unwrap();
    let running = Running::inside(&folder, &proxies.map(|name| (name, &*address))).await;

    let (status, words) = running.refusal(&address).await;
    assert!(status == 400 && words.contains("private network"), "{status} {words}");
    // Nobody has this name, and a proxy would be asked for it all the same.
    let (status, words) = running.refusal("http://nobody.invalid/").await;
    assert!([404, 504].contains(&status), "{status} {words}");
    assert!(trap.accept().is_err(), "somebody knocked");
}

#[tokio::test]
async fn it_starts_after_a_crash_and_ends_when_asked() {
    let folder = tempfile::tempdir().unwrap();
    let mut crashed = Running::inside(&folder, &[]).await;
    crashed.program.kill().unwrap();
    crashed.program.wait().unwrap();
    assert!(!crashed.is_healthy() && crashed.socket.exists());

    let mut running = Running::inside(&folder, &[]).await;
    let asked = Command::new("kill").arg(running.program.id().to_string()).status().unwrap();
    assert!(asked.success() && running.program.wait().unwrap().success());
}

#[test]
fn it_says_what_it_needs() {
    for (argument, searxng, word) in [
        (None, None, "SEARXNG_URL is not set"),
        (None, Some("search"), "SEARXNG_URL cannot be search"),
        (Some("help"), None, "usage: astor-browser"),
    ] {
        let mut program = Command::new(PROGRAM);
        program.env_remove("SEARXNG_URL").args(argument).envs(searxng.map(|url| ("SEARXNG_URL", url)));
        let output = program.output().unwrap();
        let words = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && words.contains(word), "{words}");
    }
}
