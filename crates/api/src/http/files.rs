//! What the user sends along with a message, as in the Files API: sent once, and
//! from then on known by its id.

use std::sync::Arc;

use astor_core::domain::{
    Problem,
    file::{File, NewFile},
};
use axum::{
    Json as Answer,
    extract::{Multipart, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse as _, Response},
};
use uuid::Uuid;

use super::{App, error::ApiResult, extract::Path};

type Shared = State<Arc<App>>;

pub async fn upload(State(app): Shared, mut form: Multipart) -> ApiResult<(StatusCode, Answer<File>)> {
    while let Some(field) = form.next_field().await? {
        if field.name() == Some("file") {
            let name = field.file_name().unwrap_or_default().to_owned();
            let file = NewFile::read(&name, field.bytes().await?.into())?;
            return Ok((StatusCode::CREATED, Answer(app.files.keep(file).await?)));
        }
    }
    Err(Problem::invalid("file_missing", "Send the picture in a field called \"file\".").into())
}

pub async fn show(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<Answer<File>> {
    Ok(Answer(app.files.file(id).await?))
}

pub async fn content(State(app): Shared, Path(id): Path<Uuid>) -> ApiResult<Response> {
    let contents = app.files.contents(id).await?;
    let content_type = HeaderValue::from_str(&contents.mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    // A file never changes, and is nobody else's business.
    let headers = [
        (header::CONTENT_TYPE, content_type),
        (header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable")),
        (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
    ];
    Ok((headers, contents.data).into_response())
}
