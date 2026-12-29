use std::collections::BTreeMap;

use crate::domain::{
    Kind, Problem,
    change::{Change, ListedChange, NewChange},
    conversation::{Compaction, Conversation, ConversationPatch, ConversationSummary, NewConversation},
    file::{Contents, File, NewFile},
    guardrails::{Event, NewEvent},
    meaning::Meaning,
    memory::{Memory, MemoryPatch, NewMemory},
    message::Message,
    settings::Settings,
};
use async_trait::async_trait;
use uuid::Uuid;

use super::Job;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Says what is missing, in one lowercase word.
    #[error("{0} not found")]
    NotFound(&'static str),
    /// The conversation already has a run waiting or in progress.
    #[error("the conversation is busy")]
    Busy,
    /// Another worker has taken this over. Whoever hears it must stop at once,
    /// leaving no trace.
    #[error("taken over by another worker")]
    Superseded,
    /// It may work in a moment.
    #[error("the database is not answering: {0}")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The database refused something, or holds something that makes no sense.
    /// Trying again will not help.
    #[error("the database failed: {0}")]
    Failed(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl StoreError {
    pub fn problem(&self) -> Problem {
        match self {
            Self::NotFound(what) => {
                Problem::new(Kind::NotFound, format!("{what}_not_found"), format!("This {what} does not exist."))
            }
            Self::Busy => Problem::conflict(
                "conversation_busy",
                "This conversation is still being answered. Wait for it to end, or stop it.",
            ),
            Self::Superseded => Problem::internal(),
            Self::Unavailable(cause) => {
                Problem::new(Kind::Unavailable, "database_unavailable", "The database is not answering.").because(cause)
            }
            Self::Failed(cause) => Problem::internal().because(cause),
        }
    }
}

impl From<StoreError> for Problem {
    fn from(error: StoreError) -> Self {
        error.problem()
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

#[async_trait]
pub trait Conversations: Send + Sync {
    async fn create(&self, new: NewConversation) -> StoreResult<Conversation>;
    async fn get(&self, id: Uuid) -> StoreResult<Conversation>;
    async fn by_preview_token(&self, token: Uuid) -> StoreResult<Conversation>;
    /// Pinned first, then the most recent.
    async fn list(&self, limit: u32, offset: u32) -> StoreResult<Vec<ConversationSummary>>;
    /// Looks into titles and messages, whatever the accents and the case. The
    /// most recent first.
    async fn search(&self, query: &str, limit: u32, offset: u32) -> StoreResult<Vec<ConversationSummary>>;
    async fn update(&self, id: Uuid, patch: ConversationPatch) -> StoreResult<Conversation>;
    /// Sets a title unless the user has chosen one.
    async fn suggest_title(&self, id: Uuid, title: &str) -> StoreResult<()>;
    async fn set_compaction(&self, id: Uuid, compaction: &Compaction) -> StoreResult<()>;
    async fn allow_command(&self, id: Uuid, command: &str) -> StoreResult<()>;
    async fn delete(&self, id: Uuid) -> StoreResult<()>;
}

#[async_trait]
pub trait Messages: Send + Sync {
    /// Every message of every branch, oldest first.
    async fn all(&self, conversation: Uuid) -> StoreResult<Vec<Message>>;
    /// The path from the first message down to `leaf`.
    async fn thread(&self, leaf: Uuid) -> StoreResult<Vec<Message>>;
    async fn get(&self, conversation: Uuid, id: Uuid) -> StoreResult<Message>;
}

/// What the user sends along with a message. It belongs to the conversation that
/// it was sent to, and goes away with it.
#[async_trait]
pub trait Files: Send + Sync {
    async fn keep(&self, new: NewFile) -> StoreResult<File>;
    async fn file(&self, id: Uuid) -> StoreResult<File>;
    async fn contents(&self, id: Uuid) -> StoreResult<Contents>;
    /// Writes down what a picture shows.
    async fn describe(&self, id: Uuid, description: &str) -> StoreResult<()>;
}

#[async_trait]
pub trait Changes: Send + Sync {
    async fn record(&self, change: NewChange) -> StoreResult<Uuid>;
    async fn get(&self, id: Uuid) -> StoreResult<Change>;
    async fn list(&self, conversation: Uuid) -> StoreResult<Vec<ListedChange>>;
    async fn mark_reverted(&self, id: Uuid) -> StoreResult<Change>;
}

/// What came of an attempt to keep something.
#[derive(Debug, Clone, PartialEq)]
pub enum Added {
    Kept(Memory),
    KnownAlready,
    /// There is no room for more: see [`MOST`](crate::domain::memory::MOST).
    Full,
}

/// What is known about the user. No two memories say the same.
///
/// What the user deletes or corrects does not come back by itself. It is also
/// taken out of what past conversations were told, and the lessons that are still
/// to be learned are dropped.
#[async_trait]
pub trait Memories: Send + Sync {
    /// The latest first.
    async fn list(&self) -> StoreResult<Vec<Memory>>;
    async fn add(&self, new: NewMemory) -> StoreResult<Added>;
    /// Adds what came out of a lesson, in the place of another one if given.
    /// Refuses with `Superseded` when the job is gone, which means that the
    /// lesson has been dropped.
    async fn learn(&self, job: &Job, new: NewMemory, instead_of: Option<Uuid>) -> StoreResult<()>;
    /// Puts `new` in the place of `old`, which stays for a while only to show
    /// what has changed.
    async fn replace(&self, old: Uuid, new: Uuid) -> StoreResult<()>;
    /// Returns nothing, and changes nothing, if another one says the same. A new
    /// text is what the user says, wherever the old one came from.
    async fn edit(&self, id: Uuid, patch: &MemoryPatch) -> StoreResult<Option<Memory>>;
    /// Those that `model` has not read, with their text.
    async fn unread(&self, model: &str, limit: usize) -> StoreResult<Vec<(Uuid, String)>>;
    /// Changes nothing if the user has corrected the text in the meantime.
    async fn understand(&self, id: Uuid, text: &str, meaning: &Meaning) -> StoreResult<()>;
    /// How close each one is to something else that the same model has read.
    async fn compare(&self, meaning: &Meaning) -> StoreResult<BTreeMap<Uuid, f32>>;
    /// Takes what it had replaced along with it.
    async fn forget(&self, id: Uuid) -> StoreResult<()>;
    async fn forget_all(&self) -> StoreResult<()>;
}

#[async_trait]
pub trait SettingsStore: Send + Sync {
    async fn load(&self) -> StoreResult<Settings>;
    /// If learning about the user is off, also drops the lessons that are still to
    /// be learned, and if no conversation may know about the others, the passages.
    async fn save(&self, settings: &Settings) -> StoreResult<()>;
}

/// What the guardrails have done lately. It goes away with the conversations.
#[async_trait]
pub trait GuardrailLog: Send + Sync {
    async fn record(&self, event: NewEvent) -> StoreResult<()>;
    /// The latest first, or those that came before one of them.
    async fn events(&self, limit: u32, before: Option<Uuid>) -> StoreResult<Vec<Event>>;
    async fn forget_events(&self) -> StoreResult<()>;
}

#[async_trait]
pub trait Health: Send + Sync {
    async fn is_answering(&self) -> bool;
}

#[async_trait]
pub trait Cleaning: Send + Sync {
    /// Deletes what has served its purpose, and ends the runs that nobody is
    /// going to work on. Returns how many things it touched.
    async fn clean(&self) -> StoreResult<u64>;
}
