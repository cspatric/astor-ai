//! Everything that touches Postgres: data, queue, logs, and signals.
//!
//! Whatever has to be true together is written in one transaction, including the
//! job that will act on it. A transaction that needs several of these locks them
//! in this order, or two of them could wait for each other: a run, its
//! conversation, the memories, the jobs, the messages, and the passages.

mod changes;
mod conversations;
mod examples;
mod files;
mod guardrails;
mod jobs;
mod memories;
mod messages;
mod passages;
mod runs;
mod settings;
mod signals;
#[cfg(feature = "testing")]
pub mod testing;
mod upkeep;

use std::{borrow::Cow, str::FromStr, time::Duration};

use astor_core::{
    domain::UnknownWord,
    ports::{StoreError, StoreResult},
};
use sqlx::{
    PgPool,
    migrate::Migrator,
    postgres::{PgConnectOptions, PgPoolOptions},
};

pub use jobs::WORKER;
pub use signals::PostgresSignals;

pub static MIGRATOR: Migrator = sqlx::migrate!();

/// Implements every port that keeps something.
#[derive(Debug, Clone)]
pub struct Store {
    pool: PgPool,
}

impl Store {
    /// Connects and brings the tables up to date. `name` tells this process
    /// apart from the others that use the database.
    pub async fn open(url: &str, name: &str) -> StoreResult<Self> {
        let options = PgConnectOptions::from_str(url)
            .or_failed()?
            .application_name(name)
            // A transaction that somebody forgot must not stop everybody else.
            .options([("idle_in_transaction_session_timeout", "10s"), ("statement_timeout", "30s")]);
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .acquire_timeout(Duration::from_secs(10))
            .connect_with(options)
            .await
            .or_failed()?;
        MIGRATOR.run(&pool).await.map_err(|error| StoreError::Failed(error.into()))?;
        Ok(Self::new(pool))
    }

    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}

trait SqlResult<T> {
    fn or_failed(self) -> StoreResult<T>;
    /// Like [`or_failed`](Self::or_failed), but no row means that `what` does not
    /// exist.
    fn or_missing(self, what: &'static str) -> StoreResult<T>;
}

impl<T> SqlResult<T> for Result<T, sqlx::Error> {
    fn or_failed(self) -> StoreResult<T> {
        self.map_err(failure)
    }

    fn or_missing(self, what: &'static str) -> StoreResult<T> {
        self.map_err(|error| match error {
            sqlx::Error::RowNotFound => StoreError::NotFound(what),
            error => failure(error),
        })
    }
}

/// Distinguishes a database that is away from one that is there and refuses.
fn failure(error: sqlx::Error) -> StoreError {
    use sqlx::Error::{Database, Io, PoolClosed, PoolTimedOut, Tls, WorkerCrashed};
    // Classes of SQLSTATE: connection, resources, and operator intervention,
    // such as a server that is starting or a statement that took too long.
    let is_passing = |code: &str| ["08", "53", "57"].iter().any(|class| code.starts_with(class));
    let is_away = match &error {
        Io(_) | Tls(_) | PoolTimedOut | PoolClosed | WorkerCrashed => true,
        Database(error) => error.code().is_some_and(|code| is_passing(&code)),
        _ => false,
    };
    if is_away { StoreError::Unavailable(error.into()) } else { StoreError::Failed(error.into()) }
}

/// Only an earlier or later version of the application could write a word that
/// this one does not know.
fn word<T: FromStr<Err = UnknownWord>>(word: &str) -> StoreResult<T> {
    word.parse().map_err(|error: UnknownWord| StoreError::Failed(error.into()))
}

fn seconds(duration: Duration) -> f64 {
    duration.as_secs_f64()
}

/// Without NUL, which a text in Postgres cannot have. What comes from a model,
/// a command, or a request may.
fn text(text: &str) -> Cow<'_, str> {
    if text.contains('\0') { Cow::Owned(text.replace('\0', "")) } else { Cow::Borrowed(text) }
}
