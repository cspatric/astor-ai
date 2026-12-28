//! Writes down what happens in a run, for pages to follow.

use std::{sync::Arc, time::Duration};

use tokio::{
    sync::mpsc,
    time::{Instant, timeout_at},
};

use crate::{
    domain::run::RunEvent,
    ports::{RunLog, StoreResult, Ticket},
    stop::{Reason, Stop},
};

/// How long to wait for more text before saving what there is: enough to spare
/// the database, and too little for a reader to notice.
const GATHER: Duration = Duration::from_millis(50);

/// Where the work tells what happens. It never waits.
#[derive(Debug, Clone)]
pub struct Recorder(mpsc::UnboundedSender<RunEvent>);

impl Recorder {
    pub fn emit(&self, event: RunEvent) {
        // The writer only leaves first after a failure, and then it stops the run.
        let _ = self.0.send(event);
    }
}

pub struct Writer {
    events: mpsc::UnboundedReceiver<RunEvent>,
    log: Arc<dyn RunLog>,
    ticket: Ticket,
    position: i32,
    stop: Stop,
}

/// Continues the log of a run after `position`.
pub fn open(log: Arc<dyn RunLog>, ticket: Ticket, position: i32, stop: Stop) -> (Recorder, Writer) {
    let (sender, events) = mpsc::unbounded_channel();
    (Recorder(sender), Writer { events, log, ticket, position, stop })
}

impl Writer {
    /// Saves everything until the last recorder is gone. Returns the position of
    /// the last event.
    pub async fn write(mut self) -> StoreResult<i32> {
        while let Some(batch) = self.gather().await {
            if let Err(error) = self.log.append(self.ticket, self.position, &batch).await {
                // Whether or not somebody else has the run, it cannot go on here.
                self.stop.now(Reason::Superseded);
                return Err(error);
            }
            self.position += i32::try_from(batch.len()).expect("a batch is small");
        }
        Ok(self.position)
    }

    /// The next events, with the pieces of the same text already joined.
    async fn gather(&mut self) -> Option<Vec<RunEvent>> {
        let mut batch = vec![self.events.recv().await?];
        let deadline = Instant::now() + GATHER;
        while batch.last().is_some_and(RunEvent::is_partial) {
            let Ok(Some(event)) = timeout_at(deadline, self.events.recv()).await else { break };
            if let Some(event) = batch.last_mut().expect("starts with one").absorb(event) {
                batch.push(event);
            }
        }
        Some(batch)
    }
}
