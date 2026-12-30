//! Stand-ins for the ports, what every implementation of them must do, and
//! examples to judge models by.

pub mod examples;

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::AtomicBool, atomic::Ordering},
    time::Duration,
};

use async_trait::async_trait;
use tokio::{sync::broadcast, time::Instant};
use uuid::Uuid;

use crate::ports::{
    Claim, Job, Jobs, Lane, NewJob, QueueStats, Signal, Signals, StoreError, StoreResult, Subscription,
};

pub struct MemorySignals(broadcast::Sender<Signal>);

impl Default for MemorySignals {
    fn default() -> Self {
        Self(broadcast::Sender::new(256))
    }
}

impl MemorySignals {
    pub fn send(&self, signal: Signal) {
        let _ = self.0.send(signal);
    }
}

impl Signals for MemorySignals {
    fn subscribe(&self) -> Subscription {
        Subscription::new(self.0.subscribe())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Ready,
    Running,
    Dead,
}

struct Entry {
    job: Job,
    lane: Lane,
    status: Status,
    unique_key: Option<String>,
    available_at: Instant,
    seen_at: Option<Instant>,
}

/// The queue, in memory. It follows the clock of tokio, which tests can move.
pub struct MemoryJobs {
    entries: Mutex<Vec<Entry>>,
    /// Everybody who ever asked for a job.
    workers: Mutex<HashSet<String>>,
    signals: Arc<MemorySignals>,
    broken: AtomicBool,
}

impl MemoryJobs {
    pub fn new(signals: Arc<MemorySignals>) -> Self {
        Self { entries: Mutex::default(), workers: Mutex::default(), signals, broken: AtomicBool::new(false) }
    }

    /// Ends every lease now, as if their holders had been silent for too long.
    pub fn expire(&self) {
        for entry in self.entries().iter_mut().filter(|entry| entry.status == Status::Running) {
            entry.available_at = Instant::now();
        }
    }

    pub fn fail_next_completion(&self) {
        self.broken.store(true, Ordering::SeqCst);
    }

    fn entries(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes a job, if whoever asks still has it.
    fn with(&self, job: &Job, change: impl FnOnce(&mut Entry)) -> bool {
        let mut entries = self.entries();
        let entry = entries.iter_mut().find(|entry| {
            entry.job.id == job.id && entry.job.attempt == job.attempt && entry.status == Status::Running
        });
        entry.map(change).is_some()
    }

    async fn give_back(&self, job: &Job, delay: Duration, failed: bool) {
        let key = self.entries().iter().find(|entry| entry.job.id == job.id).and_then(|entry| entry.unique_key.clone());
        let waiting = |entry: &Entry| entry.status == Status::Ready && entry.unique_key == key;
        if key.is_some() && self.entries().iter().any(waiting) {
            self.entries().retain(|entry| entry.job.id != job.id || entry.job.attempt != job.attempt);
            return;
        }
        self.with(job, |entry| {
            entry.status = Status::Ready;
            entry.available_at = Instant::now() + delay;
            entry.job.failures += i32::from(failed);
        });
        self.signals.send(Signal::Jobs);
        // As with a real database, others may hear of it before the answer.
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[async_trait]
impl Jobs for MemoryJobs {
    async fn enqueue(&self, new: NewJob) -> StoreResult<()> {
        let NewJob { kind, lane, payload, delay, max_failures, unique_key } = new;
        let available_at = Instant::now() + delay;
        let mut entries = self.entries();
        let twin = entries
            .iter_mut()
            .find(|entry| unique_key.is_some() && entry.unique_key == unique_key && entry.status == Status::Ready);
        if let Some(twin) = twin {
            twin.job.payload = payload;
            twin.available_at = available_at;
        } else {
            let id = Uuid::now_v7();
            let kind = kind.to_owned();
            let job = Job { id, kind, payload, attempt: 0, failures: 0, max_failures, idle_for: Duration::ZERO };
            entries.push(Entry { job, lane, status: Status::Ready, unique_key, available_at, seen_at: None });
        }
        drop(entries);
        self.signals.send(Signal::Jobs);
        Ok(())
    }

    async fn claim(&self, lane: Lane, worker: &str, held: &[Uuid], lease: Duration) -> StoreResult<Claim> {
        self.workers.lock().unwrap_or_else(PoisonError::into_inner).insert(worker.to_owned());
        let now = Instant::now();
        let mut entries = self.entries();
        let next = entries
            .iter_mut()
            .filter(|entry| entry.lane == lane && entry.status != Status::Dead && !held.contains(&entry.job.id))
            .min_by_key(|entry| (entry.available_at, entry.job.id));
        Ok(match next {
            Some(entry) if entry.available_at <= now => {
                entry.job.attempt += 1;
                let was_running = entry.status == Status::Running;
                entry.job.failures += i32::from(was_running);
                entry.job.idle_for = now - entry.seen_at.filter(|_| was_running).unwrap_or(entry.available_at);
                entry.status = Status::Running;
                entry.seen_at = Some(now);
                entry.available_at = now + lease;
                Claim::Taken(entry.job.clone())
            }
            next => Claim::Nothing { next_in: next.map(|entry| entry.available_at - now) },
        })
    }

    async fn renew(&self, job: &Job, lease: Duration) -> StoreResult<bool> {
        let now = Instant::now();
        Ok(self.with(job, |entry| {
            entry.seen_at = Some(now);
            entry.available_at = now + lease;
        }))
    }

    async fn complete(&self, job: &Job) -> StoreResult<()> {
        if self.broken.swap(false, Ordering::SeqCst) {
            return Err(StoreError::Unavailable("down for a moment".into()));
        }
        self.entries().retain(|entry| {
            entry.job.id != job.id || entry.job.attempt != job.attempt || entry.status != Status::Running
        });
        Ok(())
    }

    async fn retry(&self, job: &Job, delay: Duration, _: &str) -> StoreResult<()> {
        self.give_back(job, delay, true).await;
        Ok(())
    }

    async fn release(&self, job: &Job, delay: Duration) -> StoreResult<()> {
        self.give_back(job, delay, false).await;
        Ok(())
    }

    async fn bury(&self, job: &Job, _: &str) -> StoreResult<()> {
        self.with(job, |entry| entry.status = Status::Dead);
        Ok(())
    }

    async fn withdraw(&self, keys: &str) -> StoreResult<()> {
        let is_one = |entry: &Entry| entry.unique_key.as_ref().is_some_and(|key| key.starts_with(keys));
        self.entries().retain(|entry| entry.status == Status::Dead || !is_one(entry));
        self.signals.send(Signal::Withdrawn);
        Ok(())
    }

    async fn stats(&self) -> StoreResult<QueueStats> {
        let entries = self.entries();
        let count = |status| entries.iter().filter(|entry| entry.status == status).count() as u64;
        let ready = entries.iter().filter(|entry| entry.status == Status::Ready);
        let oldest = ready.map(|entry| Instant::now().saturating_duration_since(entry.available_at)).max();
        Ok(QueueStats {
            waiting: count(Status::Ready),
            running: count(Status::Running),
            dead: count(Status::Dead),
            oldest_waiting_seconds: oldest.unwrap_or_default().as_secs(),
        })
    }

    async fn has_worker(&self, besides: Option<&str>) -> StoreResult<bool> {
        let workers = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(workers.iter().any(|worker| Some(worker.as_str()) != besides))
    }
}

/// What a queue must do, whatever it is made of. Each check needs an empty one.
pub mod queue {
    use std::{sync::Arc, time::Duration};

    use serde_json::json;
    use tokio::time::{Instant, sleep};

    use crate::ports::{Claim, Job, Jobs, Lane, NewJob, QueueStats};

    const LANE: Lane = Lane::Interactive;
    /// Longer than a check takes, however slow the database is.
    const LEASE: Duration = Duration::from_secs(60);
    /// Short enough to wait for. A slow database may only look when it is over.
    const SOON: Duration = Duration::from_millis(400);

    fn job(name: &str) -> NewJob {
        NewJob {
            kind: "test",
            lane: LANE,
            payload: json!(name),
            delay: Duration::ZERO,
            max_failures: 3,
            unique_key: None,
        }
    }

    async fn take(jobs: &dyn Jobs, worker: &str) -> Option<Job> {
        match jobs.claim(LANE, worker, &[], LEASE).await.unwrap() {
            Claim::Taken(job) => Some(job),
            Claim::Nothing { .. } => None,
        }
    }

    pub async fn serves_in_order_and_each_lane_apart(jobs: Arc<dyn Jobs>) {
        assert_eq!(jobs.claim(LANE, "one", &[], LEASE).await.unwrap(), Claim::Nothing { next_in: None });
        jobs.enqueue(NewJob { lane: Lane::Background, ..job("other lane") }).await.unwrap();
        let before = Instant::now();
        for name in ["first", "second", "third"] {
            jobs.enqueue(job(name)).await.unwrap();
        }
        for name in ["first", "second", "third"] {
            let taken = take(&*jobs, "one").await.unwrap();
            assert_eq!((&taken.payload, taken.attempt, taken.failures), (&json!(name), 1, 0));
            assert!(taken.idle_for <= before.elapsed(), "it was not there yet");
            jobs.complete(&taken).await.unwrap();
        }
        assert_eq!(take(&*jobs, "one").await, None);
        assert_eq!(jobs.stats().await.unwrap().waiting, 1);
    }

    pub async fn gives_each_job_to_one_worker(jobs: Arc<dyn Jobs>) {
        for n in 0..60 {
            jobs.enqueue(job(&n.to_string())).await.unwrap();
        }
        let workers = (0..12).map(|n| {
            let jobs = jobs.clone();
            tokio::spawn(async move {
                let (name, mut done) = (format!("worker {n}"), Vec::new());
                while let Claim::Taken(job) = jobs.claim(LANE, &name, &[], LEASE).await.unwrap() {
                    jobs.complete(&job).await.unwrap();
                    done.push(job.id);
                }
                done
            })
        });
        let mut done = Vec::new();
        for worker in workers.collect::<Vec<_>>() {
            done.extend(worker.await.unwrap());
        }
        assert_eq!(done.len(), 60);
        done.sort_unstable();
        done.dedup();
        assert_eq!(done.len(), 60);
        assert_eq!(jobs.stats().await.unwrap(), QueueStats::default());
    }

    pub async fn holds_a_job_until_its_time(jobs: Arc<dyn Jobs>) {
        jobs.enqueue(NewJob { delay: LEASE, ..job("later") }).await.unwrap();
        let Claim::Nothing { next_in: Some(next_in) } = jobs.claim(LANE, "one", &[], LEASE).await.unwrap() else {
            panic!("taken before its time");
        };
        assert!(next_in > SOON && next_in <= LEASE, "{next_in:?}");
        assert_eq!(jobs.stats().await.unwrap().oldest_waiting_seconds, 0);

        let before = Instant::now();
        jobs.enqueue(NewJob { delay: SOON, ..job("soon") }).await.unwrap();
        let taken = match jobs.claim(LANE, "one", &[], LEASE).await.unwrap() {
            Claim::Taken(job) => job,
            Claim::Nothing { next_in } => {
                let next_in = next_in.unwrap();
                assert!(next_in <= SOON, "{next_in:?}");
                sleep(next_in + Duration::from_millis(20)).await;
                take(&*jobs, "one").await.unwrap()
            }
        };
        assert_eq!(taken.payload, json!("soon"));
        assert!(before.elapsed() >= SOON, "taken before its time");
    }

    pub async fn keeps_a_single_copy_waiting(jobs: Arc<dyn Jobs>) {
        let unique = |name| NewJob { unique_key: Some("the only one".to_owned()), ..job(name) };
        jobs.enqueue(unique("old")).await.unwrap();
        jobs.enqueue(unique("new")).await.unwrap();
        let taken = take(&*jobs, "one").await.unwrap();
        assert_eq!(taken.payload, json!("new"));
        assert_eq!(take(&*jobs, "one").await, None);

        // What arrives while it is being done has to be done afterwards.
        jobs.enqueue(unique("newer")).await.unwrap();
        // The one that waits is enough, so the one that failed goes away.
        jobs.retry(&taken, Duration::ZERO, "failed").await.unwrap();
        assert_eq!(take(&*jobs, "one").await.unwrap().payload, json!("newer"));
        assert_eq!(take(&*jobs, "one").await, None);
    }

    pub async fn takes_back_what_nobody_wants(jobs: Arc<dyn Jobs>) {
        let about = |key: &str| NewJob { unique_key: Some(key.to_owned()), ..job(key) };
        for key in ["ready:1", "ready:2", "other:1"] {
            jobs.enqueue(about(key)).await.unwrap();
        }
        jobs.enqueue(job("without a key")).await.unwrap();
        let taken = take(&*jobs, "one").await.unwrap();
        assert_eq!(taken.payload, json!("ready:1"));
        jobs.withdraw("ready:").await.unwrap();
        assert!(!jobs.renew(&taken, LEASE).await.unwrap(), "even the one being done");
        assert_eq!(take(&*jobs, "one").await.unwrap().payload, json!("other:1"));
        assert_eq!(take(&*jobs, "one").await.unwrap().payload, json!("without a key"));
        assert_eq!(take(&*jobs, "one").await, None);
    }

    pub async fn takes_over_from_the_dead(jobs: Arc<dyn Jobs>) {
        jobs.enqueue(job("work")).await.unwrap();
        let zombie = take(&*jobs, "zombie").await.unwrap();
        assert_eq!(take(&*jobs, "heir").await, None);
        assert!(jobs.renew(&zombie, SOON).await.unwrap());
        sleep(SOON + Duration::from_millis(50)).await;

        let held = [zombie.id];
        let own = jobs.claim(LANE, "zombie", &held, LEASE).await.unwrap();
        assert_eq!(own, Claim::Nothing { next_in: None }, "it took a job from itself");

        let taken = take(&*jobs, "heir").await.unwrap();
        assert_eq!((taken.id, taken.attempt, taken.failures), (zombie.id, 2, 1));
        assert!(taken.idle_for >= SOON);

        // Whatever the first one says now, nobody listens.
        assert!(!jobs.renew(&zombie, LEASE).await.unwrap());
        jobs.complete(&zombie).await.unwrap();
        jobs.retry(&zombie, Duration::ZERO, "failed").await.unwrap();
        jobs.bury(&zombie, "failed").await.unwrap();
        assert!(jobs.renew(&taken, LEASE).await.unwrap());
        let stats = jobs.stats().await.unwrap();
        assert_eq!((stats.waiting, stats.running, stats.dead), (0, 1, 0));
    }

    pub async fn counts_failures_and_nothing_else(jobs: Arc<dyn Jobs>) {
        jobs.enqueue(job("work")).await.unwrap();
        let taken = take(&*jobs, "one").await.unwrap();
        jobs.release(&taken, Duration::ZERO).await.unwrap();
        sleep(SOON).await;
        let taken = take(&*jobs, "one").await.unwrap();
        assert_eq!((taken.attempt, taken.failures), (2, 0));
        assert!(taken.idle_for >= SOON, "nobody can tell how long it was left alone");
        jobs.retry(&taken, Duration::ZERO, "failed").await.unwrap();
        let taken = take(&*jobs, "one").await.unwrap();
        assert_eq!((taken.attempt, taken.failures), (3, 1));
        assert!(jobs.renew(&taken, SOON).await.unwrap());
        jobs.bury(&taken, "failed too many times").await.unwrap();
        sleep(SOON + Duration::from_millis(50)).await;
        assert_eq!(take(&*jobs, "one").await, None);
        assert_eq!(jobs.stats().await.unwrap().dead, 1);
    }
}

/// Writes a test for each check, with a queue made by `$new`.
#[macro_export]
macro_rules! test_queue {
    ($(#[$test:meta])* ($($input:ident: $kind:ty)?) => $new:expr) => {
        $crate::test_queue!(@each [$(#[$test])*] [$($input: $kind)?] [$new]
            serves_in_order_and_each_lane_apart
            gives_each_job_to_one_worker
            holds_a_job_until_its_time
            keeps_a_single_copy_waiting
            takes_back_what_nobody_wants
            takes_over_from_the_dead
            counts_failures_and_nothing_else);
    };
    (@each $test:tt $input:tt $new:tt $($name:ident)*) => {
        $($crate::test_queue!(@one $test $input $new $name);)*
    };
    (@one [$(#[$test:meta])*] [$($input:ident: $kind:ty)?] [$new:expr] $name:ident) => {
        $(#[$test])*
        async fn $name($($input: $kind)?) {
            $crate::testing::queue::$name(std::sync::Arc::new($new)).await;
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    crate::test_queue!(#[tokio::test(start_paused = true)] () => MemoryJobs::new(Arc::default()));
}
