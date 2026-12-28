//! Client for the speech service, which listens and speaks on this computer:
//! what is said near the microphone never leaves it.

use std::time::Duration;

use astor_core::domain::{Kind, Problem};
use bytes::Bytes;
use futures_util::Stream;
use reqwest::{
    Response, StatusCode,
    header::{HeaderMap, HeaderValue},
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

    pub async fn transcribe(&self, wav: Bytes) -> Result<String, Problem> {
        let request = self.0.post("/transcriptions").body(wav).timeout(Duration::from_mins(5));
        let response = request.send().await.map_err(lost)?;
        if response.status() == StatusCode::BAD_REQUEST {
            return Err(not_audio());
        }
        let heard: Transcription = succeeded(response).await?.json().await.map_err(lost)?;
        Ok(heard.text)
    }

    pub async fn voices(&self) -> Result<Value, Problem> {
        let response = self.0.get("/voices").timeout(Duration::from_secs(5)).send().await.map_err(lost)?;
        succeeded(response).await?.json().await.map_err(lost)
    }

    /// Sound as it is made: 16-bit samples at 24 kHz. Comes with the name of who
    /// speaks, as another voice does it when the one asked for cannot.
    pub async fn speak(
        &self,
        text: &str,
        voice: &str,
        linger: Duration,
    ) -> Result<(Option<HeaderValue>, impl Stream<Item = reqwest::Result<Bytes>> + use<>), Problem> {
        let request = self.0.post("/speech").query(&lasting(linger)).json(&json!({ "input": text, "voice": voice }));
        let response = succeeded(request.send().await.map_err(lost)?).await?;
        Ok((response.headers().get(VOICE).cloned(), response.bytes_stream()))
    }

    /// Gets the voice its place on the graphics card.
    pub async fn take_place(&self, linger: Duration) -> Result<(), Problem> {
        let request = self.0.post("/place").query(&lasting(linger)).timeout(Duration::from_secs(20));
        succeeded(request.send().await.map_err(lost)?).await.map(drop)
    }

    /// Gives back the memory of what is not being used.
    pub async fn rest(&self) -> Result<(), Problem> {
        let request = self.0.post("/rest").timeout(Duration::from_secs(10));
        succeeded(request.send().await.map_err(lost)?).await.map(drop)
    }

    /// Opens a conversation by voice, with the headers of the page that asked.
    pub async fn listen(&self, headers: HeaderMap, voice: &str, linger: Duration) -> Result<Response, Problem> {
        self.0
            .get("/listen")
            .query(&[("voice", voice)])
            .query(&lasting(linger))
            .headers(headers)
            .send()
            .await
            .map_err(lost)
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
