//! Client for the speech service, which listens and speaks on this computer:
//! what is said near the microphone never leaves it.

use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use astor_core::{
    domain::{Kind, Problem, computer::Card},
    ports::SettingsStore,
};
use bytes::Bytes;
use futures_util::Stream;
use regex::Regex;
use reqwest::{
    RequestBuilder, Response, StatusCode,
    header::{CONTENT_LANGUAGE, HeaderMap},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Endpoint;

/// The header that tells whose voice an answer is in.
pub const VOICE: &str = "voice";

#[derive(Clone)]
pub struct Speech(Endpoint);

#[derive(Deserialize)]
struct Transcription {
    text: String,
}

impl Speech {
    pub fn new(endpoint: Endpoint) -> Self {
        Self(endpoint)
    }

    pub async fn healthy(&self) -> bool {
        let request = self.0.get("/health").timeout(Duration::from_secs(3));
        request.send().await.is_ok_and(|response| response.status().is_success())
    }

    pub async fn transcribe(
        &self,
        wav: Bytes,
        language: Option<&str>,
        transcriber: Option<&str>,
    ) -> Result<String, Problem> {
        let request = self.0.post("/transcriptions").query(&heard_by(language, transcriber)).body(wav);
        let request = request.timeout(Duration::from_mins(5));
        let response = request.send().await.map_err(lost)?;
        if response.status() == StatusCode::BAD_REQUEST {
            return Err(not_audio());
        }
        let heard: Transcription = succeeded(response).await?.json().await.map_err(lost)?;
        Ok(heard.text)
    }

    /// The transcribers, and which one listens in each language when the user
    /// chose this one.
    pub async fn transcribers(&self, chosen: Option<&str>) -> Result<Value, Problem> {
        choices(self.0.get("/transcribers").query(&heard_by(None, chosen))).await
    }

    pub async fn voices(&self) -> Result<Value, Problem> {
        choices(self.0.get("/voices")).await
    }

    /// Sound as it is made: 16-bit samples at 24 kHz. Comes with the headers that
    /// tell who speaks, as another voice does it when the ones asked for cannot,
    /// and in which language.
    pub async fn speak(
        &self,
        text: &str,
        before: &str,
        voices: &[String],
        linger: Duration,
    ) -> Result<(HeaderMap, impl Stream<Item = reqwest::Result<Bytes>> + use<>), Problem> {
        let line = json!({ "input": text, "before": before, "voices": voices });
        let request = self.0.post("/speech").query(&lasting(linger)).json(&line);
        let response = succeeded(request.send().await.map_err(lost)?).await?;
        let mut speaker = response.headers().clone();
        speaker.retain(|name, _| name == VOICE || name == CONTENT_LANGUAGE);
        Ok((speaker, response.bytes_stream()))
    }

    /// Gets the voices chosen their place on the graphics card.
    pub async fn take_place(&self, voices: &[String], linger: Duration) -> Result<(), Problem> {
        let request =
            self.0.post("/place").query(&chosen(voices)).query(&lasting(linger)).timeout(Duration::from_secs(20));
        succeeded(request.send().await.map_err(lost)?).await.map(drop)
    }

    /// What is left on the graphics card, if there is one.
    pub async fn card(&self) -> Option<Card> {
        let asked = self.0.get("/card").timeout(Duration::from_secs(5)).send().await;
        asked.ok()?.error_for_status().ok()?.json().await.ok()
    }

    /// Gives back the memory of what is not being used.
    pub async fn rest(&self) -> Result<(), Problem> {
        let request = self.0.post("/rest").timeout(Duration::from_secs(10));
        succeeded(request.send().await.map_err(lost)?).await.map(drop)
    }

    /// Opens a conversation by voice, with the headers of the page that asked.
    pub async fn listen(
        &self,
        headers: HeaderMap,
        language: Option<&str>,
        transcriber: Option<&str>,
        voices: &[String],
        linger: Duration,
    ) -> Result<Response, Problem> {
        let request = self.0.get("/listen").query(&heard_by(language, transcriber)).query(&chosen(voices));
        request.query(&lasting(linger)).headers(headers).send().await.map_err(lost)
    }
}

async fn choices(request: RequestBuilder) -> Result<Value, Problem> {
    let response = request.timeout(Duration::from_secs(5)).send().await.map_err(lost)?;
    succeeded(response).await?.json().await.map_err(lost)
}

/// The language that is going to be spoken, as in "pt-BR", and who should listen.
/// What does not look like a tag is left out: it says nothing, and is no reason to
/// refuse to listen.
fn heard_by<'a>(language: Option<&'a str>, transcriber: Option<&'a str>) -> [(&'static str, Option<&'a str>); 2] {
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8}){0,5}$").expect("valid pattern"));
    [("language", language.filter(|tag| TAG.is_match(tag))), ("transcriber", transcriber)]
}

fn chosen(voices: &[String]) -> [(&'static str, String); 1] {
    [("voices", voices.join(","))]
}

/// The room of the voice on the graphics card, for whoever is about to fill it.
pub struct Seat {
    pub speech: Speech,
    pub settings: Arc<dyn SettingsStore>,
}

impl Seat {
    /// Gets the voices that the user chose in, before anything else.
    pub async fn take(&self) -> Result<(), Problem> {
        let settings = self.settings.load().await?;
        self.speech.take_place(&settings.voices(), settings.linger()).await
    }
}

/// How many seconds everything stays in memory without being used.
fn lasting(linger: Duration) -> [(&'static str, u64); 1] {
    [("linger", linger.as_secs())]
}

pub fn not_audio() -> Problem {
    Problem::invalid("audio_invalid", "Send a mono 16-bit WAV at 16 kHz.")
}

async fn succeeded(response: Response) -> Result<Response, Problem> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let reason = response.text().await.unwrap_or_default();
    Err(if status.is_client_error() {
        // It says what is wrong with the request, in words for whoever made it.
        Problem::invalid("invalid_request", reason)
    } else {
        Problem::new(Kind::Upstream, "speech_failed", "The speech service could not do this.").because(reason)
    })
}

#[allow(clippy::needless_pass_by_value, reason = "as map_err gives it")]
fn lost(error: reqwest::Error) -> Problem {
    unreachable().because(error)
}

pub fn unreachable() -> Problem {
    Problem::new(Kind::Unavailable, "speech_unreachable", "The speech service is not answering.")
}
