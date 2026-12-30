use std::{env, path::Path, sync::Arc};

use anyhow::{Context as _, bail};
use tokio::net::{TcpListener, TcpStream};
use tracing_subscriber::EnvFilter;

use crate::{
    http::{Speech, router},
    language::Languages,
};

/// Enough to answer without a noticeable wait, and few enough to leave room for
/// the model, which is writing the rest of the answer at the same time.
const THREADS: u8 = 4;

/// The whole program, in the languages given. It reads `LISTEN`, the address to
/// answer at, and `MODELS`, the folder with the models.
pub fn run(languages: Languages) -> anyhow::Result<()> {
    // Before anything else is running, because this changes the environment.
    xn::set_num_threads(THREADS.into());
    tokio::runtime::Runtime::new()?.block_on(serve(languages))
}

async fn serve(languages: Languages) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,ptts=warn".into()))
        .init();

    let listen = env::var("LISTEN").unwrap_or_else(|_| "127.0.0.1:8791".into());
    let args: Vec<String> = env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {}
        // Accepting a connection is enough: every request is handled on its own.
        ["health"] => {
            TcpStream::connect(listen.replace("0.0.0.0", "127.0.0.1")).await?;
            return Ok(());
        }
        _ => bail!("usage: astor-speech [health]"),
    }

    let models = env::var("MODELS").context("MODELS is not set")?;
    let speech = Arc::new(Speech::open(Path::new(&models), languages, THREADS.into())?);
    tokio::spawn(speech.clone().rest());

    // Whoever finds it ready may ask it to end.
    let shutdown = shutdown();
    let listener = TcpListener::bind(&listen).await.with_context(|| format!("cannot listen on {listen}"))?;
    tracing::info!(%listen, "speech ready");
    // No graceful shutdown: an open microphone would hold it.
    tokio::select! {
        served = axum::serve(listener, router(speech)) => Ok(served?),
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
