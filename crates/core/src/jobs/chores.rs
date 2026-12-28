//! Small jobs that keep things tidy or ready.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;

use super::{CLEAN, CONVERSATION_KEY, Handler, LEARN, Outcome, TITLE, WARM_UP, clean, id};
use crate::{
    agent::{AgentError, AgentRuntime},
    memory::{Learner, Lesson},
    ports::{Cleaning, Job, Jobs, ModelError, StoreError},
    stop::{Reason, Stop},
};

/// How long background work stays out of the way after giving its turn.
const OUT_OF_THE_WAY: Duration = Duration::from_secs(20);
/// How often it checks whether the model has been loaded again.
const UNTIL_LOADED: Duration = Duration::from_mins(1);

fn outcome(done: Result<(), AgentError>, stop: &Stop) -> Outcome {
    match (stop.reason(), done) {
        (Some(Reason::Superseded), _) | (None, Err(AgentError::Store(StoreError::Superseded))) => Outcome::Lost,
        (Some(_), _) => Outcome::Later(Duration::ZERO),
        // Somebody deleted it in the meantime.
        (None, Ok(()) | Err(AgentError::Store(StoreError::NotFound(_)))) => Outcome::Done,
        (None, Err(AgentError::Model(ModelError::Preempted))) => Outcome::Later(OUT_OF_THE_WAY),
        (None, Err(AgentError::Model(ModelError::NotLoaded))) => Outcome::Later(UNTIL_LOADED),
        (None, Err(error)) => Outcome::Failed(error.to_string()),
    }
}

pub struct SuggestTitle(pub Arc<AgentRuntime>);

#[async_trait]
impl Handler for SuggestTitle {
    fn kind(&self) -> &'static str {
        TITLE
    }

    async fn handle(&self, job: &Job, stop: &Stop) -> Outcome {
        match id(job, CONVERSATION_KEY) {
            Ok(conversation) => outcome(self.0.suggest_title(conversation, stop).await, stop),
            Err(error) => Outcome::Hopeless(error.to_string()),
        }
    }
}

pub struct Learn(pub Learner);

#[async_trait]
impl Handler for Learn {
    fn kind(&self) -> &'static str {
        LEARN
    }

    async fn handle(&self, job: &Job, stop: &Stop) -> Outcome {
        match serde_json::from_value::<Lesson>(job.payload.clone()) {
            Ok(lesson) => outcome(self.0.learn(job, &lesson, stop).await, stop),
            Err(error) => Outcome::Hopeless(error.to_string()),
        }
    }
}

pub struct WarmUp(pub Arc<AgentRuntime>);

#[async_trait]
impl Handler for WarmUp {
    fn kind(&self) -> &'static str {
        WARM_UP
    }

    async fn handle(&self, job: &Job, stop: &Stop) -> Outcome {
        match id(job, CONVERSATION_KEY) {
            // Whoever asked for it is not waiting any more once this is over.
            Ok(conversation) => match self.0.warm_up(conversation, stop).await {
                _ if stop.reason() == Some(Reason::Superseded) => Outcome::Lost,
                Ok(()) | Err(AgentError::Store(StoreError::NotFound(_))) => Outcome::Done,
                Err(error) => Outcome::Failed(error.to_string()),
            },
            Err(error) => Outcome::Hopeless(error.to_string()),
        }
    }
}

pub struct Clean {
    pub cleaning: Arc<dyn Cleaning>,
    pub jobs: Arc<dyn Jobs>,
}

const EVERY: Duration = Duration::from_hours(1);

#[async_trait]
impl Handler for Clean {
    fn kind(&self) -> &'static str {
        CLEAN
    }

    async fn handle(&self, _: &Job, _: &Stop) -> Outcome {
        let done = async {
            let touched = self.cleaning.clean().await?;
            tracing::debug!(touched, "cleaned up");
            self.jobs.enqueue(clean(EVERY)).await
        };
        done.await.map_or_else(|error| Outcome::Failed(error.to_string()), |()| Outcome::Done)
    }
}
