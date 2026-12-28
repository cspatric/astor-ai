use std::sync::Arc;

use astor_core::domain::{
    change::{Change, ListedChange},
    diff::{self, Diff},
};
use axum::{Json as Answer, extract::State};
use serde::Serialize;
use uuid::Uuid;

use super::{App, error::ApiResult, extract::Path};

type Shared = State<Arc<App>>;

#[derive(Serialize)]
pub struct Detail {
    #[serde(flatten)]
    listed: ListedChange,
    diff: Diff,
}

impl From<Change> for Detail {
    fn from(Change { listed, file, .. }: Change) -> Self {
        Self { listed, diff: diff::between(file.before.as_deref(), file.after.as_deref()) }
    }
}

pub async fn list(State(app): Shared, Path(conversation): Path<Uuid>) -> ApiResult<Answer<Vec<ListedChange>>> {
    let (_, changes) = tokio::try_join!(app.conversations.get(conversation), app.changes.list(conversation))?;
    Ok(Answer(changes))
}

pub async fn show(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<Answer<Detail>> {
    Ok(Answer(app.changes.get(id).await?.into()))
}

pub async fn revert(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<Answer<Detail>> {
    Ok(Answer(app.service.revert(id).await?.into()))
}
