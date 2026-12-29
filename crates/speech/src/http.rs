//! What the rest of the application can ask from this service.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::Context as _;
use axum::{
    Json, Router,
    body::Body,
    extract::{
        DefaultBodyLimit, Query, Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::{sync::mpsc, task::spawn_blocking, time};
use tokio_stream::{StreamExt as _, wrappers::UnboundedReceiverStream};

use crate::{
    card::Card,
    ears::{self, Ears},
    language::Languages,
    listen::{FRAME, Heard, Listener, Step},
    samples::from_bytes,
    voice::{Choice, Speaker, Voices},
    wav::read_wav,
};

/// About 17 minutes of audio.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const LONGEST_TEXT: usize = 2000;
/// Seconds that the models stay in memory after the last use, until somebody
/// says otherwise.
const LINGER: u64 = 60;
/// The header that tells whose voice an answer is in.
const VOICE: &str = "voice";

pub struct Speech {
    ears: Ears,
    voices: Voices,
    languages: Languages,
    linger: AtomicU64,
}

impl Speech {
    pub fn open(models: &Path, languages: Languages, threads: i32) -> anyhow::Result<Self> {
        let ears = Ears::open(&models.join("ears"), threads)?;
        let voices = Voices::open(&models.join("voices"), languages.clone())?;
        Ok(Self { ears, voices, languages, linger: LINGER.into() })
    }

    /// Gives the memory back to the models that write code, when nobody is talking.
    pub async fn rest(self: Arc<Self>) {
        let mut now_and_then = time::interval(Duration::from_secs(5));
        loop {
            now_and_then.tick().await;
            let linger = Duration::from_secs(self.linger.load(Ordering::Relaxed));
            self.clone().let_go(linger).await;
        }
    }

    async fn let_go(self: Arc<Self>, idle: Duration) {
        let work = spawn_blocking(move || {
            self.ears.rest(idle);
            self.voices.rest(idle);
        });
        if let Err(crash) = work.await {
            tracing::error!("cannot free the memory: {crash}");
        }
    }
}

pub fn router(speech: Arc<Speech>) -> Router {
    Router::new()
        .route("/health", get(|| async { StatusCode::OK }))
        .route("/voices", get(voices))
        .route("/speech", post(speak))
        .route("/transcribers", get(transcribers))
        .route("/transcriptions", post(transcribe))
        .route("/listen", get(listen))
        .route("/card", get(card))
        .route("/place", post(place))
        .route("/rest", post(rest))
        .layer(middleware::from_fn_with_state(speech.clone(), settle))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(no_pages))
        .with_state(speech)
}

/// Any website can send requests to this computer, and browsers mark them with
/// an `Origin`. The API, the only client this service has, never sends one.
async fn no_pages(request: Request, next: Next) -> Response {
    if request.headers().contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

#[derive(Deserialize)]
struct Lasting {
    /// Seconds in memory after the last use, from now on.
    linger: Option<u64>,
}

async fn settle(State(speech): Shared, Query(lasting): Query<Lasting>, request: Request, next: Next) -> Response {
    if let Some(linger) = lasting.linger {
        speech.linger.store(linger, Ordering::Relaxed);
    }
    next.run(request).await
}

type Shared = State<Arc<Speech>>;
type Answer<T> = Result<T, Failure>;

struct Failure(StatusCode, String);

impl Failure {
    fn invalid(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!("{error:#}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}"))
    }
}

impl axum::response::IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

/// What is left on the graphics card, if there is one.
async fn card(State(speech): Shared) -> Answer<Json<Card>> {
    let look = spawn_blocking(move || Card::look(speech.voices.are_on_the_card()));
    match look.await.context("the driver crashed")? {
        Ok(card) => Ok(Json(card)),
        Err(reason) => Err(Failure(StatusCode::NOT_FOUND, format!("there is no graphics card: {reason}"))),
    }
}

/// Models fill whatever is free on the graphics card. This is for whoever is
/// about to load one, so that the voice gets there first.
async fn place(State(speech): Shared, Query(chosen): Query<Chosen>) -> Answer<StatusCode> {
    let work = spawn_blocking(move || speech.voices.take_place(&chosen.voices()));
    work.await.context("the voice engine crashed")??;
    Ok(StatusCode::NO_CONTENT)
}

/// Frees the memory right now, except for what is being used.
async fn rest(State(speech): Shared) -> StatusCode {
    speech.let_go(Duration::ZERO).await;
    StatusCode::NO_CONTENT
}

async fn voices(State(speech): Shared) -> Json<Vec<Choice>> {
    Json(speech.voices.list())
}

#[derive(Deserialize)]
struct SpeakBody {
    input: String,
    /// The voices chosen for each language, in any order.
    #[serde(default)]
    voices: Vec<String>,
    /// What came before, which tells the language when the input does not.
    #[serde(default)]
    before: String,
}

/// Answers with 16-bit samples, at [`crate::voice::RATE`], as they are made.
async fn speak(State(speech): Shared, Json(body): Json<SpeakBody>) -> Answer<Response> {
    if body.input.chars().count() > LONGEST_TEXT {
        return Err(Failure::invalid(format!("Send a text of up to {LONGEST_TEXT} characters.")));
    }
    // Without a limit, because a listener that stops reading must not hold the
    // engine: a text this short is a few megabytes of sound at most.
    let (sender, mut sound) = mpsc::unbounded_channel();
    let player = sender.clone();
    let work = spawn_blocking(move || {
        let play =
            |speaker: &Speaker, piece: &[u8]| player.send(Ok((speaker.clone(), Bytes::copy_from_slice(piece)))).is_ok();
        speech.voices.say(&body.voices, &body.input, &body.before, play)
    });
    tokio::spawn(async move {
        if let Err(error) = work.await.context("the voice engine crashed").flatten() {
            // Nobody is waiting for it if the listener is gone.
            let _ = sender.send(Err(error));
        }
    });
    // Waits for the first sound, so that a failure is an error and not silence.
    let Some(first) = sound.recv().await else { return Ok(().into_response()) };
    let (speaker, first) = first?;
    // A later failure has to break the connection, or half a sentence would seem whole.
    let rest = UnboundedReceiverStream::new(sound).map(|piece| match piece {
        Ok((_, piece)) => Ok(piece),
        Err(error) => {
            tracing::error!("speech was cut short: {error:#}");
            Err(error)
        }
    });
    let sound = tokio_stream::once(Ok(first)).chain(rest);
    let headers = [
        (header::CONTENT_TYPE.as_str(), "audio/pcm"),
        (header::CONTENT_LANGUAGE.as_str(), speaker.language),
        (VOICE, speaker.voice.as_str()),
    ];
    Ok((headers, Body::from_stream(sound)).into_response())
}

/// What is going to be heard, and by whom.
#[derive(Deserialize)]
struct Asked {
    /// Its language, as in "pt-BR", if whoever asks knows it.
    language: Option<String>,
    /// Who should listen, in the languages that more than one transcriber knows.
    transcriber: Option<String>,
}

#[derive(Serialize)]
struct Transcription {
    text: String,
}

/// Who can understand speech, with the one who does in each language.
async fn transcribers(State(speech): Shared, Query(asked): Query<Asked>) -> Json<Vec<ears::Choice>> {
    Json(speech.ears.list(asked.transcriber.as_deref()))
}

async fn transcribe(State(speech): Shared, Query(asked): Query<Asked>, wav: Bytes) -> Answer<Json<Transcription>> {
    let audio = read_wav(&wav).ok_or_else(|| Failure::invalid("Send a mono 16-bit WAV at 16 kHz."))?;
    // As when the microphone is closed right away.
    if audio.is_empty() {
        return Ok(Json(Transcription { text: String::new() }));
    }
    let language = speech.languages.heard_in(asked.language.as_deref());
    let work = spawn_blocking(move || speech.ears.tuned(&language, asked.transcriber.as_deref())?.transcribe(&audio));
    Ok(Json(Transcription { text: work.await.context("the recognizer crashed")?? }))
}

/// Who is going to speak, so that they can get ready.
#[derive(Deserialize)]
struct Chosen {
    /// One or more, with commas between them.
    #[serde(default)]
    voices: String,
}

impl Chosen {
    fn voices(&self) -> Vec<String> {
        self.voices.split(',').map(str::to_owned).collect()
    }
}

/// Receives the microphone as 16-bit samples and reports what is said.
async fn listen(
    State(speech): Shared,
    Query(chosen): Query<Chosen>,
    Query(asked): Query<Asked>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let language = speech.languages.heard_in(asked.language.as_deref());
    upgrade.on_upgrade(async move |mut socket| {
        let voices = speech.clone();
        spawn_blocking(move || {
            if let Err(error) = voices.voices.warm_up(&chosen.voices()) {
                tracing::warn!("cannot warm up the voice: {error:#}");
            }
        });
        // Closing the socket is how the client learns that something went wrong.
        if let Err(error) = converse(&speech, language, asked.transcriber, &mut socket).await {
            tracing::error!("stopped listening: {error:#}");
        }
    })
}

async fn converse(
    speech: &Arc<Speech>,
    language: String,
    transcriber: Option<String>,
    socket: &mut WebSocket,
) -> anyhow::Result<()> {
    let mut listener = Listener::new(speech.languages.links(&language));
    let loading = speech.clone();
    let ear = Arc::new(spawn_blocking(move || loading.ears.tuned(&language, transcriber.as_deref())).await??);
    let mut detector = ear.detector()?;
    let (reader, mut readings) = mpsc::unbounded_channel();
    let mut waiting = Vec::new();
    report(socket, &Heard::Ready).await?;
    loop {
        let steps = tokio::select! {
            message = socket.recv() => match message {
                Some(Ok(Message::Binary(samples))) => {
                    waiting.extend(from_bytes(&samples));
                    let mut steps = Vec::new();
                    while waiting.len() >= FRAME {
                        let frame: Vec<f32> = waiting.drain(..FRAME).collect();
                        let voice = detector.stream_feed(&frame)?.probs.into_iter().fold(0.0, f32::max);
                        steps.extend(listener.hear(&frame, voice));
                    }
                    steps
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return Ok(()),
                Some(Ok(_)) => continue,
            },
            Some(reading) = readings.recv() => {
                let (text, done): (String, Option<bool>) = Result::<_, anyhow::Error>::Ok(reading)??;
                listener.understood(&text, done)
            }
        };
        for step in steps {
            match step {
                Step::Report(heard) => report(socket, &heard).await?,
                Step::Read { audio, paused } => {
                    let (ear, reader) = (ear.clone(), reader.clone());
                    let reading = spawn_blocking(move || {
                        let done = if paused { Some(ear.sounds_done(&audio)?) } else { None };
                        anyhow::Ok((ear.read(&audio)?, done))
                    });
                    tokio::spawn(async move {
                        // Nobody is waiting for it if the client is gone.
                        let _ = reader.send(reading.await.context("the recognizer crashed").flatten());
                    });
                }
            }
        }
    }
}

async fn report(socket: &mut WebSocket, heard: &Heard) -> anyhow::Result<()> {
    Ok(socket.send(Message::Text(serde_json::to_string(heard)?.into())).await?)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use tower::ServiceExt as _;

    use super::*;
    use crate::{
        language::English,
        voice::{Engine, Line},
    };

    /// Plays each word as a piece of sound, until one tells it to fail or to panic.
    struct Script;

    impl Engine for Script {
        fn say(&self, line: &Line<'_>, play: &mut dyn FnMut(&[u8]) -> bool) -> anyhow::Result<()> {
            for word in line.text.split(' ') {
                match word {
                    "fail" => anyhow::bail!("the card is full"),
                    "panic" => panic!("on purpose"),
                    word => anyhow::ensure!(play(word.as_bytes()), "nobody listens"),
                }
                // So that each piece goes out before the next one.
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        }

        fn rest(&self, _: Duration) {}

        fn is_loaded(&self) -> bool {
            true
        }
    }

    fn service() -> Router {
        router(Arc::new(Speech {
            ears: Ears::stub(),
            voices: Voices::stub(Script),
            languages: Languages::new(vec![Arc::new(English)]),
            linger: LINGER.into(),
        }))
    }

    /// The status and the body, or how the connection broke.
    async fn post(path: &str, body: impl Into<Vec<u8>>) -> (u16, std::io::Result<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}{path}", listener.local_addr().unwrap());
        tokio::spawn(async { axum::serve(listener, service()).await });
        let body = body.into();
        let ask = move || {
            let web = ureq::Agent::config_builder().proxy(None).http_status_as_error(false).build().new_agent();
            let answer = web.post(address).content_type("application/json").send(body).unwrap();
            let (status, mut heard) = (answer.status().as_u16(), String::new());
            let read = answer.into_body().into_reader().read_to_string(&mut heard);
            (status, read.map(|_| heard))
        };
        spawn_blocking(ask).await.unwrap()
    }

    async fn say(text: &str) -> (u16, std::io::Result<String>) {
        post("/speech", serde_json::json!({ "input": text }).to_string()).await
    }

    #[tokio::test]
    async fn web_pages_are_turned_away() {
        let routes = service();
        let ask = async |method: &str, path: &str, origin: Option<&str>| {
            let mut request = Request::builder().method(method).uri(path);
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            routes.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap().status().as_u16()
        };
        for (method, path) in [("GET", "/voices"), ("GET", "/listen"), ("POST", "/rest"), ("POST", "/speech")] {
            assert_eq!(ask(method, path, Some("https://evil.example")).await, 403, "{path}");
        }
        assert_eq!(ask("GET", "/voices", None).await, 200);
        assert_eq!(ask("POST", "/rest", None).await, 204);
    }

    #[tokio::test]
    async fn the_transcribers_say_in_which_languages_they_listen() {
        let ask = async |path: &str| {
            let request = Request::builder().uri(path).body(Body::empty()).unwrap();
            let body = service().oneshot(request).await.unwrap().into_body();
            let body = axum::body::to_bytes(body, 4096).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        };
        let [by_itself, chosen] = [ask("/transcribers").await, ask("/transcribers?transcriber=qwen").await];
        assert_eq!((&by_itself[1]["id"], &by_itself[1]["name"]), (&"qwen".into(), &"Qwen3-ASR".into()));
        assert_ne!(by_itself[1]["listens_in"], by_itself[1]["languages"]);
        assert_eq!(chosen[1]["listens_in"], chosen[1]["languages"]);
    }

    #[tokio::test]
    async fn speech_that_was_cut_short_does_not_look_whole() {
        assert_eq!(say("one two").await.1.unwrap(), "onetwo");
        for text in ["one two fail", "one panic"] {
            let (status, heard) = say(text).await;
            assert!(status == 200 && heard.is_err(), "{text}: {heard:?}");
        }
    }

    #[tokio::test]
    async fn a_failure_before_any_sound_says_why() {
        for (text, reason) in [("fail", "the card is full"), ("panic", "the voice engine crashed")] {
            let (status, heard) = say(text).await;
            assert!(status == 500 && heard.unwrap().starts_with(reason), "{text}");
        }
    }

    #[tokio::test]
    async fn a_text_has_a_limit() {
        let (status, reason) = say(&"a".repeat(2001)).await;
        assert_eq!((status, reason.unwrap().as_str()), (400, "Send a text of up to 2000 characters."));
    }

    #[tokio::test]
    async fn silence_is_not_a_failure() {
        let (status, heard) = say("#").await;
        assert_eq!((status, heard.unwrap().as_str()), (200, ""));

        let mut wav = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data".to_vec();
        wav.extend([0; 4]);
        // Neither is a language that makes no sense.
        for query in ["", "?language=pt-BR", "?language=", "?language=%00%FF%0A"] {
            let (status, heard) = post(&format!("/transcriptions{query}"), wav.clone()).await;
            assert_eq!((status, heard.unwrap().as_str()), (200, r#"{"text":""}"#), "{query}");
        }
    }
}
