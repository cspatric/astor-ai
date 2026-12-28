//! Following a run from anywhere: another tab, another process, or later.

use std::{collections::VecDeque, sync::Arc};

use futures_util::{Stream, stream};
use uuid::Uuid;

use crate::ports::{RunLog, Signal, StoreResult, Subscription};

/// The events of a run after position `after`, each with its position, live
/// until the run ends.
pub fn follow(
    log: Arc<dyn RunLog>,
    signals: Subscription,
    run: Uuid,
    after: i32,
) -> impl Stream<Item = StoreResult<(i32, String)>> + Send + use<> {
    let reader = Reader { log, signals, run, position: after, ready: VecDeque::new(), closed: false };
    stream::unfold(reader, |mut reader| async move { Some((reader.next().await?, reader)) })
}

struct Reader {
    log: Arc<dyn RunLog>,
    /// Taken before the first read, so that nothing falls in between.
    signals: Subscription,
    run: Uuid,
    position: i32,
    ready: VecDeque<(i32, String)>,
    closed: bool,
}

impl Reader {
    async fn next(&mut self) -> Option<StoreResult<(i32, String)>> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                self.position = event.0;
                return Some(Ok(event));
            }
            if self.closed {
                return None;
            }
            match self.log.read(self.run, self.position).await {
                Ok(page) => {
                    self.ready = page.events.into();
                    self.closed = page.closed;
                }
                Err(error) => {
                    self.closed = true;
                    return Some(Err(error));
                }
            }
            if self.ready.is_empty() && !self.closed {
                self.signals.wait_for(Signal::Log(self.run)).await;
            }
        }
    }
}
