use std::env;

use anyhow::{Context as _, bail};
use astor_painter::{Engine, router};
use tokio::net::{TcpListener, TcpStream};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let listen = env::var("LISTEN").unwrap_or_else(|_| "127.0.0.1:8793".into());
    match env::args().nth(1).as_deref() {
        None => serve(&listen).await,
        // Accepting a connection is enough: every request is handled on its own.
        Some("health") => {
            TcpStream::connect(listen).await?;
            Ok(())
        }
        Some(_) => bail!("usage: astor-painter [health]"),
    }
}

async fn serve(listen: &str) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let program = env::var_os("SD_CLI").context("SD_CLI is not set: it says where stable-diffusion.cpp is")?;
    let models = env::var_os("MODELS").unwrap_or_else(|| "models/painter".into());
    let app = router(Engine::new(program.into(), models.into()));
    // Whoever finds it ready may ask it to end.
    let shutdown = shutdown();
    let listener = TcpListener::bind(listen).await.with_context(|| format!("cannot listen on {listen}"))?;
    tracing::info!(%listen, "painter ready");
    // A picture takes minutes, so nobody waits for the last one.
    tokio::select! {
        served = axum::serve(listener, app) => Ok(served?),
        () = shutdown => Ok(()),
    }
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
