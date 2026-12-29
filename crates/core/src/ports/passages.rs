use async_trait::async_trait;
use uuid::Uuid;

use super::StoreResult;
use crate::domain::{
    conversation::Conversation,
    meaning::Meaning,
    recall::{Found, Likeness, Passage, Question},
};

/// Where a passage is. One that says something else is another passage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub id: i64,
    pub conversation_id: Uuid,
    pub message_id: Uuid,
}

/// What was said in every conversation, cut in passages. They go away with their
/// conversation, and all of them when the user wants none of it.
#[async_trait]
pub trait Passages: Send + Sync {
    /// The conversations that say something new since they were cut, the latest first.
    async fn outdated(&self) -> StoreResult<Vec<Conversation>>;
    /// Puts these in the place of the ones that a conversation had. Those that say
    /// the same as before stay, with what they mean.
    async fn replace(&self, conversation: &Conversation, passages: &[Passage]) -> StoreResult<()>;
    /// Those that `model` has not read, with their text. The latest first.
    async fn unread(&self, model: &str, limit: usize) -> StoreResult<Vec<(i64, String)>>;
    async fn understand(&self, id: i64, meaning: &Meaning) -> StoreResult<()>;
    /// What each of them has of a question.
    async fn compare(&self, question: &Question) -> StoreResult<Vec<(Place, Likeness)>>;
    /// In the order given, but for those that are gone.
    async fn read(&self, ids: &[i64]) -> StoreResult<Vec<Found>>;
}
