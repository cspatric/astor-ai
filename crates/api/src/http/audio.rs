//! Speech in both directions, done by another service on this computer.

use std::sync::Arc;

use astor_core::{domain::Problem, room};
use axum::{
    Json as Answer,
    body::Body,
    extract::{Multipart, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse as _, Response},
};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    App,
    error::ApiResult,
    extract::{Json, Query},
};
use crate::adapters::{Speech, speech};

type Shared = State<Arc<App>>;

fn service(app: &App) -> ApiResult<&Speech> {
    Ok(app.speech.as_ref().ok_or_else(speech::unreachable)?)
}

pub async fn transcribe(State(app): Shared, mut form: Multipart) -> ApiResult<Answer<Value>> {
    let service = service(&app)?;
    let (mut audio, mut language) = (None, None);
    while let Some(field) = form.next_field().await? {
        match field.name() {
            Some("file") => audio = Some(field.bytes().await?),
            Some("language") => language = Some(field.text().await?),
            _ => {}
        }
    }
    let wav = audio.filter(|bytes| bytes.starts_with(b"RIFF")).ok_or_else(speech::not_audio)?;
    let settings = app.settings.load().await?;
    let text = service.transcribe(wav, language.as_deref(), settings.transcriber.as_deref()).await?;
    Ok(Answer(json!({ "text": text })))
}

/// Who understands speech, and in which languages.
pub async fn transcribers(State(app): Shared) -> ApiResult<Answer<Value>> {
    let settings = app.settings.load().await?;
    Ok(Answer(service(&app)?.transcribers(settings.transcriber.as_deref()).await?))
}

/// The voices that can read answers.
pub async fn voices(State(app): Shared) -> ApiResult<Answer<Value>> {
    Ok(Answer(service(&app)?.voices().await?))
}

#[derive(Deserialize)]
pub struct Speak {
    input: String,
    /// Another voice than the ones in the settings, to try it out.
    voice: Option<String>,
    /// What came before it. A sentence such as "OK." could be in any language,
    /// and then it is in the same one.
    #[serde(default)]
    before: String,
}

/// Text to speech: 16-bit samples at 24 kHz, sent as they are made.
pub async fn speak(State(app): Shared, Json(body): Json<Speak>) -> ApiResult<Response> {
    let settings = app.settings.load().await?;
    let voices = body.voice.map_or_else(|| settings.voices(), |voice| vec![voice]);
    if let Err(problem) = room::make(&*app.gateway, &*app.resources).await {
        tracing::warn!("the voice may find no room on the graphics card: {problem}");
    }
    let (speaker, sound) = service(&app)?.speak(&body.input, &body.before, &voices, settings.linger()).await?;
    Ok((speaker, [(header::CONTENT_TYPE, "audio/pcm")], Body::from_stream(sound)).into_response())
}

#[derive(Deserialize)]
pub struct Listen {
    /// The language that is going to be spoken, as in "pt-BR".
    language: Option<String>,
}

/// A conversation: the microphone goes one way, and what was understood comes
/// back. The two ends speak WebSocket to each other, and this only connects them.
pub async fn listen(State(app): Shared, Query(wanted): Query<Listen>, mut request: Request) -> ApiResult<Response> {
    let settings = app.settings.load().await?;
    let asked = [header::CONNECTION, header::UPGRADE, header::SEC_WEBSOCKET_KEY, header::SEC_WEBSOCKET_VERSION];
    let headers = only(request.headers(), &asked);
    let (language, transcriber) = (wanted.language.as_deref(), settings.transcriber.as_deref());
    let answer = service(&app)?.listen(headers, language, transcriber, &settings.voices(), settings.linger()).await?;
    if answer.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(Problem::invalid("invalid_request", "This address only speaks WebSocket.").into());
    }
    let headers = only(answer.headers(), &[header::CONNECTION, header::UPGRADE, header::SEC_WEBSOCKET_ACCEPT]);
    let page = hyper::upgrade::on(&mut request);
    let closing = app.closing.clone();
    tokio::spawn(async move {
        // The page gets its side only after this function answers.
        if let (Ok(page), Ok(mut service)) = tokio::join!(page, answer.upgrade()) {
            let mut page = TokioIo::new(page);
            // Either end leaving is how every conversation ends.
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut page, &mut service) => {}
                () = closing.cancelled() => {}
            }
        }
    });
    Ok((StatusCode::SWITCHING_PROTOCOLS, headers).into_response())
}

fn only(headers: &HeaderMap, names: &[header::HeaderName]) -> HeaderMap {
    names.iter().filter_map(|name| Some((name.clone(), headers.get(name)?.clone()))).collect()
}
