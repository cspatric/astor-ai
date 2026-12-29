use std::{sync::Arc, time::Duration};

use astor_protocol::{
    CommandRequest, ErrorBody, FolderListing, LONGEST_COMMAND_SECONDS, RevertRequest, ToolOutcome, ToolRequest,
    WorkspaceSummary,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::StreamExt as _;
use serde::Deserialize;
use subtle::ConstantTimeEq as _;
use tokio_stream::wrappers::ReceiverStream;

use crate::{
    error::ToolError,
    paths::{Root, Workspace},
    text::read_start,
    tools::{self, Mode, command::Commands},
};

const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

pub struct Runner {
    pub root: Root,
    pub token: String,
    pub commands: Commands,
}

type Shared = State<Arc<Runner>>;

pub fn router(runner: Arc<Runner>) -> Router {
    Router::new()
        .route("/v1/tools/call", post(call))
        .route("/v1/tools/preview", post(preview))
        .route("/v1/changes/revert", post(revert))
        .route("/v1/commands", post(command))
        .route("/v1/folders", get(folders))
        .route("/v1/summary", get(summary))
        .route("/v1/suggest", get(suggest))
        .route("/v1/file", get(file))
        .layer(middleware::from_fn_with_state(runner.clone(), authorize))
        .route("/health", get(|| async { "ok" }))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(runner)
}

async fn authorize(State(runner): Shared, headers: HeaderMap, request: Request, next: Next) -> Response {
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    if bool::from(given.as_bytes().ct_eq(runner.token.as_bytes())) {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

struct Failure(StatusCode, String);

impl From<ToolError> for Failure {
    fn from(error: ToolError) -> Self {
        Self(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
    }
}

/// The folder itself is the problem, not what was asked inside it.
fn open(runner: &Runner, workspace: &str) -> Result<Workspace, Failure> {
    runner.root.workspace(workspace).map_err(|error| Failure(StatusCode::GONE, error.to_string()))
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(ErrorBody { error: self.1 })).into_response()
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Failure(StatusCode::INTERNAL_SERVER_ERROR, "The tool crashed.".into()))
}

async fn call(State(runner): Shared, Json(request): Json<ToolRequest>) -> Result<Json<ToolOutcome>, Failure> {
    run_tool(runner, request, Mode::Apply).await
}

async fn preview(State(runner): Shared, Json(request): Json<ToolRequest>) -> Result<Json<ToolOutcome>, Failure> {
    run_tool(runner, request, Mode::Preview).await
}

async fn run_tool(runner: Arc<Runner>, request: ToolRequest, mode: Mode) -> Result<Json<ToolOutcome>, Failure> {
    blocking(move || {
        let ws = open(&runner, &request.workspace)?.hiding_secrets(request.hide_secrets);
        Ok(Json(tools::call(&ws, &request, mode)))
    })
    .await?
}

async fn revert(State(runner): Shared, Json(request): Json<RevertRequest>) -> Result<Json<ToolOutcome>, Failure> {
    blocking(move || {
        let ws = open(&runner, &request.workspace)?;
        Ok(Json(tools::revert(&ws, &request.change)))
    })
    .await?
}

async fn command(State(runner): Shared, Json(request): Json<CommandRequest>) -> Result<Response, Failure> {
    let folder = runner.clone();
    let ws = blocking(move || open(&folder, &request.workspace)).await??;
    let limit = Duration::from_secs(request.timeout_seconds.clamp(1, LONGEST_COMMAND_SECONDS));
    let events = runner.commands.start(&ws, &request.command, limit).await.map_err(ToolError::from)?;
    let lines = ReceiverStream::new(events).map(|event| {
        serde_json::to_vec(&event).map(|mut line| {
            line.push(b'\n');
            line
        })
    });
    Ok(([(header::CONTENT_TYPE, "application/x-ndjson")], Body::from_stream(lines)).into_response())
}

#[derive(Deserialize)]
struct PathQuery {
    #[serde(default)]
    path: String,
}

#[derive(Deserialize)]
struct WorkspaceQuery {
    #[serde(default)]
    workspace: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    path: String,
}

async fn folders(State(runner): Shared, Query(q): Query<PathQuery>) -> Result<Json<FolderListing>, Failure> {
    blocking(move || {
        open(&runner, &q.path)?;
        Ok(Json(tools::folders(&runner.root, &q.path)?))
    })
    .await?
}

async fn summary(State(runner): Shared, Query(q): Query<WorkspaceQuery>) -> Result<Json<WorkspaceSummary>, Failure> {
    blocking(move || Ok(Json(tools::summary(&open(&runner, &q.workspace)?)))).await?
}

async fn suggest(State(runner): Shared, Query(q): Query<WorkspaceQuery>) -> Result<Json<Vec<String>>, Failure> {
    blocking(move || Ok(Json(tools::suggest(&open(&runner, &q.workspace)?, &q.query, 12)))).await?
}

async fn file(State(runner): Shared, Query(q): Query<WorkspaceQuery>) -> Result<Response, Failure> {
    blocking(move || {
        let path = open(&runner, &q.workspace)?.resolve(&q.path)?;
        let missing = || Failure(StatusCode::NOT_FOUND, format!("{} does not exist.", q.path));
        if !path.is_file() {
            return Err(missing());
        }
        let bytes = read_start(&path, MAX_FILE_BYTES + 1).map_err(ToolError::from)?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(Failure(StatusCode::PAYLOAD_TOO_LARGE, "The file is too large to open here.".into()));
        }
        Ok(bytes.into_response())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use http_body_util::BodyExt as _;
    use serde_json::Value;
    use tower::ServiceExt as _;

    fn app() -> (tempfile::TempDir, Router) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("project")).unwrap();
        std::fs::write(tmp.path().join("project/a.txt"), "café").unwrap();
        std::fs::write(tmp.path().join("project/package.json"), "{}").unwrap();
        // No command is run here: these tests do not have the program that it needs.
        let runner =
            Runner { root: Root::new(tmp.path()).unwrap(), token: "secret".into(), commands: Commands::new("") };
        (tmp, router(Arc::new(runner)))
    }

    async fn send(app: &Router, method: &str, uri: &str, token: &str, body: Value) -> (StatusCode, String) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(if body.is_null() { String::new() } else { body.to_string() }))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn requires_the_token() {
        let (_tmp, app) = app();
        assert_eq!(send(&app, "GET", "/v1/folders", "wrong", Value::Null).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(send(&app, "GET", "/v1/folders", "secret", Value::Null).await.0, StatusCode::OK);
        assert_eq!(send(&app, "GET", "/health", "", Value::Null).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn lists_folders_and_marks_projects() {
        let (_tmp, app) = app();
        let (_, body) = send(&app, "GET", "/v1/folders", "secret", Value::Null).await;
        let listing: FolderListing = serde_json::from_str(&body).unwrap();
        assert_eq!(listing.parent, None);
        assert_eq!((listing.folders[0].name.as_str(), listing.folders[0].is_project), ("project", true));
    }

    #[tokio::test]
    async fn serves_files_only_from_the_workspace() {
        let (tmp, app) = app();
        std::fs::write(tmp.path().join("outside.txt"), "x").unwrap();
        let ok = send(&app, "GET", "/v1/file?workspace=project&path=a.txt", "secret", Value::Null).await;
        assert_eq!(ok, (StatusCode::OK, "café".into()));
        let escape = send(&app, "GET", "/v1/file?workspace=project&path=../outside.txt", "secret", Value::Null).await;
        assert_eq!(escape.0, StatusCode::UNPROCESSABLE_ENTITY);
        let missing = send(&app, "GET", "/v1/file?workspace=project&path=b.txt", "secret", Value::Null).await;
        assert_eq!(missing.0, StatusCode::NOT_FOUND);
    }
}
