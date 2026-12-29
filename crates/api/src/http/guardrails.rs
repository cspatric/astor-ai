//! What Astor declines, for the user to choose, and what came of it.

use std::sync::Arc;

use astor_core::domain::guardrails::{Category, Event, Group};
use axum::{Json as Answer, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{App, error::ApiResult, extract::Query};

type Shared = State<Arc<App>>;

#[derive(Serialize)]
pub struct Guardrails {
    enabled: bool,
    classifier: Classifier,
    categories: Vec<Choice>,
}

/// The model that judges what is said. Nobody does without it.
#[derive(Serialize)]
struct Classifier {
    installed: bool,
    model: String,
}

#[derive(Serialize)]
struct Choice {
    id: Category,
    group: Group,
    /// Whether it applies, all things considered.
    on: bool,
    permanent: bool,
    standard: &'static str,
}

pub async fn show(State(app): Shared) -> ApiResult<Answer<Guardrails>> {
    let chosen = app.settings.load().await?.guardrails;
    let choice = |category: &Category| Choice {
        id: *category,
        group: category.group(),
        on: chosen.covers(*category),
        permanent: category.is_permanent(),
        standard: category.standard(),
    };
    Ok(Answer(Guardrails {
        enabled: chosen.enabled,
        classifier: Classifier { installed: app.judge.is_installed().await, model: app.judge.name().to_owned() },
        categories: Category::ALL.iter().map(choice).collect(),
    }))
}

const MOST_EVENTS: u32 = 100;

#[derive(Deserialize)]
pub struct Part {
    #[serde(default = "enough_for_a_screen")]
    limit: u32,
    /// The last one of the part before this.
    before: Option<Uuid>,
}

const fn enough_for_a_screen() -> u32 {
    50
}

#[derive(Serialize)]
pub struct Events {
    data: Vec<Event>,
    has_more: bool,
}

/// The latest first.
pub async fn events(State(app): Shared, Query(part): Query<Part>) -> ApiResult<Answer<Events>> {
    let limit = part.limit.clamp(1, MOST_EVENTS);
    let mut data = app.guardrail_log.events(limit + 1, part.before).await?;
    let has_more = data.len() > limit as usize;
    data.truncate(limit as usize);
    Ok(Answer(Events { data, has_more }))
}

pub async fn forget_events(State(app): Shared) -> ApiResult<StatusCode> {
    app.guardrail_log.forget_events().await?;
    Ok(StatusCode::NO_CONTENT)
}
