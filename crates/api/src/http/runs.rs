use std::sync::Arc;

use astor_core::{domain::run::Decision, follow::follow};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse as _, Response, sse::Event},
};
use serde::Deserialize;
use tokio_stream::StreamExt as _;
use uuid::Uuid;

use super::{
    App,
    error::ApiResult,
    events::live,
    extract::{Json, Path, Query},
};

type Shared = State<Arc<App>>;

#[derive(Deserialize)]
pub struct Since {
    #[serde(default)]
    after: i32,
}

/// Every event of a run, from the start or from where the page left off.
pub async fn events(
    State(app): Shared,
    Path(id): Path<Uuid>,
    Query(since): Query<Since>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let resumed = headers.get("last-event-id").and_then(|value| value.to_str().ok()?.parse().ok());
    let after = resumed.unwrap_or(since.after);
    // Before looking, so that nothing falls in between.
    let signals = app.signals.subscribe();
    let page = app.log.read(id, after).await?;
    if page.closed && page.events.is_empty() {
        // Tells the browser not to come back. The messages have the rest.
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let events = follow(app.log.clone(), signals, id, after)
        // The page comes back by itself, and starts from where it was.
        .map_while(move |event| {
            event.inspect_err(|error| tracing::warn!(run = %id, %error, "the page lost its stream")).ok()
        })
        .map(|(position, event)| Event::default().id(position.to_string()).data(event));
    Ok(live(Box::pin(events), &app).into_response())
}

pub async fn cancel(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.service.cancel(id).await?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn decide(
    State(app): Shared,
    Path((id, tool_use_id)): Path<(Uuid, String)>,
    Json(decision): Json<Decision>,
) -> ApiResult<StatusCode> {
    app.service.decide(id, &tool_use_id, &decision).await?;
    Ok(StatusCode::NO_CONTENT)
}
