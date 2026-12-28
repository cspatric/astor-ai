use std::time::Duration;

use tokio::{sync::broadcast, time::timeout};
use uuid::Uuid;

/// A tap on the shoulder: something changed, go and look. It never carries the
/// news itself, so losing one costs a little time and nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// There are jobs to do.
    Jobs,
    /// The log of this run grew, or the run ended.
    Log(Uuid),
    /// Somebody answered a question of this run, or asked it to stop.
    Control(Uuid),
    /// This conversation was changed, created, or deleted.
    Conversation(Uuid),
    /// Some jobs are not wanted any more. Whoever has one in their hands should
    /// find out whether it is theirs.
    Withdrawn,
    /// What is known about the user changed.
    Memories,
    /// Some signals may have been lost. Everything is worth a look.
    Missed,
}

pub trait Signals: Send + Sync {
    fn subscribe(&self) -> Subscription;
}

pub struct Subscription(broadcast::Receiver<Signal>);

impl Subscription {
    pub fn new(receiver: broadcast::Receiver<Signal>) -> Self {
        Self(receiver)
    }

    /// Waits for the next signal. `None` when there will never be another.
    pub async fn next(&mut self) -> Option<Signal> {
        match self.0.recv().await {
            Ok(signal) => Some(signal),
            Err(broadcast::error::RecvError::Lagged(_)) => Some(Signal::Missed),
            Err(broadcast::error::RecvError::Closed) => None,
        }
    }

    /// Waits for this signal, but not for long: it may get lost, so what it
    /// announces is worth a look now and then in any case.
    pub async fn wait_for(&mut self, wanted: Signal) {
        const A_WHILE: Duration = Duration::from_secs(5);
        let _ = timeout(A_WHILE, self.until(|signal| signal == wanted)).await;
    }

    /// Waits for a signal that `wanted` accepts, or for one that may stand for it.
    pub async fn until(&mut self, wanted: impl Fn(Signal) -> bool) {
        loop {
            match self.next().await {
                Some(signal) if signal == Signal::Missed || wanted(signal) => return,
                Some(_) => {}
                None => std::future::pending().await,
            }
        }
    }
}
