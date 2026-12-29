//! What the agent made, as its user will see it.

use std::sync::Arc;

use astor_core::ports::WorkspaceError;
use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, header},
    response::{Html, IntoResponse as _, Response},
};
use serde::Deserialize;
use uuid::Uuid;

use super::{
    App,
    error::ApiResult,
    extract::{Path, Query},
    guard,
};

/// Isolated from this application: the sandbox gives a page an origin of its
/// own, with no access to the API.
const POLICY: &str = "sandbox allow-scripts allow-forms allow-modals allow-popups; \
     default-src 'self' https: data: blob: 'unsafe-inline' 'unsafe-eval'; connect-src https: data: blob:; \
     frame-ancestors 'self'";

/// For the pages that are shown beside their conversation. In a function of
/// their own, because a page may have the same names.
const COMPANION: &str = include_str!("preview/companion.js");
const STAGE: &str = include_str!("preview/stage.js");

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Shown {
    /// Beside its conversation, and not in a tab of its own.
    beside: bool,
}

/// Serves a page that the agent made.
///
/// The page knows its own address and may give it away, so the address must not
/// be worth much: it shows nothing hidden, and no script can read what it gives.
pub async fn show(
    State(app): State<Arc<App>>,
    Path((token, path)): Path<(Uuid, String)>,
    Query(shown): Query<Shown>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if headers.get("sec-fetch-dest").is_some_and(|dest| dest == "empty") {
        return Err(guard::refused());
    }
    if path.split('/').any(|name| name.starts_with('.')) {
        return Err(WorkspaceError::NotFound(path).into());
    }
    let conversation = app.conversations.by_preview_token(token).await?;
    let mut bytes = app.workspace.file(&conversation.workspace, &path).await?;
    let content_type = content_type(&path);
    if shown.beside && content_type.starts_with("text/html") {
        bytes = accompanied(&bytes);
    }
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // Module scripts and fonts need this inside a sandbox; the token is the secret.
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("null"));
    Ok(response)
}

/// An empty page as isolated as the others, for what is not in a file yet.
pub async fn stage() -> Response {
    let page = format!("<!doctype html><meta charset=\"utf-8\"><script>(() => {{{COMPANION}{STAGE}}})()</script>");
    ([(header::CONTENT_SECURITY_POLICY, POLICY), (header::CACHE_CONTROL, "no-cache")], Html(page)).into_response()
}

/// Puts the companion before any script of the page. What declares the kind of
/// document stays first, because without it a browser draws by older rules.
fn accompanied(page: &[u8]) -> Vec<u8> {
    let start = page.trim_ascii_start();
    let declared = start.get(..9).is_some_and(|start| start.eq_ignore_ascii_case(b"<!doctype"));
    let at = match page.iter().position(|byte| *byte == b'>') {
        Some(end) if declared => end + 1,
        _ => 0,
    };
    let lines = COMPANION.matches('\n').count();
    let script = format!(
        "<script>(() => {{{COMPANION}accompany({{ lines: {lines} }})}})();document.currentScript.remove()</script>"
    );
    [&page[..at], script.as_bytes(), &page[at..]].concat()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_companion_comes_before_the_page_and_after_its_declaration() {
        let with = |page: &str| String::from_utf8(accompanied(page.as_bytes())).unwrap();
        assert!(with("\n<!DOCTYPE html>\n<html>").starts_with("\n<!DOCTYPE html><script>"));
        assert!(with("\n<!DOCTYPE html>\n<html>").ends_with("</script>\n<html>"));
        assert!(with("<h1>Hi</h1>").starts_with("<script>"));
        assert!(with("<h1>Hi</h1>").ends_with("</script><h1>Hi</h1>"));
        assert!(with("").ends_with("</script>"));
    }

    #[test]
    fn the_companion_knows_how_many_lines_it_adds() {
        let page = String::from_utf8(accompanied(b"<!doctype html><script>oops()</script>")).unwrap();
        let before = page.split("<script>oops()").next().unwrap();
        assert!(before.contains(&format!("accompany({{ lines: {} }})", before.lines().count() - 1)), "{before}");
    }
}
