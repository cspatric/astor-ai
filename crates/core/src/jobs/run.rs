//! Answering, from the moment a run is taken from the queue to its end.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use uuid::Uuid;

use super::{Handler, Outcome, RUN, RUN_KEY, id, index, title};
use crate::{
    agent::{AgentError, AgentRuntime, Work},
    domain::{
        Problem,
        run::{Run, RunKind, RunStatus},
        settings::Settings,
    },
    ports::{End, Job, NewJob, RunLog, Runs, SettingsStore, Signal, Signals, StoreError, StoreResult, Ticket},
    recorder,
    stop::{Reason, Stop},
};

/// After so long with nobody at work, a run is over. Nobody wants yesterday's
/// task to start running commands because the computer was turned on.
const TOO_LATE: Duration = Duration::from_mins(10);

pub struct DoRun {
    pub agent: Arc<AgentRuntime>,
    pub runs: Arc<dyn Runs>,
    pub log: Arc<dyn RunLog>,
    pub signals: Arc<dyn Signals>,
    pub settings: Arc<dyn SettingsStore>,
}

#[async_trait]
impl Handler for DoRun {
    fn kind(&self) -> &'static str {
        RUN
    }

    async fn handle(&self, job: &Job, stop: &Stop) -> Outcome {
        match self.work(job, stop).await {
            // Without it there is no conversation any more, and nothing to do.
            Ok(()) | Err(StoreError::NotFound(_)) => Outcome::Done,
            Err(StoreError::Superseded) if stop.reason() == Some(Reason::HandedOver) => Outcome::Later(Duration::ZERO),
            Err(StoreError::Superseded) => Outcome::Lost,
            Err(error) => Outcome::Failed(error.to_string()),
        }
    }

    async fn give_up(&self, job: &Job) -> StoreResult<()> {
        let ticket = Ticket { run: id(job, RUN_KEY)?, attempt: job.attempt };
        let run = match self.runs.begin(ticket).await {
            Err(StoreError::NotFound(_)) => return Ok(()),
            run => run?,
        };
        if run.status.is_over() {
            return Ok(());
        }
        let end = End { status: RunStatus::Failed, problem: Some(Problem::internal()) };
        self.runs.finish(ticket, &end, self.log.length(run.id).await?, Vec::new()).await
    }
}

impl DoRun {
    async fn work(&self, job: &Job, stop: &Stop) -> StoreResult<()> {
        let ticket = Ticket { run: id(job, RUN_KEY)?, attempt: job.attempt };
        let run = self.runs.begin(ticket).await?;
        if run.status.is_over() {
            return Ok(());
        }
        let position = self.log.length(run.id).await?;
        let already_over = if self.runs.cancel_requested(run.id).await? {
            Some(RunStatus::Cancelled)
        } else {
            (job.idle_for > TOO_LATE).then_some(RunStatus::Interrupted)
        };
        if let Some(status) = already_over {
            let end = End { status, problem: None };
            return self.runs.finish(ticket, &end, position, Vec::new()).await;
        }

        let (recorder, writer) = recorder::open(self.log.clone(), ticket, position, stop.clone());
        let writing = tokio::spawn(writer.write());
        let work = Work { run: &run, ticket, recorder: &recorder, stop };
        let done = tokio::select! {
            done = self.agent.work(&work) => done,
            () = self.obey(run.id, stop) => unreachable!("it waits forever"),
        };
        drop(recorder);
        let position = writing.await.expect("the writer does not panic")?;

        let end = match done {
            Ok(status) => End { status, problem: None },
            // Not the fault of the run. It goes on from here once that is solved.
            Err(AgentError::Store(error)) => return Err(error),
            Err(error) => {
                tracing::warn!(%error, run = %run.id, conversation = %run.conversation_id, "run failed");
                End { status: RunStatus::Failed, problem: Some(error.problem()) }
            }
        };
        let then = what_follows(&run, &end, &self.settings.load().await?);
        self.runs.finish(ticket, &end, position, then).await
    }

    /// Stops the work when the user asks for it. Never returns.
    async fn obey(&self, run: Uuid, stop: &Stop) {
        let mut signals = self.signals.subscribe();
        loop {
            match self.runs.cancel_requested(run).await {
                Ok(true) | Err(StoreError::NotFound(_)) => break stop.now(Reason::User),
                // The work will hear about a database that fails by itself.
                Ok(false) | Err(_) => {}
            }
            signals.wait_for(Signal::Control(run)).await;
        }
        std::future::pending::<()>().await;
    }
}

fn what_follows(run: &Run, end: &End, settings: &Settings) -> Vec<NewJob> {
    if run.kind != RunKind::Answer {
        return Vec::new();
    }
    let title = (end.status == RunStatus::Completed).then(|| title(run.conversation_id));
    title.into_iter().chain([index(settings.linger())]).collect()
}
