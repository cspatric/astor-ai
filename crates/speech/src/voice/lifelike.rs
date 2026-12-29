//! Lifelike engines: they breathe, hesitate, and have the accent of whoever was
//! recorded. They need a graphics card.
//!
//! Each one is a program of its own, qwentts.cpp or omnivoice.cpp, because only
//! stopping it gives back all the memory of the card, which the models that write
//! also want. The two are siblings, and answer to the same requests.

use std::{
    collections::VecDeque,
    fs,
    io::{BufRead as _, BufReader, Read},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, bail, ensure};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde_json::{Value, json};
use ureq::Agent;

use super::{Engine, Line, ThisText, trim::Trim};
use crate::lazy::Lazy;

const TALKER: &str = "talker.gguf";
const CODEC: &str = "codec.gguf";
const CARD: &str = "/dev/nvidiactl";

const TIME_TO_START: Duration = Duration::from_secs(60);
/// Sound comes in well under a second, and then all the time. This is for a card
/// that stopped working.
const TIME_TO_ANSWER: Duration = Duration::from_secs(20);

/// The same sentence always comes out the same.
const SEED: u32 = 7;

/// What one program has different from the other.
pub struct Make {
    /// The variable that says where it is. Its libraries are next to it.
    program: &'static str,
    /// What there is of each voice: a recording, in the codes of the codec, what
    /// is said in it, and sometimes how the voice sounds.
    parts: &'static [&'static str],
    options: &'static [&'static str],
    /// How to say a text of so many characters.
    manner: fn(usize) -> Value,
}

/// Speaks as it goes, one word after the other, so it starts sooner.
pub static QWEN: Make = Make {
    program: "QWEN_SERVER",
    parts: &["rvq", "txt", "spk"],
    options: &[],
    // Steady enough to keep the accent, and free enough to have some life. About
    // 0.8 frames per character are normal. Once in a while it does not know when
    // to stop, and this is where it does.
    manner: |length| json!({ "temperature": 0.75, "top_p": 0.95, "max_new_tokens": length * 5 / 4 + 25 }),
};

/// Plans the whole sentence before saying it. That takes a little longer to
/// start, and the intonation is better for it.
pub static OMNIVOICE: Make = Make {
    program: "OMNIVOICE_SERVER",
    parts: &["rvq", "txt"],
    // With 8 passes it swallows words. With 16 it sounds the same as with 12.
    options: &["--steps", "12", "--temperature", "0.6"],
    manner: |_| json!({}),
};

pub struct Lifelike {
    make: &'static Make,
    server: Lazy<Server>,
    web: Agent,
}

impl Lifelike {
    pub fn new(make: &'static Make, folder: &Path) -> anyhow::Result<Self> {
        for file in [TALKER, CODEC] {
            ensure!(folder.join(file).is_file(), "there is no {file}");
        }
        ensure!(Path::new(CARD).exists(), "there is no graphics card");
        let program = std::env::var_os(make.program).with_context(|| format!("{} is not set", make.program))?;
        Ok(Self::with(make, program.into(), folder, TIME_TO_ANSWER))
    }

    fn with(make: &'static Make, program: PathBuf, folder: &Path, patience: Duration) -> Self {
        // Without the proxy of the environment, which is for other computers.
        let web: Agent = Agent::config_builder().proxy(None).timeout_per_read(Some(patience)).build().into();
        let (folder, caller) = (folder.to_owned(), web.clone());
        Self { make, server: Lazy::new(move || Server::start(make, &program, &folder, &caller)), web }
    }

    fn ask(&self, server: Arc<Server>, line: &Line<'_>) -> anyhow::Result<(Arc<Server>, ureq::Body)> {
        let mut request = (self.make.manner)(line.text.chars().count());
        request["input"] = line.text.into();
        request["voice"] = line.voice.into();
        request["language"] = line.language.into();
        request["response_format"] = "pcm".into();
        request["seed"] = SEED.into();
        match self.web.post(server.at("/v1/audio/speech")).send_json(request) {
            Ok(response) => Ok((server, response.into_body())),
            Err(error @ ureq::Error::StatusCode(_)) => {
                Err(ThisText(format!("{error}: {}", server.last_words())).into())
            }
            Err(error) => Err(self.lost(&server, error)),
        }
    }

    /// The program died, or no longer answers. It is stopped when nobody else
    /// is using it, and that frees the card.
    fn lost(&self, server: &Arc<Server>, error: impl Into<anyhow::Error>) -> anyhow::Error {
        self.server.let_go(server);
        error.into().context(server.last_words())
    }
}

impl Engine for Lifelike {
    fn say(&self, line: &Line<'_>, play: &mut dyn FnMut(&[u8]) -> bool) -> anyhow::Result<()> {
        let (server, body) = self.ask(self.server.get()?, line).or_else(|error| {
            // Another one would refuse too, and would be on the same stuck card.
            if let Some(ureq::Error::StatusCode(_) | ureq::Error::Timeout(_)) = error.downcast_ref() {
                return Err(error);
            }
            // It may have died since the last time: another one can do it.
            tracing::warn!("trying again: {error:#}");
            self.ask(self.server.get()?, line)
        })?;
        // Leaving this early closes the connection, and that stops the work.
        let (mut sound, mut trim, mut piece) = (body.into_reader(), Trim::default(), [0; 4096]);
        loop {
            let read = sound.read(&mut piece).map_err(|error| self.lost(&server, error))?;
            if read == 0 {
                break;
            }
            let heard = trim.pass(&piece[..read]);
            if !heard.is_empty() && !play(&heard) {
                return Ok(());
            }
        }
        play(&trim.end().ok_or_else(|| ThisText("there was only silence".to_owned()))?);
        Ok(())
    }

    fn rest(&self, idle: Duration) {
        self.server.rest(idle);
    }

    fn is_loaded(&self) -> bool {
        self.server.is_here()
    }
}

impl Make {
    /// Whether nothing is missing from a voice, as after a download that stopped.
    pub fn is_whole(&self, folder: &Path, voice: &str) -> bool {
        self.parts.iter().all(|part| folder.join(format!("{voice}.{part}")).is_file())
    }
}

/// The program, for as long as this is kept.
struct Server {
    process: Mutex<Child>,
    address: String,
    said: Arc<Mutex<VecDeque<String>>>,
}

impl Server {
    fn start(make: &Make, program: &Path, folder: &Path, web: &Agent) -> anyhow::Result<Self> {
        let started = Instant::now();
        // Free a moment ago, which is as good as it gets.
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port().to_string();
        let mut process = Command::new(program)
            .args(["--host", "127.0.0.1", "--port", &port, "--device", "CUDA0"])
            .args(make.options)
            .arg("--model")
            .arg(folder.join(TALKER))
            .arg("--codec")
            .arg(folder.join(CODEC))
            .env("LD_LIBRARY_PATH", program.parent().unwrap_or(program))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot run {}", program.display()))?;
        let said = Arc::new(Mutex::new(VecDeque::new()));
        let mut listener = process.stderr.take().map(|errors| {
            let said = said.clone();
            thread::spawn(move || remember(errors, &said))
        });
        let server = Self { process: Mutex::new(process), address: format!("http://127.0.0.1:{port}"), said };
        while web.get(server.at("/health")).call().is_err() {
            if let Some(status) = server.process().try_wait()? {
                // Everything it said has to be read first.
                listener.take().map(thread::JoinHandle::join);
                bail!("the voice stopped, {status}: {}", server.last_words());
            }
            ensure!(started.elapsed() < TIME_TO_START, "the voice takes too long: {}", server.last_words());
            thread::sleep(Duration::from_millis(50));
        }
        server.learn(make, folder, web)?;
        tracing::info!("the voice is ready after {:.1?}", started.elapsed());
        Ok(server)
    }

    /// Introduces each voice.
    fn learn(&self, make: &Make, folder: &Path, web: &Agent) -> anyhow::Result<()> {
        let read = |path: &Path| fs::read(path).with_context(|| path.display().to_string());
        for entry in fs::read_dir(folder)? {
            let recording = entry?.path();
            let name = recording.file_stem().unwrap_or_default().to_string_lossy();
            if recording.extension().is_none_or(|extension| extension != "rvq") || !make.is_whole(folder, &name) {
                continue;
            }
            let said = String::from_utf8(read(&recording.with_extension("txt"))?)?;
            let mut voice = json!({ "name": name, "ref_text": said.trim() });
            for part in make.parts.iter().filter(|part| **part != "txt") {
                voice[format!("{part}_b64")] = BASE64_STANDARD.encode(read(&recording.with_extension(part))?).into();
            }
            match web.post(self.at("/v1/audio/voices")).send_json(voice) {
                // The others can still speak.
                Err(error @ ureq::Error::StatusCode(_)) => {
                    tracing::warn!("{} is not a voice: {error}", recording.display());
                }
                learned => {
                    learned.with_context(|| format!("cannot introduce {}", recording.display()))?;
                }
            }
        }
        Ok(())
    }

    fn at(&self, path: &str) -> String {
        format!("{}{path}", self.address)
    }

    fn process(&self) -> MutexGuard<'_, Child> {
        self.process.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn last_words(&self) -> String {
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        said.iter().map(String::as_str).collect::<Vec<_>>().join(" | ")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let mut process = self.process();
        if let Err(error) = process.kill().and_then(|()| process.wait()) {
            tracing::error!("cannot stop the voice: {error}");
        }
    }
}

/// Reads everything, or the program would block on a full pipe, and keeps the last lines.
fn remember(errors: impl Read, said: &Mutex<VecDeque<String>>) {
    for line in BufReader::new(errors).split(b'\n').map_while(Result::ok) {
        let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
        if said.len() == 4 {
            said.pop_front();
        }
        said.push_back(String::from_utf8_lossy(&line).into_owned());
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use axum::{
        Json, Router,
        body::Body,
        http::StatusCode,
        response::{IntoResponse as _, Response},
        routing::{get, post},
    };
    use serde_json::Value;
    use tokio::time;
    use tokio_stream::StreamExt as _;

    use super::*;
    use crate::samples::to_bytes;

    /// A stand-in for the real program: this same test binary, asked to run only
    /// [`pretend`].
    struct Stage {
        folder: tempfile::TempDir,
        engine: Lifelike,
    }

    impl Stage {
        fn new(script: &str) -> Self {
            Self::with(&QWEN, script)
        }

        fn with(make: &'static Make, script: &str) -> Self {
            let folder = tempfile::tempdir().unwrap();
            for (name, said) in [("anna", "Hello there."), ("ben", "Good evening.\n")] {
                fs::write(folder.path().join(name).with_extension("rvq"), "codes").unwrap();
                fs::write(folder.path().join(name).with_extension("spk"), "speaker").unwrap();
                fs::write(folder.path().join(name).with_extension("txt"), said).unwrap();
            }
            let program = folder.path().join("program");
            let tests = std::env::current_exe().unwrap();
            let script = script.replace("PRETEND", &format!("exec {} --ignored --nocapture pretend", tests.display()));
            fs::write(&program, format!("#!/bin/sh\nexport PORT=$4 OPTIONS=\"$*\" LOG={}\n{script}\n", log(&folder)))
                .unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            let engine = Lifelike::with(make, program, folder.path(), Duration::from_secs(2));
            Self { folder, engine }
        }

        fn starts(&self) -> usize {
            self.log().iter().filter(|line| line.get("options").is_some()).count()
        }

        /// Whether the last program to start is still there.
        fn is_running(&self) -> bool {
            let log = self.log();
            let process = log.iter().rev().find_map(|line| line.get("process")).unwrap();
            Path::new(&format!("/proc/{process}")).exists()
        }

        fn say(&self, voice: &str, text: &str) -> anyhow::Result<usize> {
            let mut heard = 0;
            self.engine.say(&line(voice, text), &mut |piece| {
                heard += piece.len();
                true
            })?;
            Ok(heard)
        }

        fn log(&self) -> Vec<Value> {
            let log = fs::read_to_string(log(&self.folder)).unwrap();
            log.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
        }
    }

    fn line<'a>(voice: &'a str, text: &'a str) -> Line<'a> {
        Line { voice, text, language: "english" }
    }

    fn log(folder: &tempfile::TempDir) -> String {
        folder.path().join("log").display().to_string()
    }

    /// Writes down what it is asked, and says one second for each word.
    #[tokio::test]
    #[ignore = "it is the stand-in, and not a test"]
    async fn pretend() {
        fn note(line: &Value) {
            use std::io::Write as _;
            let mut log = fs::File::options().create(true).append(true).open(std::env::var("LOG").unwrap()).unwrap();
            writeln!(log, "{line}").unwrap();
        }
        async fn speak(Json(asked): Json<Value>) -> Response {
            note(&asked);
            let text = asked["input"].as_str().unwrap();
            let one_second = |level| to_bytes(&vec![level; 24_000]);
            match text {
                "crash" => std::process::exit(3),
                "refuse" => StatusCode::BAD_REQUEST.into_response(),
                "ignore" => std::future::pending().await,
                "hush" => one_second(0.0).into_response(),
                // One second, and then no more.
                "die" | "hang" => {
                    let wait = Duration::from_millis(if text == "die" { 200 } else { 60_000 });
                    let sound = tokio_stream::iter([Duration::ZERO, wait]).then(move |wait| async move {
                        time::sleep(wait).await;
                        if !wait.is_zero() {
                            std::process::exit(3);
                        }
                        anyhow::Ok(one_second(0.2))
                    });
                    Body::from_stream(sound).into_response()
                }
                _ => one_second(0.2).repeat(text.split(' ').count()).into_response(),
            }
        }
        async fn learn(Json(voice): Json<Value>) -> StatusCode {
            note(&voice);
            if voice["ref_text"] == "refuse" { StatusCode::BAD_REQUEST } else { StatusCode::OK }
        }
        let routes = Router::new()
            .route("/health", get(async || "ok"))
            .route("/v1/audio/voices", post(learn))
            .route("/v1/audio/speech", post(speak));
        note(&json!({ "options": std::env::var("OPTIONS").unwrap(), "process": std::process::id() }));
        let address = format!("127.0.0.1:{}", std::env::var("PORT").unwrap());
        axum::serve(tokio::net::TcpListener::bind(address).await.unwrap(), routes).await.unwrap();
    }

    #[test]
    fn it_learns_the_voices_and_speaks() {
        let stage = Stage::new("PRETEND");
        assert_eq!(stage.say("ben", "two words").unwrap(), 2 * 48_000);
        stage.say("anna", "again").unwrap();

        let log = stage.log();
        assert_eq!(log.len(), 5, "it starts once: {log:#?}");
        let ben = log[1..3].iter().find(|voice| voice["name"] == "ben").unwrap();
        assert_eq!((&ben["ref_text"], &ben["rvq_b64"]), (&json!("Good evening."), &json!("Y29kZXM=")));
        assert_eq!(ben["spk_b64"], "c3BlYWtlcg==");
        assert_eq!((&log[3]["voice"], &log[3]["max_new_tokens"]), (&json!("ben"), &json!(36)));
        assert_eq!(log[3]["language"], "english");
    }

    #[test]
    fn each_program_is_asked_in_its_own_way() {
        let stage = Stage::with(&OMNIVOICE, "PRETEND");
        assert_eq!(stage.say("ben", "two words").unwrap(), 2 * 48_000);
        let log = stage.log();
        assert!(
            log[0]["options"].as_str().unwrap().ends_with(
                "--steps 12 --temperature 0.6 --model MODEL --codec CODEC"
                    .replace("MODEL", &stage.folder.path().join(TALKER).display().to_string())
                    .replace("CODEC", &stage.folder.path().join(CODEC).display().to_string())
                    .as_str()
            ),
            "{}",
            log[0]
        );
        assert_eq!((log[1].get("spk_b64"), log[3].get("max_new_tokens")), (None, None));
    }

    #[test]
    fn it_comes_back_after_a_crash() {
        let stage = Stage::new("PRETEND");
        assert!(!stage.say("ben", "crash").unwrap_err().is::<ThisText>());
        assert_eq!(stage.say("ben", "fine").unwrap(), 48_000);
        assert_eq!(stage.starts(), 3, "once, again for the second attempt, and for the next sentence");
    }

    #[test]
    fn a_sentence_that_stops_in_the_middle_is_an_error() {
        let stage = Stage::new("PRETEND");
        for (starts, text) in [(1, "die"), (2, "hang")] {
            let mut heard = 0;
            let mut play = |piece: &[u8]| {
                heard += piece.len();
                true
            };
            assert!(stage.engine.say(&line("ben", text), &mut play).is_err(), "{text}");
            assert_eq!((heard, stage.starts()), (48_000, starts), "{text}");
            assert!(!stage.is_running(), "{text}");
            assert_eq!(stage.say("ben", "fine").unwrap(), 48_000, "after {text}");
        }
        assert_eq!(stage.starts(), 3);
    }

    #[test]
    fn a_refusal_does_not_stop_the_program() {
        let stage = Stage::new("PRETEND");
        assert!(stage.say("ben", "refuse").unwrap_err().is::<ThisText>());
        assert_eq!(stage.say("ben", "fine").unwrap(), 48_000);
        assert_eq!(stage.starts(), 1);
    }

    #[test]
    fn a_program_that_does_not_answer_is_stopped() {
        let stage = Stage::new("PRETEND");
        assert!(stage.say("ben", "ignore").is_err());
        assert!(!stage.is_running());
        assert_eq!(stage.starts(), 1, "nobody waits for it twice");
        assert_eq!(stage.say("ben", "fine").unwrap(), 48_000);
    }

    #[test]
    fn silence_is_not_an_answer() {
        let stage = Stage::new("PRETEND");
        let mut played = false;
        let said = stage.engine.say(&line("ben", "hush"), &mut |_| {
            played = true;
            true
        });
        assert!(said.unwrap_err().is::<ThisText>() && !played);
    }

    #[test]
    fn a_broken_recording_does_not_silence_the_others() {
        let stage = Stage::new("PRETEND");
        let add = |file: &str, content: &str| fs::write(stage.folder.path().join(file), content).unwrap();
        add("unfinished.rvq", "codes");
        for (part, content) in [("rvq", "codes"), ("spk", "speaker"), ("txt", "refuse")] {
            add(&format!("wrong.{part}"), content);
        }
        assert_eq!(stage.say("ben", "fine").unwrap(), 48_000);
    }

    #[test]
    fn a_proxy_is_not_for_programs_on_this_computer() {
        let test = "voice::lifelike::tests::it_learns_the_voices_and_speaks";
        let mut again = Command::new(std::env::current_exe().unwrap());
        let ran = again.args(["--exact", test]).env("HTTP_PROXY", "http://127.0.0.1:9").output().unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && said.contains("1 passed"), "{said}");
    }

    #[test]
    fn resting_stops_the_program() {
        let stage = Stage::new("PRETEND");
        stage.say("ben", "hi").unwrap();
        stage.engine.rest(Duration::from_mins(1));
        assert!(stage.is_running());
        stage.engine.rest(Duration::ZERO);
        assert!(!stage.is_running());
    }

    #[test]
    fn its_last_words_explain_why_it_did_not_start() {
        let stage = Stage::new("echo '{\"options\":0}' >> $LOG; echo loading >&2; echo 'out of memory' >&2; exit 1");
        let error = format!("{:#}", stage.say("ben", "hi").unwrap_err());
        assert!(error.contains("loading | out of memory"), "{error}");
        assert_eq!(stage.starts(), 1, "another attempt would end the same");
    }

    #[test]
    fn last_words_can_be_in_any_encoding() {
        let said = Mutex::new(VecDeque::new());
        remember(&b"one\nbad \xff\ntwo\n"[..], &said);
        assert_eq!(said.into_inner().unwrap(), ["one", "bad \u{fffd}", "two"]);
    }
}
