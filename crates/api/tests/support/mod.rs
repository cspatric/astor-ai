//! Astor as a whole, for tests: real database, real runner on a temporary
//! folder, real workers, and a scripted model behind the API of Ollama.
#![allow(dead_code, reason = "each test binary uses a different part")]

pub mod browser;
pub mod cloud;
pub mod model;
pub mod painter;
pub mod sent;

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
    time::Duration,
};

use astor_api::{
    adapters::{
        Address, Browser, Easel, Endpoint, QwenEmbedding, QwenGuard, QwenReranker, Runner, Speech, ThisComputer,
    },
    config::{Remote, Secret},
    http::{AllowedHosts, router},
    parts::{Outside, Parts, others},
};
use astor_core::{
    domain::{
        computer::{Computer, Memory},
        guardrails::Rulebook,
        memory::Lexicon,
    },
    jobs::Timing,
    ports::Resources,
};
use astor_store::{Store, WORKER, testing::TestDatabase};
use async_trait::async_trait;
use axum::Router;
use serde_json::{Value, json};
use tokio::{net::TcpListener, runtime::Runtime, sync::oneshot, task::JoinHandle, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use model::Model;

const TOKEN: &str = "a token for tests";
/// The ones that the installer brings.
const REAL_HELPERS: [&str; 3] = ["qwen3guard-gen:0.6b", "qwen3-embedding:0.6b", "qwen3-reranker:0.6b"];
const TIMING: Timing = Timing {
    lease: Duration::from_secs(2),
    fallback_poll: Duration::from_millis(200),
    drain: Duration::from_millis(300),
};

/// Where a process finds the others.
#[derive(Clone)]
struct Around {
    ollama: String,
    /// Who judges, who tells what texts mean, and who tells which of them answer a question.
    helpers: [&'static str; 3],
    runner: String,
    speech: Option<String>,
    browser: Option<String>,
    painter: Option<String>,
    anthropic: Option<Remote>,
    openai: Option<Remote>,
}

/// This one, if it had enough memory for the models of every test.
struct LargeComputer(ThisComputer);

#[async_trait]
impl Resources for LargeComputer {
    async fn look(&self) -> Computer {
        let memory = Memory { total: 64_000_000_000, available: 48_000_000_000 };
        Computer { memory: Some(memory), ..self.0.look().await }
    }
}

fn remote(url: &str) -> Remote {
    Remote { url: Some(url.parse().unwrap()), key: Some(Secret::new("a key for tests")) }
}

impl Around {
    async fn parts(&self, store: Store) -> Parts {
        let at = |address: &String| Endpoint::new(&address.parse::<Address>().unwrap()).unwrap();
        let speech = self.speech.as_ref().map(at).map(Speech::new);
        let [judge, embedder, reranker] = self.helpers;
        let outside = Outside {
            store,
            ollama: at(&self.ollama),
            others: others(self.anthropic.as_ref(), self.openai.as_ref()).unwrap(),
            judge: QwenGuard::new(at(&self.ollama), judge.into()),
            embedder: QwenEmbedding::new(at(&self.ollama), embedder.into()),
            reranker: QwenReranker::new(at(&self.ollama), reranker.into()),
            runner: Runner::new(at(&self.runner), TOKEN.into()),
            resources: Arc::new(LargeComputer(ThisComputer { speech: speech.clone() })),
            speech,
            browser: self.browser.as_ref().map(at).map(Browser::new),
            easel: self.painter.as_ref().map(at).map(Easel::new),
            lexicons: vec![Lexicon::english()],
            rules: vec![Rulebook::english()].into(),
        };
        Parts::join(outside).await.unwrap()
    }
}

pub struct Setup<'a> {
    /// The context window of the model.
    pub window: u32,
    /// Whether it is one that thinks before it answers.
    pub thinks: bool,
    /// Whether there is another one next to it, which sees.
    pub sees: bool,
    pub speech: Option<&'a str>,
    pub browser: Option<&'a str>,
    pub painter: Option<&'a str>,
    /// The real one, in place of the scripted model.
    pub ollama: Option<&'a str>,
    /// Where else there are models.
    pub anthropic: Option<&'a str>,
    pub openai: Option<&'a str>,
    /// Whether the process that serves the API also does the jobs.
    pub worker: bool,
}

impl Default for Setup<'_> {
    fn default() -> Self {
        Self {
            window: 32_768,
            thinks: false,
            sees: false,
            speech: None,
            browser: None,
            painter: None,
            ollama: None,
            anthropic: None,
            openai: None,
            worker: true,
        }
    }
}

pub struct TestApp {
    pub url: String,
    pub http: reqwest::Client,
    pub model: Arc<Model>,
    /// Ends the process that serves the API, as a signal would.
    pub closing: CancellationToken,
    around: Around,
    folder: tempfile::TempDir,
    pub database: TestDatabase,
}

impl TestApp {
    pub async fn new() -> Self {
        Self::with(Setup::default()).await
    }

    pub async fn with(setup: Setup<'_>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("info.md"), "# Title\n\nold content\n").unwrap();
        let model = Arc::new(Model::default());
        let root = astor_runner::Root::new(folder.path()).unwrap();
        let commands = astor_runner::Commands::new(runner_program());
        let runner = astor_runner::router(Arc::new(astor_runner::Runner { root, token: TOKEN.into(), commands }));
        let scripted = serve(model::ollama(model.clone(), setup.window, setup.thinks, setup.sees)).await;
        let around = Around {
            helpers: if setup.ollama.is_some() { REAL_HELPERS } else { model::HELPERS },
            ollama: setup.ollama.map_or(scripted, str::to_owned),
            runner: serve(runner).await,
            speech: setup.speech.map(str::to_owned),
            browser: setup.browser.map(str::to_owned),
            painter: setup.painter.map(str::to_owned),
            anthropic: setup.anthropic.map(remote),
            openai: setup.openai.map(remote),
        };

        let database = TestDatabase::called(if setup.worker { WORKER } else { "astor api" }).await;
        let parts = around.parts(database.store.clone()).await;
        if setup.worker {
            let worker = parts.worker("the only one".into(), TIMING).await.unwrap();
            tokio::spawn(worker.run(CancellationToken::new()));
        }
        let closing = CancellationToken::new();
        let url = serve_api(&parts, closing.clone()).await;
        Self { url, http: reqwest::Client::new(), model, closing, around, folder, database }
    }

    /// One more process that serves the API, on the same database.
    pub async fn replica(&self) -> String {
        let store = Store::open(&self.database.url(), "astor api").await.unwrap();
        serve_api(&self.around.parts(store).await, CancellationToken::new()).await
    }

    /// One more process that does the jobs, on the same database.
    pub async fn start_worker(&self) -> WorkerProcess {
        // With threads of its own, so that it can die without warning.
        let runtime = Runtime::new().unwrap();
        let (closing, url, around) = (CancellationToken::new(), self.database.url(), self.around.clone());
        let (ready, is_ready) = oneshot::channel();
        let working = runtime.spawn({
            let closing = closing.clone();
            async move {
                let name = format!("{WORKER} {}", Uuid::now_v7());
                let parts = around.parts(Store::open(&url, &name).await.unwrap()).await;
                let worker = parts.worker(name, TIMING).await.unwrap();
                ready.send(()).unwrap();
                worker.run(closing).await;
                parts.close().await;
            }
        });
        is_ready.await.unwrap();
        WorkerProcess { runtime: Some(runtime), working, closing }
    }

    /// Has it think now about what was left for a quiet moment.
    pub async fn let_it_think(&self) {
        eventually(async || {
            let waiting = "kind in ('learn', 'index')";
            self.database
                .run(&format!("update jobs set available_at = now() where {waiting} and status = 'ready'"))
                .await;
            (self.database.count(&format!("select count(*) from jobs where {waiting}")).await == 0).then_some(())
        })
        .await;
    }

    /// As if nobody had looked after the jobs for this long.
    pub async fn left_alone(&self, minutes: u32) {
        let then = format!("now() - interval '{minutes} minutes'");
        let sql = "seen_at = case when seen_at is not null then";
        self.database.run(&format!("update jobs set available_at = {then}, {sql} {then} end")).await;
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    pub fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    pub async fn send(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let request = self.http.request(method.parse().unwrap(), format!("{}{path}", self.url));
        let request = if body.is_null() { request } else { request.json(&body) };
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    pub async fn get(&self, path: &str) -> Value {
        let (status, body) = self.send("GET", path, Value::Null).await;
        assert_eq!(status, 200, "{path}: {body}");
        body
    }

    /// Starts a conversation with these choices and gives its address.
    pub async fn start(&self, choices: Value) -> String {
        let (status, body) = self.send("POST", "/v1/conversations", choices).await;
        assert_eq!(status, 201, "{body}");
        format!("/v1/conversations/{}", body["id"].as_str().unwrap())
    }

    /// With the first model, whoever else there is.
    pub async fn conversation(&self, mode: &str) -> String {
        let models = self.get("/v1/models").await;
        self.start(json!({ "mode": mode, "model": models["data"][0]["id"] })).await
    }

    /// Asks for something that starts a run, and gives the run.
    pub async fn run(&self, path: &str, body: Value) -> String {
        let (status, body) = self.send("POST", path, body).await;
        assert_eq!(status, 202, "{body}");
        body["run_id"].as_str().unwrap().to_owned()
    }

    pub async fn say(&self, conversation: &str, text: &str) -> String {
        self.run(&format!("{conversation}/messages"), json!({ "content": [{ "type": "text", "text": text }] })).await
    }

    /// Puts another version of the first message in its place, and waits for the
    /// answer.
    pub async fn say_instead(&self, conversation: &str, text: &str, pasted: &[&str]) {
        let content = json!([{ "type": "text", "text": text }]);
        let body = json!({ "content": content, "parent_id": null, "pasted": pasted });
        let run = self.run(&format!("{conversation}/messages"), body).await;
        self.follow(&run, 0).rest().await;
    }

    pub fn follow(&self, run: &str, after: usize) -> Events {
        self.events(&format!("/v1/runs/{run}/events?after={after}"))
    }

    pub fn events(&self, path: &str) -> Events {
        Events { response: None, request: Some(self.http.get(format!("{}{path}", self.url))), buffer: String::new() }
    }

    /// Sends a message and waits for the run to end, giving its events.
    pub async fn exchange(&self, conversation: &str, text: &str) -> Vec<Value> {
        let run = self.say(conversation, text).await;
        self.follow(&run, 0).rest().await
    }

    /// Waits for a request for permission and gives the address to answer it.
    pub async fn asked(&self, run: &str, events: &mut Events) -> (Value, String) {
        let request = events.until("approval_requested").await;
        let address = format!("/v1/runs/{run}/approvals/{}", request["tool_use_id"].as_str().unwrap());
        (request, address)
    }
}

/// A worker that lives and dies on its own.
pub struct WorkerProcess {
    runtime: Option<Runtime>,
    working: JoinHandle<()>,
    closing: CancellationToken,
}

impl WorkerProcess {
    /// Like pulling the plug: nothing gets to say goodbye.
    pub fn kill(self) {
        drop(self);
    }

    /// Like `docker stop`.
    pub async fn stop(mut self) {
        self.closing.cancel();
        timeout(Duration::from_secs(10), &mut self.working).await.expect("it leaves in time").unwrap();
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// The runner starts its own program again to look after each command. Cargo only
/// builds the programs of the package that it tests, so this builds the runner.
fn runner_program() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let mut cargo = Command::new(env!("CARGO"));
        let built = cargo.args(["build", "--quiet", "--package", "astor-runner"]).status().unwrap();
        assert!(built.success());
        Path::new(env!("CARGO_BIN_EXE_astor")).with_file_name("astor-runner")
    })
}

async fn serve_api(parts: &Parts, closing: CancellationToken) -> String {
    let app = Arc::new(parts.app(closing));
    serve(router(app, AllowedHosts::new(["127.0.0.1".to_owned()]))).await
}

pub async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

/// Server-sent events, as a page receives them.
pub struct Events {
    request: Option<reqwest::RequestBuilder>,
    response: Option<reqwest::Response>,
    buffer: String,
}

impl Events {
    /// Connects now, instead of when the first event is asked for.
    pub async fn open(&mut self) {
        if let Some(request) = self.request.take() {
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), 200);
            self.response = Some(response);
        }
    }

    pub async fn next(&mut self) -> Option<Value> {
        self.open().await;
        loop {
            if let Some(end) = self.buffer.find("\n\n") {
                let event: String = self.buffer.drain(..end + 2).collect();
                if let Some(data) = event.lines().find_map(|line| line.strip_prefix("data: ")) {
                    return Some(serde_json::from_str(data).unwrap());
                }
                continue;
            }
            let chunk = timeout(Duration::from_secs(20), self.response.as_mut()?.chunk());
            let chunk = chunk.await.expect("something happens").unwrap()?;
            self.buffer.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    }

    pub async fn until(&mut self, kind: &str) -> Value {
        while let Some(event) = self.next().await {
            if event["type"] == kind {
                return event;
            }
        }
        panic!("it ended without {kind}");
    }

    pub async fn rest(mut self) -> Vec<Value> {
        let mut all = Vec::new();
        while let Some(event) = self.next().await {
            all.push(event);
        }
        all
    }
}

pub fn of_kind<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events.iter().filter(|event| event["type"] == kind).collect()
}

pub fn status(events: &[Value]) -> &str {
    of_kind(events, "done")[0]["status"].as_str().unwrap()
}

pub fn problem(events: &[Value]) -> &str {
    of_kind(events, "done")[0]["error"]["code"].as_str().unwrap()
}

/// Looks again and again until it is there: for what happens on its own time.
pub async fn eventually<T>(mut look: impl AsyncFnMut() -> Option<T>) -> T {
    let looking = async {
        loop {
            if let Some(found) = look().await {
                break found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(20), looking).await.expect("it happens in time")
}
