//! The models, in the form that the Messages API gives them and with more to
//! choose by, who serves them, and what they can use.

use std::sync::Arc;

use astor_core::{
    domain::{
        model::Model,
        prompt::Tool,
        routing::{Skill, who_does},
        settings::Settings,
        tools::Access,
    },
    gateway::ProviderStatus,
    ports::Models as _,
};
use axum::{Json as Answer, extract::State, http::StatusCode};
use futures_util::future::OptionFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    App,
    error::ApiResult,
    extract::{Json, Path},
};
use crate::adapters::Speech;

type Shared = State<Arc<App>>;

#[derive(Serialize)]
pub struct Info {
    r#type: &'static str,
    /// The window in use, which the user can change.
    max_input_tokens: u32,
    /// The API expects these, and nobody here knows them.
    created_at: &'static str,
    lifecycle: &'static str,
    deprecated_at: Value,
    retires_at: Value,
    line: Value,
    capabilities: Value,
    /// What it is asked to do when Astor chooses, if there is memory for it.
    roles: Vec<Skill>,
    #[serde(flatten)]
    model: Model,
}

impl Info {
    fn new(model: Model, installed: &[Model], settings: &Settings) -> Self {
        let does = |skill: &Skill| who_does(*skill, &settings.roles, installed).as_ref() == Some(&model.id);
        let roles = Skill::ALL.iter().copied().filter(does).collect();
        let model = settings.apply_to(model);
        Self {
            r#type: "model",
            max_input_tokens: model.context_window,
            created_at: "1970-01-01T00:00:00Z",
            lifecycle: "active",
            deprecated_at: Value::Null,
            retires_at: Value::Null,
            line: Value::Null,
            capabilities: Value::Null,
            roles,
            model,
        }
    }
}

/// All of them at once, in the form of a page.
#[derive(Serialize)]
pub struct Page {
    data: Vec<Info>,
    has_more: bool,
    first_id: Option<String>,
    last_id: Option<String>,
}

pub async fn list(State(app): Shared) -> ApiResult<Answer<Page>> {
    let (settings, models) = (app.settings.load().await?, app.gateway.installed().await?);
    let id = |model: Option<&Model>| model.map(|model| model.id.clone());
    let (first_id, last_id) = (id(models.first()), id(models.last()));
    let data = models.iter().map(|model| Info::new(model.clone(), &models, &settings)).collect();
    Ok(Answer(Page { data, has_more: false, first_id, last_id }))
}

pub async fn show(State(app): Shared, Path(id): Path<String>) -> ApiResult<Answer<Info>> {
    let model = app.gateway.find(&id).await?;
    let (settings, installed) = (app.settings.load().await?, app.gateway.installed().await?);
    Ok(Answer(Info::new(model, &installed, &settings)))
}

#[derive(Serialize)]
pub struct List<T> {
    data: Vec<T>,
}

pub async fn providers(State(app): Shared) -> Answer<List<ProviderStatus>> {
    Answer(List { data: app.gateway.status().await })
}

#[derive(Serialize)]
pub struct Offered {
    #[serde(flatten)]
    tool: Tool,
    /// The most that it can do, which decides when Astor has to ask.
    access: Access,
}

pub async fn tools(State(app): Shared) -> Answer<List<Offered>> {
    let offered = |(tool, access): (&Tool, Access)| Offered { tool: tool.clone(), access };
    Answer(List { data: app.tools.iter().map(offered).collect() })
}

#[derive(Deserialize)]
pub struct Unload {
    model: String,
}

/// Frees the graphics card, which the voice may be using as well.
pub async fn unload(State(app): Shared, Json(body): Json<Unload>) -> ApiResult<StatusCode> {
    // Still reading, the model would stay until the end.
    app.service.cool_down(None).await?;
    let voice = OptionFuture::from(app.speech.as_ref().map(Speech::rest));
    let (model, voice) = tokio::join!(app.gateway.unload(&body.model), voice);
    if let Some(Err(problem)) = voice {
        tracing::warn!("cannot free the memory of the voice: {problem}");
    }
    model?;
    Ok(StatusCode::NO_CONTENT)
}
