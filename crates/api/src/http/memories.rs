//! What Astor knows about the user, for them to see and correct.

use std::sync::Arc;

use astor_core::domain::memory::{Memory, MemoryKind, MemoryPatch};
use axum::{Json as Answer, extract::State, http::StatusCode};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    App,
    error::ApiResult,
    extract::{Json, Path},
};

type Shared = State<Arc<App>>;

pub async fn list(State(app): Shared) -> ApiResult<Answer<Vec<Memory>>> {
    Ok(Answer(app.memories.list().await?))
}

#[derive(Deserialize)]
pub struct Create {
    text: String,
    kind: MemoryKind,
}

pub async fn create(State(app): Shared, Json(body): Json<Create>) -> ApiResult<(StatusCode, Answer<Memory>)> {
    Ok((StatusCode::CREATED, Answer(app.memory.write(body.kind, &body.text).await?)))
}

pub async fn update(
    State(app): Shared,
    Path(id): Path<Uuid>,
    Json(patch): Json<MemoryPatch>,
) -> ApiResult<Answer<Memory>> {
    Ok(Answer(app.memory.change(id, patch).await?))
}

pub async fn forget(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.memory.forget(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn forget_all(State(app): Shared) -> ApiResult<StatusCode> {
    app.memory.forget_all().await?;
    Ok(StatusCode::NO_CONTENT)
}
