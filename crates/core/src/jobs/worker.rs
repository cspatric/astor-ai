use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, sleep, timeout},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::Instrument as _;
use uuid::Uuid;

use super::{Handler, Outcome};
use crate::{
    ports::{Claim, Job, Jobs, Lane, Signal, Signals},
    stop::{Reason, Stop},
};

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How long a job stays with a worker that gives no sign of life.
    pub lease: Duration,
    /// Signals can be missed, so the queue is polled at least this often.
    pub fallback_poll: Duration,
    /// How long jobs get to finish by themselves when the process is ending.
    pub drain: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { lease: Duration::from_secs(30), fallback_poll: Duration::from_secs(30), drain: Duration::from_secs(5) }
    }
}

/// How many jobs of a lane one worker does at the same time. Most of the life
/// of an answer is waiting, for the model or for the user.
const fn places(lane: Lane) -> usize {
    match lane {
        Lane::Interactive => 16,
        Lane::Background => 1,
    }
}

/// Claims jobs from the queue and runs their handlers. Any number of workers can
/// share a queue.
pub struct Worker {
    name: String,
    jobs: Arc<dyn Jobs>,
    signals: Arc<dyn Signals>,
    handlers: HashMap<&'static str, Arc<dyn Handler>>,
    timing: Timing,
    held: Mutex<HashSet<Uuid>>,
}

impl Worker {
    pub fn new(name: String, jobs: Arc<dyn Jobs>, signals: Arc<dyn Signals>, timing: Timing) -> Self {
        Self { name, jobs, signals, handlers: HashMap::new(), timing, held: Mutex::default() }
    }

    #[must_use]
    pub fn with(mut self, handler: impl Handler + 'static) -> Self {
        self.handlers.insert(handler.kind(), Arc::new(handler));
        self
    }

    /// Works until told to shut down, and then leaves nothing half done without
    /// saying so.
    pub async fn run(self: Arc<Self>, shutdown: CancellationToken) {
        let (tasks, out_of_time) = (TaskTracker::new(), Stop::default());
        let [interactive, background] = Lane::ALL.map(|lane| self.serve(lane, &shutdown, &out_of_time, &tasks));
        tokio::join!(interactive, background);

        tasks.close();
        if timeout(self.timing.drain, tasks.wait()).await.is_err() {
            // Without a database there is nobody to hand anything over to.
            let others = self.jobs.has_worker(Some(&self.name)).await.unwrap_or(false);
            out_of_time.now(if others { Reason::HandedOver } else { Reason::Shutdown });
            tasks.wait().await;
        }
    }

    async fn serve(
        self: &Arc<Self>,
        lane: Lane,
        shutdown: &CancellationToken,
        out_of_time: &Stop,
        tasks: &TaskTracker,
    ) {
        let places = Arc::new(Semaphore::new(places(lane)));
        let mut signals = self.signals.subscribe();
        loop {
            let place = tokio::select! {
                () = shutdown.cancelled() => return,
                place = places.clone().acquire_owned() => place.expect("places never close"),
            };
            let held: Vec<Uuid> = self.held(|held| held.iter().copied().collect());
            let wait = match self.jobs.claim(lane, &self.name, &held, self.timing.lease).await {
                Ok(Claim::Taken(job)) => {
                    self.held(|held| held.insert(job.id));
                    let span = tracing::info_span!("job", id = %job.id, kind = job.kind, attempt = job.attempt);
                    tasks.spawn(self.clone().work(job, place, out_of_time.clone()).instrument(span));
                    continue;
                }
                Ok(Claim::Nothing { next_in }) => {
                    next_in.map_or(self.timing.fallback_poll, |next| next.min(self.timing.fallback_poll))
                }
                Err(error) => {
                    tracing::warn!(%error, "could not look for jobs");
                    Duration::from_secs(1)
                }
            };
            drop(place);
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = signals.until(|signal| signal == Signal::Jobs) => {}
                () = sleep(wait) => {}
            }
        }
    }

    async fn work(self: Arc<Self>, job: Job, _place: OwnedSemaphorePermit, out_of_time: Stop) {
        let outcome = self.attempt(&job, &out_of_time).await;
        // Before the queue tells anybody that the job can be taken again, since
        // that may be this very worker.
        self.held(|held| held.remove(&job.id));
        let told = match outcome {
            Outcome::Done => self.jobs.complete(&job).await,
            Outcome::Later(delay) => self.jobs.release(&job, delay).await,
            Outcome::Failed(reason) => {
                tracing::warn!(reason, "job failed");
                self.jobs.retry(&job, backoff(job.failures), &reason).await
            }
            Outcome::Hopeless(reason) => {
                tracing::error!(reason, failures = job.failures, "job given up");
                self.jobs.bury(&job, &reason).await
            }
            Outcome::Lost => Ok(()),
        };
        if let Err(error) = told {
            tracing::warn!(%error, "could not record the end of the job, which comes back when its lease ends");
        }
    }

    async fn attempt(&self, job: &Job, out_of_time: &Stop) -> Outcome {
        let Some(handler) = self.handlers.get(job.kind.as_str()).cloned() else {
            return Outcome::Hopeless("no handler for this kind of job".to_owned());
        };
        if job.failures >= job.max_failures {
            return match handler.give_up(job).await {
                Ok(()) => Outcome::Hopeless("failed too many times".to_owned()),
                Err(error) => Outcome::Failed(error.to_string()),
            };
        }

        let stop = Stop::default();
        let mut work = tokio::spawn({
            let (job, stop) = (job.clone(), stop.clone());
            async move { handler.handle(&job, &stop).await }.in_current_span()
        });
        let (mut alive, mut signals) = (Instant::now(), self.signals.subscribe());
        loop {
            let checking = async {
                tokio::select! {
                    () = sleep(self.timing.lease / 3) => {}
                    () = signals.until(|signal| signal == Signal::Withdrawn), if stop.reason().is_none() => {}
                }
            };
            tokio::select! {
                outcome = &mut work => {
                    return outcome.unwrap_or_else(|panic| Outcome::Failed(format!("crashed: {panic}")));
                }
                () = out_of_time.token().cancelled(), if stop.reason().is_none() => {
                    stop.now(out_of_time.reason().unwrap_or(Reason::Shutdown));
                }
                () = checking => match self.jobs.renew(job, self.timing.lease).await {
                    Ok(true) => alive = Instant::now(),
                    Ok(false) => stop.now(Reason::Superseded),
                    // Without a word from the database for this long, somebody
                    // else may have the job already.
                    Err(_) if alive.elapsed() >= self.timing.lease => stop.now(Reason::Superseded),
                    Err(error) => tracing::warn!(%error, "could not renew the lease"),
                },
            }
        }
    }

    fn held<T>(&self, look: impl FnOnce(&mut HashSet<Uuid>) -> T) -> T {
        look(&mut self.held.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Longer after each failure, and never the same for everybody, so that a
/// service coming back is not hit by all of them at once.
fn backoff(failures: i32) -> Duration {
    const LONGEST: u64 = 600_000;
    let ceiling = 2000_u64.saturating_mul(1 << failures.clamp(0, 16)).min(LONGEST);
    let chance = Uuid::new_v4().as_u64_pair().0 % (ceiling / 2);
    Duration::from_millis(ceiling / 2 + chance)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI32, Ordering};

    use async_trait::async_trait;
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;
    use crate::{
        ports::{NewJob, QueueStats, StoreError, StoreResult},
        testing::{MemoryJobs, MemorySignals},
    };

    /// Does each job with a function, and tells when it gives up on one.
    struct Do<F>(F, mpsc::UnboundedSender<&'static str>);

    #[async_trait]
    impl<F: AsyncDo> Handler for Do<F> {
        fn kind(&self) -> &'static str {
            "test"
        }

        async fn handle(&self, job: &Job, stop: &Stop) -> Outcome {
            self.0.run(job, stop).await
        }

        async fn give_up(&self, _: &Job) -> StoreResult<()> {
            let done = self.0.give_up();
            self.1.send(if done.is_ok() { "gave up" } else { "could not give up" }).unwrap();
            done
        }
    }

    #[async_trait]
    trait AsyncDo: Send + Sync {
        async fn run(&self, job: &Job, stop: &Stop) -> Outcome;
        fn give_up(&self) -> StoreResult<()> {
            Ok(())
        }
    }

    /// Never works, and cannot be given up at the first try either.
    #[derive(Default)]
    struct Stubborn(AtomicI32);

    #[async_trait]
    impl AsyncDo for Stubborn {
        async fn run(&self, _: &Job, _: &Stop) -> Outcome {
            Outcome::Failed("no".to_owned())
        }

        fn give_up(&self) -> StoreResult<()> {
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => Err(StoreError::Unavailable("away".into())),
                _ => Ok(()),
            }
        }
    }

    /// Fails until it has been tried this many times.
    struct WorksAt(i32, AtomicI32);

    #[async_trait]
    impl AsyncDo for WorksAt {
        async fn run(&self, _: &Job, _: &Stop) -> Outcome {
            match self.1.fetch_add(1, Ordering::SeqCst) + 1 {
                n if n >= self.0 => Outcome::Done,
                2 => panic!("this one does not even say what went wrong"),
                _ => Outcome::Failed("not yet".to_owned()),
            }
        }
    }

    /// Takes this long, and says why it was stopped if it was.
    struct Takes(Duration, mpsc::UnboundedSender<Option<Reason>>);

    #[async_trait]
    impl AsyncDo for Takes {
        async fn run(&self, _: &Job, stop: &Stop) -> Outcome {
            tokio::select! {
                () = sleep(self.0) => {}
                () = stop.token().cancelled() => {}
            }
            self.1.send(stop.reason()).unwrap();
            match stop.reason() {
                Some(Reason::Superseded) => Outcome::Lost,
                Some(Reason::HandedOver) => Outcome::Later(Duration::ZERO),
                _ => Outcome::Done,
            }
        }
    }

    struct Bench {
        jobs: Arc<MemoryJobs>,
        signals: Arc<MemorySignals>,
        shutdown: CancellationToken,
        gave_up: mpsc::UnboundedReceiver<&'static str>,
        gives_up: mpsc::UnboundedSender<&'static str>,
    }

    impl Bench {
        fn new() -> Self {
            let signals = Arc::new(MemorySignals::default());
            let (gives_up, gave_up) = mpsc::unbounded_channel();
            Self {
                jobs: Arc::new(MemoryJobs::new(signals.clone())),
                signals,
                shutdown: CancellationToken::new(),
                gave_up,
                gives_up,
            }
        }

        fn hire(&self, name: &str, work: impl AsyncDo + 'static) -> tokio::task::JoinHandle<()> {
            let worker = Worker::new(name.to_owned(), self.jobs.clone(), self.signals.clone(), Timing::default())
                .with(Do(work, self.gives_up.clone()));
            tokio::spawn(Arc::new(worker).run(self.shutdown.clone()))
        }

        async fn add(&self, kind: &'static str) {
            let job = NewJob {
                kind,
                lane: Lane::Interactive,
                payload: json!({}),
                delay: Duration::ZERO,
                max_failures: 3,
                unique_key: None,
            };
            self.jobs.enqueue(job).await.unwrap();
        }

        async fn stats(&self) -> (u64, u64, u64) {
            let QueueStats { waiting, running, dead, .. } = self.jobs.stats().await.unwrap();
            (waiting, running, dead)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn failures_and_crashes_are_tried_again() {
        let mut bench = Bench::new();
        bench.hire("one", WorksAt(3, AtomicI32::new(0)));
        bench.add("test").await;
        sleep(Duration::from_secs(60)).await;
        assert_eq!(bench.stats().await, (0, 0, 0));
        assert!(bench.gave_up.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_tried_for_ever() {
        let mut bench = Bench::new();
        bench.hire("one", WorksAt(99, AtomicI32::new(2)));
        bench.add("test").await;
        bench.add("something nobody knows").await;
        sleep(Duration::from_secs(120)).await;
        assert_eq!(bench.stats().await, (0, 0, 2));
        assert_eq!(bench.gave_up.recv().await, Some("gave up"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_is_buried_only_after_it_was_given_up() {
        let mut bench = Bench::new();
        bench.hire("one", Stubborn::default());
        bench.add("test").await;
        assert_eq!(bench.gave_up.recv().await, Some("could not give up"));
        sleep(Duration::from_millis(10)).await;
        assert_eq!(bench.stats().await, (1, 0, 0));
        assert_eq!(bench.gave_up.recv().await, Some("gave up"));
        sleep(Duration::from_millis(10)).await;
        assert_eq!(bench.stats().await, (0, 0, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_worker_soon_retries_what_it_failed_itself() {
        let bench = Bench::new();
        bench.hire("one", WorksAt(2, AtomicI32::new(0)));
        bench.add("test").await;
        sleep(Duration::from_secs(5)).await;
        assert_eq!(bench.stats().await, (0, 0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn long_work_stays_with_whoever_has_it() {
        let bench = Bench::new();
        let (said, mut heard) = mpsc::unbounded_channel();
        bench.hire("one", Takes(Duration::from_secs(300), said.clone()));
        bench.hire("two", Takes(Duration::from_secs(300), said));
        bench.add("test").await;
        assert_eq!(heard.recv().await, Some(None));
        sleep(Duration::from_secs(300)).await;
        assert!(heard.try_recv().is_err(), "it was done twice");
    }

    #[tokio::test(start_paused = true)]
    async fn work_that_was_taken_over_stops() {
        let bench = Bench::new();
        let (said, mut heard) = mpsc::unbounded_channel();
        bench.hire("one", Takes(Duration::from_secs(300), said));
        bench.add("test").await;
        sleep(Duration::from_secs(1)).await;
        bench.jobs.expire();
        assert!(matches!(
            bench.jobs.claim(Lane::Interactive, "two", &[], Duration::from_mins(15)).await,
            Ok(Claim::Taken(Job { attempt: 2, failures: 1, .. }))
        ));
        assert_eq!(heard.recv().await, Some(Some(Reason::Superseded)));
        assert_eq!(bench.stats().await, (0, 1, 0), "it still belongs to the other one");
    }

    #[tokio::test(start_paused = true)]
    async fn an_end_that_was_not_recorded_is_not_forgotten() {
        let bench = Bench::new();
        let (said, mut heard) = mpsc::unbounded_channel();
        bench.hire("one", Takes(Duration::from_secs(1), said));
        bench.add("test").await;
        bench.jobs.fail_next_completion();
        assert_eq!(heard.recv().await, Some(None));
        assert_eq!(heard.recv().await, Some(None), "the same worker does it again");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(bench.stats().await, (0, 0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_waits_a_little_and_then_says_so() {
        let bench = Bench::new();
        let (said, mut heard) = mpsc::unbounded_channel();
        let worker = bench.hire("one", Takes(Duration::from_secs(300), said));
        bench.add("test").await;
        sleep(Duration::from_secs(1)).await;
        let asked = Instant::now();
        bench.shutdown.cancel();
        worker.await.unwrap();
        assert_eq!(asked.elapsed().as_secs(), Timing::default().drain.as_secs());
        assert_eq!(heard.recv().await, Some(Some(Reason::Shutdown)));
        assert_eq!(bench.stats().await, (0, 0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_hands_the_work_over_if_somebody_is_there() {
        let mut bench = Bench::new();
        let (said, mut heard) = mpsc::unbounded_channel();
        let first = bench.hire("one", Takes(Duration::from_secs(300), said.clone()));
        bench.add("test").await;
        sleep(Duration::from_secs(1)).await;
        let leaves = std::mem::take(&mut bench.shutdown);
        bench.hire("two", Takes(Duration::from_secs(300), said));
        sleep(Duration::from_secs(1)).await;
        leaves.cancel();
        first.await.unwrap();
        assert_eq!(heard.recv().await, Some(Some(Reason::HandedOver)));
        assert_eq!(heard.recv().await, Some(None), "the other one does it to the end");
    }
}
