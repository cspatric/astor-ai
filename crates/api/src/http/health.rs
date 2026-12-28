//! For whoever keeps the processes running: whether this one works, whether it
//! is ready, and how the queue is doing.

use std::{fmt::Write as _, sync::Arc};

use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};

use super::{App, error::ApiResult};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        // Restarting does not bring a database back, so this does not ask it.
        .route("/health/live", get(|| async { "ok" }))
        .route("/health/ready", get(ready))
        .route("/metrics", get(metrics))
}

async fn ready(State(app): State<Arc<App>>) -> StatusCode {
    if app.health.is_answering().await { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }
}

/// In the text format of Prometheus.
async fn metrics(State(app): State<Arc<App>>) -> ApiResult<impl IntoResponse> {
    let stats = app.jobs.stats().await?;
    let mut out = String::from("# HELP astor_jobs Jobs in the queue.\n# TYPE astor_jobs gauge\n");
    for (state, count) in [("waiting", stats.waiting), ("running", stats.running), ("dead", stats.dead)] {
        let _ = writeln!(out, "astor_jobs{{state=\"{state}\"}} {count}");
    }
    let _ = write!(
        out,
        "# HELP astor_oldest_job_seconds How long the oldest ready job has waited for a worker.\n\
         # TYPE astor_oldest_job_seconds gauge\nastor_oldest_job_seconds {}\n",
        stats.oldest_waiting_seconds
    );
    Ok(([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], out))
}
