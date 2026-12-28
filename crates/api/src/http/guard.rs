//! This API can run commands on the user's computer, and any website they open
//! can send requests to localhost. These checks refuse what comes from the pages
//! of other addresses. Programs that are not browsers get through.

use std::sync::Arc;

use astor_core::domain::{Kind, Problem};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderName, header},
    middleware::Next,
    response::{IntoResponse as _, Response},
};

use super::error::ApiError;

#[derive(Clone)]
pub struct AllowedHosts(Arc<[String]>);

impl AllowedHosts {
    pub fn new(names: impl IntoIterator<Item = String>) -> Self {
        Self(names.into_iter().map(|name| name.trim().to_lowercase()).filter(|name| !name.is_empty()).collect())
    }

    fn know(&self, headers: &HeaderMap) -> bool {
        text(headers, header::HOST).is_some_and(|host| self.0.iter().any(|name| name == without_port(host)))
    }
}

/// Whether it comes from a page of this same address, or from no page at all.
fn is_same_origin(headers: &HeaderMap) -> bool {
    // Browsers always send Origin with requests that change something.
    let same = text(headers, header::ORIGIN).is_none_or(|origin| {
        let host = text(headers, header::HOST).unwrap_or_default();
        origin.split_once("://").is_some_and(|(_, authority)| authority.eq_ignore_ascii_case(host))
    });
    same && text(headers, HeaderName::from_static("sec-fetch-site")) != Some("cross-site")
}

fn text(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

fn without_port(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) && !port.is_empty() => name,
        _ => host,
    }
}

/// Against DNS rebinding: a name that is not ours belongs to another site, even
/// if it leads here.
pub async fn known_host(State(hosts): State<AllowedHosts>, request: Request, next: Next) -> Response {
    if hosts.know(request.headers()) { next.run(request).await } else { refused().into_response() }
}

pub async fn same_origin(request: Request, next: Next) -> Response {
    if is_same_origin(request.headers()) { next.run(request).await } else { refused().into_response() }
}

pub fn refused() -> ApiError {
    let message = "This API does not answer other websites, or names that are not in ALLOWED_HOSTS.";
    ApiError(Problem::new(Kind::Forbidden, "origin_refused", message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(pairs: &[(&'static str, &str)]) -> bool {
        let hosts = AllowedHosts::new(["localhost", "127.0.0.1", "[::1]"].map(str::to_owned));
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(*name, value.parse().unwrap());
        }
        hosts.know(&headers) && is_same_origin(&headers)
    }

    #[test]
    fn pages_of_other_addresses_are_refused() {
        assert!(accepts(&[("host", "localhost:3000")]));
        assert!(accepts(&[("host", "[::1]:3000")]));
        assert!(accepts(&[("host", "localhost:3000"), ("origin", "http://localhost:3000")]));
        assert!(!accepts(&[("host", "localhost:3000"), ("origin", "https://evil.example")]));
        assert!(!accepts(&[("host", "localhost:3000"), ("origin", "http://localhost:8080")]));
        assert!(!accepts(&[("host", "localhost:3000"), ("origin", "null")]));
        assert!(!accepts(&[("host", "localhost:3000"), ("sec-fetch-site", "cross-site")]));
        assert!(!accepts(&[("host", "evil.example:3000")]));
        assert!(!accepts(&[]));
    }
}
