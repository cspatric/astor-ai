use std::sync::Arc;

use astor_core::ports::WorkspaceError;
use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse as _, Response},
};
use uuid::Uuid;

use super::{App, error::ApiResult, extract::Path, guard};

/// Serves a page the agent made, isolated from this application: the sandbox
/// gives it an origin of its own, with no access to the API.
///
/// The page knows its own address and may give it away, so the address must not
/// be worth much: it shows nothing hidden, and no script can read what it gives.
pub async fn show(
    State(app): State<Arc<App>>,
    Path((token, path)): Path<(Uuid, String)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    const POLICY: &str = "sandbox allow-scripts allow-forms allow-modals allow-popups; \
         default-src 'self' https: data: blob: 'unsafe-inline' 'unsafe-eval'; connect-src https: data: blob:; \
         frame-ancestors 'self'";
    if headers.get("sec-fetch-dest").is_some_and(|dest| dest == "empty") {
        return Err(guard::refused());
    }
    if path.split('/').any(|name| name.starts_with('.')) {
        return Err(WorkspaceError::NotFound(path).into());
    }
    let conversation = app.conversations.by_preview_token(token).await?;
    let bytes = app.workspace.file(&conversation.workspace, &path).await?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(&path)));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // Module scripts and fonts need this inside a sandbox; the token is the secret.
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("null"));
    Ok(response)
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        _ => "text/plain; charset=utf-8",
    }
}
