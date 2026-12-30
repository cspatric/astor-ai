use std::{env, path::Path, process::ExitCode, sync::Arc, thread, time::Duration};

use anyhow::{Context as _, bail};
use astor_runner::{Commands, Root, Runner, SUPERVISE, router, supervise};
use nix::sys::prctl;
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tracing_subscriber::EnvFilter;

/// How long a tool that hangs, on a network disk for example, can hold the exit.
const MAX_FAREWELL: Duration = Duration::from_secs(8);

fn main() -> anyhow::Result<ExitCode> {
    // Commands run as the same user, who could read the token in /proc/PID/environ.
    prctl::set_dumpable(false)?;
    match env::args().nth(1).as_deref() {
        Some(SUPERVISE) => return supervise(),
        Some("health") => check_health()?,
        _ => serve()?,
    }
    Ok(ExitCode::SUCCESS)
}

fn listen_address() -> String {
    env::var("LISTEN").unwrap_or_else(|_| "127.0.0.1:8790".into())
}

/// Accepting a connection is enough: every request is handled on its own.
#[tokio::main(flavor = "current_thread")]
async fn check_health() -> anyhow::Result<()> {
    let listen = listen_address();
    match listen.strip_prefix("unix:") {
        Some(path) => drop(UnixStream::connect(path).await?),
        None => drop(TcpStream::connect(&listen).await?),
    }
    Ok(())
}

#[tokio::main]
async fn serve() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let listen = listen_address();
    let root = env::var("WORKSPACE_ROOT").context("WORKSPACE_ROOT is not set")?;
    let token = env::var("RUNNER_TOKEN").context("RUNNER_TOKEN is not set")?;
    if token.len() < 16 {
        bail!("RUNNER_TOKEN must have at least 16 characters");
    }
    let root = Root::new(Path::new(&root)).with_context(|| format!("cannot open WORKSPACE_ROOT {root}"))?;
    // If a command kills its supervisor, what it leaves behind comes to this process.
    prctl::set_child_subreaper(true)?;
    let commands = Commands::new(env::current_exe().context("cannot find this program")?);
    tracing::info!(root = %root.path().display(), %listen, "runner ready");

    let runner = Arc::new(Runner { root, token, commands });
    let app = router(runner.clone());
    // Whoever finds it ready may ask it to end.
    let shutdown = shutdown(runner);
    if let Some(path) = listen.strip_prefix("unix:") {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).with_context(|| format!("cannot listen on {path}"))?;
        axum::serve(listener, app).with_graceful_shutdown(shutdown).await?;
    } else {
        let listener = TcpListener::bind(&listen).await.with_context(|| format!("cannot listen on {listen}"))?;
        axum::serve(listener, app).with_graceful_shutdown(shutdown).await?;
    }
    Ok(())
}

/// Ends when the runner is told to stop, and passes that on to its commands. Listens from
/// the moment that it is called, not only once somebody waits for it.
fn shutdown(runner: Arc<Runner>) -> impl Future<Output = ()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).expect("SIGINT handler");
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
    async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        runner.commands.stop();
        // A thread, because the runtime itself waits for the tools before it ends.
        thread::spawn(|| {
            thread::sleep(MAX_FAREWELL);
            std::process::exit(1);
        });
    }
}
