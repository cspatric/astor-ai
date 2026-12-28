use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::StoreResult;

/// Work of one lane never waits for work of the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    /// Somebody is looking at the screen.
    Interactive,
    Background,
}

impl Lane {
    pub const ALL: [Self; 2] = [Self::Interactive, Self::Background];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Background => "background",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewJob {
    pub kind: &'static str,
    pub lane: Lane,
    pub payload: Value,
    pub delay: Duration,
    /// Failures after which it is given up.
    pub max_failures: i32,
    /// While a job with this key is waiting, adding another only replaces it.
    pub unique_key: Option<String>,
}

/// A job in the hands of a worker.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: Uuid,
    pub kind: String,
    pub payload: Value,
    /// Counts the times it was taken. It only grows, so of two workers that
    /// believe they have the same job, the one with the larger number is right.
    pub attempt: i32,
    pub failures: i32,
    pub max_failures: i32,
    /// How long nobody has looked after it: since the last sign of life of the
    /// worker that had it or, without one, since it could be taken.
    pub idle_for: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Claim {
    Taken(Job),
    /// Nothing to do now. Says how long until something is due, if anything is.
    Nothing {
        next_in: Option<Duration>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct QueueStats {
    pub waiting: u64,
    pub running: u64,
    /// Given up, and kept for somebody to look at.
    pub dead: u64,
    /// Seconds that the oldest job has been ready without anybody taking it.
    pub oldest_waiting_seconds: u64,
}

/// A queue that survives a crash. A worker takes a job for a while, its lease,
/// and renews it while it works. When a lease ends the job is up for grabs, so
/// one that was half done by a dead worker comes back by itself.
#[async_trait]
pub trait Jobs: Send + Sync {
    async fn enqueue(&self, job: NewJob) -> StoreResult<()>;
    /// Takes the next job. `held` are the ones this worker has in its hands: it
    /// must not take them from itself, even if their leases ended while the
    /// computer slept.
    async fn claim(&self, lane: Lane, worker: &str, held: &[Uuid], lease: Duration) -> StoreResult<Claim>;
    /// `false` means that the job belongs to somebody else by now.
    async fn renew(&self, job: &Job, lease: Duration) -> StoreResult<bool>;
    async fn complete(&self, job: &Job) -> StoreResult<()>;
    /// Gives it back after a failure, to be tried again.
    async fn retry(&self, job: &Job, delay: Duration, reason: &str) -> StoreResult<()>;
    /// Gives it back without anything having gone wrong.
    async fn release(&self, job: &Job, delay: Duration) -> StoreResult<()>;
    /// Gives up on it.
    async fn bury(&self, job: &Job, reason: &str) -> StoreResult<()>;
    /// Takes back the jobs whose unique key starts like this. A worker that is
    /// doing one of them hears about it, and stops.
    async fn withdraw(&self, keys: &str) -> StoreResult<()>;
    async fn stats(&self) -> StoreResult<QueueStats>;
    /// Whether anybody is there to do the jobs, `besides` this one if given.
    async fn has_worker(&self, besides: Option<&str>) -> StoreResult<bool>;
}
