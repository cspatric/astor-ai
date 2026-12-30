//! Background work, and the worker that runs it.
//!
//! A new kind of work is a new [`Handler`]. The worker does not need to know
//! about it, and neither does the queue. Only jobs that are about a run or a
//! conversation say so, under [`RUN_KEY`] or [`CONVERSATION_KEY`]: the store
//! deletes the jobs of a conversation along with it, and ends a run whose job is
//! gone.

mod chores;
mod run;
mod worker;

use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use uuid::Uuid;

pub use chores::{Clean, Index, Learn, SuggestTitle, WarmUp};
pub use run::DoRun;
pub use worker::{Timing, Worker};

use crate::{
    domain::conversation::{Upcoming, Within},
    memory::Lesson,
    ports::{Job, Lane, NewJob, StoreError, StoreResult},
    stop::Stop,
};

/// What became of a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// This is not the moment, and nothing went wrong.
    Later(Duration),
    /// It went wrong, and may go better another time.
    Failed(String),
    /// It went wrong, and always will.
    Hopeless(String),
    /// Somebody else has it now.
    Lost,
}

#[async_trait]
pub trait Handler: Send + Sync {
    /// The kind of job it does.
    fn kind(&self) -> &'static str;
    /// A job may come back after being half done, so it has to be safe to do it
    /// again.
    async fn handle(&self, job: &Job, stop: &Stop) -> Outcome;
    /// The last word on a job that failed too many times. It is said again
    /// later if it fails too.
    async fn give_up(&self, _job: &Job) -> StoreResult<()> {
        Ok(())
    }
}

/// Where the payload of a job has the id of its run.
pub const RUN_KEY: &str = "run";
/// Where the payload of a job has the id of its conversation. An [`Upcoming`]
/// message has it there too.
pub const CONVERSATION_KEY: &str = "conversation";

/// The kind of job that learns about the user. The store drops them when the
/// user wants something forgotten.
pub const LEARN: &str = "learn";

const RUN: &str = "run";
const TITLE: &str = "title";
const WARM_UP: &str = "warm_up";
const INDEX: &str = "index";
const CLEAN: &str = "clean";

/// Answers a message, or does whatever else the run is for.
pub fn run(id: Uuid) -> NewJob {
    NewJob {
        kind: RUN,
        lane: Lane::Interactive,
        payload: json!({ RUN_KEY: id }),
        delay: Duration::ZERO,
        max_failures: 3,
        unique_key: None,
    }
}

/// Gives a conversation a better name than its first words.
pub fn title(conversation: Uuid) -> NewJob {
    of_conversation(TITLE, Lane::Background, conversation, Duration::ZERO)
}

/// Picks up what a message says about the user, when they have moved on. Only
/// the last version of a message counts, if they change it before that: its
/// lesson takes the place of the others, even with nothing in it.
pub fn learn(lesson: &Lesson) -> NewJob {
    let place = lesson.after.map_or_else(|| "start".to_owned(), |id| id.to_string());
    NewJob {
        kind: LEARN,
        lane: Lane::Background,
        payload: json!(lesson),
        delay: Duration::from_secs(30),
        max_failures: 3,
        unique_key: Some(format!("{LEARN}:{}:{place}", lesson.conversation)),
    }
}

/// Gets a model ready to answer this message.
pub fn warm_up(message: &Upcoming) -> NewJob {
    let within = match &message.within {
        Within::Conversation(id) => id.to_string(),
        Within::New(_) => "new".to_owned(),
    };
    NewJob {
        kind: WARM_UP,
        lane: Lane::Interactive,
        payload: json!(message),
        delay: Duration::ZERO,
        max_failures: 1,
        unique_key: Some(format!("{WARM_UP}:{within}")),
    }
}

/// Gets what was said ready to be found by what it means. The model that answers may
/// have left no room for a small one next to it, so this waits until it is gone:
/// `linger` after the last thing that it does, which may be to learn something.
pub fn index(linger: Duration) -> NewJob {
    NewJob {
        kind: INDEX,
        lane: Lane::Background,
        payload: json!({}),
        delay: linger + Duration::from_secs(30),
        max_failures: 3,
        unique_key: Some(INDEX.to_owned()),
    }
}

/// Throws away what has served its purpose.
pub fn clean(delay: Duration) -> NewJob {
    NewJob {
        kind: CLEAN,
        lane: Lane::Background,
        payload: json!({}),
        delay,
        max_failures: 5,
        unique_key: Some(CLEAN.to_owned()),
    }
}

/// The keys of the jobs that get the model ready for this conversation, or for any.
pub fn warm_ups(conversation: Option<Uuid>) -> String {
    format!("{WARM_UP}:{}", conversation.map_or_else(String::new, |id| id.to_string()))
}

fn of_conversation(kind: &'static str, lane: Lane, conversation: Uuid, delay: Duration) -> NewJob {
    NewJob {
        kind,
        lane,
        payload: json!({ CONVERSATION_KEY: conversation }),
        delay,
        max_failures: 5,
        unique_key: Some(format!("{kind}:{conversation}")),
    }
}

/// The id that the payload of a job has under this name.
fn id(job: &Job, name: &str) -> StoreResult<Uuid> {
    let id = job.payload.get(name).and_then(|id| serde_json::from_value(id.clone()).ok());
    id.ok_or_else(|| StoreError::Failed(format!("job {} has no {name}", job.id).into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        conversation::{Effort, Mode, NewConversation},
        message::Block,
    };

    #[test]
    fn a_job_that_gets_ready_says_for_which_conversation() {
        let new = NewConversation {
            title: "New".into(),
            model: "auto".into(),
            workspace: "/x".into(),
            mode: Mode::Ask,
            effort: Effort::Low,
        };
        let id = Uuid::from_u128(7);
        for (within, key, conversation) in [
            (Within::Conversation(id), warm_ups(Some(id)), json!(id)),
            (Within::New(new), format!("{WARM_UP}:new"), json!(null)),
        ] {
            let content = vec![Block::Text { text: "Fix the".into() }];
            let message = Upcoming { within, content, pasted: Vec::new(), notes: Some("<voice>".into()) };
            let job = warm_up(&message);
            assert_eq!(job.unique_key, Some(key));
            assert_eq!(job.payload.get(CONVERSATION_KEY).unwrap_or(&json!(null)), &conversation, "it goes with it");
            assert_eq!(serde_json::from_value::<Upcoming>(job.payload).unwrap(), message);
        }
    }
}
