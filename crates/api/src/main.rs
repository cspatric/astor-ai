//! `astor [all|api|worker]`: both halves in one process, or each in its own, as
//! many as needed. `astor health` asks one of them how it is.

use std::{env, future::IntoFuture as _, net::Ipv4Addr, sync::Arc};

use anyhow::{Context as _, bail};
use astor_api::{
    adapters::{Address, Endpoint},
    config::Config,
    http::{self, AllowedHosts},
    parts::Parts,
    telemetry,
};
use astor_core::jobs::Timing;
use tokio::{net::TcpListener, signal::unix};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    All,
    Api,
    Worker,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let role = match env::args().nth(1).as_deref() {
        None | Some("all") => Role::All,
        Some("api") => Role::Api,
        Some("worker") => Role::Worker,
        Some("health") => return health().await,
        Some(other) => bail!("unknown role \"{other}\": use all, api, worker, or health"),
    };
    let config = Config::from_env()?;
    telemetry::start(config.log_format);
    let closing = CancellationToken::new();
    tokio::spawn(close_on_signal(closing.clone()));

    let name = format!("{} {}", if role == Role::Api { "astor api" } else { astor_store::WORKER }, Uuid::now_v7());
    let parts = Parts::connect(&config, &name).await?;
    let app = Arc::new(parts.app(closing.clone()));
    let router = if role == Role::Worker {
        http::health_router(app)
    } else {
        http::router(app, AllowedHosts::new(config.allowed_hosts))
    };
    let listener =
        TcpListener::bind(config.listen).await.with_context(|| format!("cannot listen on {}", config.listen))?;
    tracing::info!(?role, listen = %config.listen, "ready");

    let serving = axum::serve(listener, router).with_graceful_shutdown(closing.clone().cancelled_owned());
    let working = async {
        if role != Role::Api {
            parts.worker(name, Timing::default()).await?.run(closing.clone()).await;
        }
        anyhow::Ok(())
    };
    tokio::try_join!(async { Ok(serving.into_future().await?) }, working)?;
    parts.close().await;
    tracing::info!("bye");
    Ok(())
}

async fn close_on_signal(closing: CancellationToken) {
    let mut terminate = unix::signal(unix::SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
    closing.cancel();
}

/// Container health check: the image has no shell or curl to do it with.
async fn health() -> anyhow::Result<()> {
    let mut address = Config::from_env()?.listen;
    if address.ip().is_unspecified() {
        address.set_ip(Ipv4Addr::LOCALHOST.into());
    }
    let endpoint = Endpoint::new(&Address::Http(format!("http://{address}")))?;
    endpoint.get("/health/ready").send().await?.error_for_status()?;
    Ok(())
}
