use std::{env, sync::Arc};

use anyhow::{Context as _, bail};
use astor_browser::{Browser, Internet, Limits, Searxng, router};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let listen = env::var("LISTEN").unwrap_or_else(|_| "127.0.0.1:8792".into());
    match env::args().nth(1).as_deref() {
        None => serve(&listen).await,
        Some("health") => check_health(&listen).await,
        Some(_) => bail!("usage: astor-browser [health]"),
    }
}

/// Accepting a connection is enough: every request is handled on its own.
async fn check_health(listen: &str) -> anyhow::Result<()> {
    match listen.strip_prefix("unix:") {
        Some(path) => drop(UnixStream::connect(path).await?),
        None => drop(TcpStream::connect(listen).await?),
    }
    Ok(())
}

async fn serve(listen: &str) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let searxng = env::var("SEARXNG_URL").context("SEARXNG_URL is not set")?;
    let engine = Searxng::new(&searxng).with_context(|| format!("SEARXNG_URL cannot be {searxng}"))?;
    let app = router(Arc::new(Browser::new(Arc::new(engine), Arc::new(Internet), Limits::default())?));
    // Whoever finds it ready may ask it to end.
    let shutdown = shutdown();
    if let Some(path) = listen.strip_prefix("unix:") {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).with_context(|| format!("cannot listen on {path}"))?;
        tracing::info!(%listen, "browser ready");
        axum::serve(listener, app).with_graceful_shutdown(shutdown).await?;
    } else {
        let listener = TcpListener::bind(listen).await.with_context(|| format!("cannot listen on {listen}"))?;
        tracing::info!(%listen, "browser ready");
        axum::serve(listener, app).with_graceful_shutdown(shutdown).await?;
    }
    Ok(())
}

/// Listens from the moment that it is called, not only once somebody waits for it.
fn shutdown() -> impl Future<Output = ()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).expect("SIGINT handler");
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
    async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    }
}
