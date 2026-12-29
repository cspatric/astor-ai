use async_trait::async_trait;
use uuid::Uuid;

use super::{NewJob, StoreResult};
use crate::domain::{
    Problem,
    memory::MemoryChanges,
    message::{Block, Message, NewMessage},
    run::{Decision, Run, RunEvent, RunKind, RunStatus},
};

/// Proof of being the one who works on a run. Every write that a run makes
/// carries it, and is refused once somebody has a newer one: a worker that
/// froze and came back can do no harm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    pub run: Uuid,
    pub attempt: i32,
}

/// Something to answer, and all that has to be saved with it.
#[derive(Debug, Clone)]
pub struct NewRun {
    pub id: Uuid,
    pub conversation: Uuid,
    pub kind: RunKind,
    pub start: Start,
}

#[derive(Debug, Clone)]
pub enum Start {
    /// A new message from the user, what it changes in what is known about them,
    /// and a title if it is the first one.
    Message { message: Box<NewMessage>, memory: MemoryChanges, title: Option<String> },
    /// A message already there, which becomes the end of the visible thread.
    /// Its notes change when `notes` is present.
    Again { message: Uuid, notes: Option<Option<String>> },
    /// The conversation as it is.
    AsItIs,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq)]
pub struct End {
    pub status: RunStatus,
    pub problem: Option<Problem>,
}

#[async_trait]
pub trait Runs: Send + Sync {
    /// Saves everything and puts the jobs in the queue, all or nothing. Refuses
    /// with `Busy` when the conversation already has an active run. A job takes
    /// the place of another one with its key, even if somebody is working on it.
    /// Returns the message, when there is a new one.
    async fn start(&self, run: NewRun, jobs: Vec<NewJob>) -> StoreResult<Option<Message>>;
    async fn get(&self, id: Uuid) -> StoreResult<Run>;
    async fn last(&self, conversation: Uuid) -> StoreResult<Option<Run>>;
    /// Whether anything is being answered, or waits to be.
    async fn any_active(&self) -> StoreResult<bool>;
    /// Asks for a run to stop. One that nobody has started ends right here.
    async fn request_cancel(&self, id: Uuid) -> StoreResult<()>;
    async fn cancel_requested(&self, id: Uuid) -> StoreResult<bool>;

    /// Takes a run over from whoever had it before. One that has already ended
    /// comes back as it is.
    async fn begin(&self, ticket: Ticket) -> StoreResult<Run>;
    /// Adds a message and makes it the end of the visible thread.
    async fn append(&self, ticket: Ticket, message: NewMessage) -> StoreResult<Message>;
    /// Ends the run, writes the last event after position `after` of its log,
    /// and puts the jobs that follow in the queue, all or nothing.
    async fn finish(&self, ticket: Ticket, end: &End, after: i32, then: Vec<NewJob>) -> StoreResult<()>;
}

/// What is known about a call before it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Attempted {
    /// It is safe to run it now.
    Never,
    /// It was started, and nobody knows how it ended.
    Unknown,
    Finished(Box<Block>),
}

/// The record of each call that a run makes: whether it was allowed, whether it
/// began, and how it ended. It is what keeps a command from running twice.
#[async_trait]
pub trait Calls: Send + Sync {
    /// Asks the user. Returns the answer if there is one already.
    async fn ask(&self, ticket: Ticket, tool_use_id: &str) -> StoreResult<Option<Decision>>;
    /// Only the first answer to a question counts: tells whether this was it.
    async fn decide(&self, run: Uuid, tool_use_id: &str, decision: &Decision) -> StoreResult<bool>;
    async fn decision(&self, run: Uuid, tool_use_id: &str) -> StoreResult<Option<Decision>>;
    async fn look(&self, run: Uuid, tool_use_id: &str) -> StoreResult<Attempted>;
    /// Marks the call as started, before it does anything.
    async fn start(&self, ticket: Ticket, tool_use_id: &str) -> StoreResult<()>;
    async fn finish(&self, ticket: Ticket, tool_use_id: &str, result: &Block) -> StoreResult<()>;
}

/// Part of the log of a run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogPage {
    /// Each with its position, which starts at 1, as JSON.
    pub events: Vec<(i32, String)>,
    /// The run has ended: nothing will come after these.
    pub closed: bool,
}

/// What happened in a run, for pages to follow live and to catch up with. It is
/// kept for a while after the end; the messages tell the rest of the story.
#[async_trait]
pub trait RunLog: Send + Sync {
    /// The position of the last event, or 0.
    async fn length(&self, run: Uuid) -> StoreResult<i32>;
    async fn append(&self, ticket: Ticket, after: i32, events: &[RunEvent]) -> StoreResult<()>;
    async fn read(&self, run: Uuid, after: i32) -> StoreResult<LogPage>;
}
