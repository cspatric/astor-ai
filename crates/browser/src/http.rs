use std::{sync::Arc, time::Instant};

use astor_protocol::{
    ErrorBody,
    web::{Page, ReadRequest, SearchRequest, SearchResults},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};

use crate::{
    error::{Failure, Kind},
    fetch::Limits,
    reach::Reach,
    read::Reader,
    search::{Engine, tidy},
};

/// A question or an address, and never more than that.
const MAX_BODY_BYTES: usize = 64 * 1024;
const MOST_RESULTS: usize = 30;

pub struct Browser {
    engine: Arc<dyn Engine>,
    reader: Reader,
}

impl Browser {
    pub fn new(engine: Arc<dyn Engine>, reach: Arc<dyn Reach>, limits: Limits) -> reqwest::Result<Self> {
        Ok(Self { engine, reader: Reader::new(reach, limits)? })
    }
}

type Shared = State<Arc<Browser>>;

pub fn router(browser: Arc<Browser>) -> Router {
    Router::new()
        .route("/v1/search", post(search))
        .route("/v1/read", post(read))
        .route("/health", get(|| async { "ok" }))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(browser)
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = match self.kind {
            Kind::Refused => StatusCode::BAD_REQUEST,
            Kind::NotFound => StatusCode::NOT_FOUND,
            Kind::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Kind::NotText => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Kind::Site => StatusCode::BAD_GATEWAY,
            Kind::NoEngine => StatusCode::SERVICE_UNAVAILABLE,
            Kind::TooSlow => StatusCode::GATEWAY_TIMEOUT,
        };
        (status, Json(ErrorBody { error: self.to_string() })).into_response()
    }
}

async fn search(State(browser): Shared, Json(request): Json<SearchRequest>) -> Result<Json<SearchResults>, Failure> {
    if request.query.trim().is_empty() {
        return Err(Failure::refused("Say what to search for."));
    }
    let started = Instant::now();
    let found = browser.engine.search(&request.query, request.language.as_deref()).await;
    // What somebody looks for is not for the log.
    tracing::info!(found = found.as_ref().map_or(0, Vec::len), ms = started.elapsed().as_millis(), "searched");
    Ok(Json(SearchResults { results: tidy(found?, request.limit.min(MOST_RESULTS)) }))
}

async fn read(State(browser): Shared, Json(request): Json<ReadRequest>) -> Result<Json<Page>, Failure> {
    let started = Instant::now();
    let page = browser.reader.read(&request).await;
    let outcome = page.as_ref().map_or_else(|failure| format!("{:?}", failure.kind), |_| "text".into());
    tracing::info!(outcome, ms = started.elapsed().as_millis(), "read");
    page.map(Json)
}
