//! Folders, settings, and how everything is doing.

use std::sync::Arc;

use astor_core::{
    domain::{model::LoadedModel, settings::Settings},
    ports::Models as _,
};
use astor_protocol::FolderListing;
use axum::{Json as Answer, extract::State};
use futures_util::future::OptionFuture;
use serde::{Deserialize, Serialize};

use super::{
    App,
    error::ApiResult,
    extract::{Json, Query},
};
use crate::adapters::Speech;

type Shared = State<Arc<App>>;

#[derive(Serialize)]
#[allow(clippy::struct_excessive_bools, reason = "one for each part")]
pub struct Status {
    ollama: bool,
    runner: bool,
    database: bool,
    speech: bool,
    /// `None` when it is not installed.
    browser: Option<bool>,
    /// The same.
    painter: Option<bool>,
    /// Without one, messages are accepted and nobody answers.
    worker: bool,
    loaded: Vec<LoadedModel>,
    /// RAM that a model could use.
    memory_available: Option<u64>,
}

pub async fn status(State(app): Shared) -> Answer<Status> {
    let speech = OptionFuture::from(app.speech.as_ref().map(Speech::healthy));
    let browser = OptionFuture::from(app.web.as_ref().map(|web| web.is_answering()));
    let painter = OptionFuture::from(app.painter.as_ref().map(|painter| painter.is_answering()));
    let (loaded, runner, worker, speech, browser, painter, memory_available) = tokio::join!(
        app.gateway.loaded(),
        app.workspace.healthy(),
        app.jobs.has_worker(None),
        speech,
        browser,
        painter,
        memory_available()
    );
    Answer(Status {
        ollama: loaded.is_ok(),
        runner,
        database: worker.is_ok(),
        speech: speech.unwrap_or(false),
        browser,
        painter,
        worker: worker.unwrap_or(false),
        loaded: loaded.unwrap_or_default(),
        memory_available,
    })
}

/// Containers see the memory of the whole computer here, which is what we want.
async fn memory_available() -> Option<u64> {
    let info = tokio::fs::read_to_string("/proc/meminfo").await.ok()?;
    let line = info.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok().map(|kb| kb * 1024)
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Folder {
    path: String,
}

pub async fn folders(State(app): Shared, Query(folder): Query<Folder>) -> ApiResult<Answer<FolderListing>> {
    Ok(Answer(app.workspace.folders(&folder.path).await?))
}

#[derive(Deserialize)]
pub struct Files {
    workspace: String,
    #[serde(default)]
    query: String,
}

pub async fn files(State(app): Shared, Query(files): Query<Files>) -> ApiResult<Answer<Vec<String>>> {
    Ok(Answer(app.workspace.suggest(&files.workspace, &files.query).await?))
}

pub async fn settings(State(app): Shared) -> ApiResult<Answer<Settings>> {
    Ok(Answer(app.settings.load().await?))
}

pub async fn save_settings(State(app): Shared, Json(settings): Json<Settings>) -> ApiResult<Answer<Settings>> {
    Ok(Answer(app.service.save_settings(&settings).await?))
}
