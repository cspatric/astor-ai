//! Remembering what was said in other conversations.
//!
//! What was said is cut in passages when somebody looks for something, which takes
//! no time. A small model reads them later, one by one, so that they can be found
//! by what they mean. Until then, and without that model, their words are enough to
//! find many of them. Before the model that answers gets to read any, another small one
//! leaves out those that only look alike.

use std::{collections::HashSet, sync::Arc, time::Duration};

use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    agent::AgentError,
    domain::{
        conversation::{Conversation, ConversationSummary},
        meaning::Meaning,
        recall::{Found, Question, passages},
    },
    ports::{Embedder, Memories, Messages, Passages, Place, Reranker, Runs, SettingsStore, Side, StoreResult},
};

/// What the small model is told that a text is for. The few words of a search are
/// not a question, and it finds a lot more with them when it knows.
const TO_ANSWER: &str = "Given a question, find the passages of earlier conversations that answer it";
const TO_LIST: &str = "Given a few words typed in a search box, find the conversations about them";

/// For it to read that text. Somebody is waiting, and there are always the words.
const PATIENCE: Duration = Duration::from_secs(10);

/// Passages that the model that answers gets to read.
const MOST_FOUND: usize = 5;
/// What is less likely than this to answer the question is about something else. Low,
/// because leaving out the answer is worse than reading a passage in vain.
const HARDLY: f32 = 0.01;
/// Conversations in a list.
const MOST_RELATED: usize = 10;
/// Whoever types a search is likely to change it.
const WHILE_TYPING: Duration = Duration::from_secs(30);

/// Passages read in one go. Few, because whoever comes in the middle has to wait
/// until the memory that this takes is free again.
const BATCH: usize = 4;
/// Enough for a day of talking. What was said before that goes little by little.
const MOST_BATCHES: usize = 20;
const UNTIL_THE_NEXT: Duration = Duration::from_secs(10);

pub struct Recall {
    pub passages: Arc<dyn Passages>,
    pub memories: Arc<dyn Memories>,
    pub messages: Arc<dyn Messages>,
    pub runs: Arc<dyn Runs>,
    pub settings: Arc<dyn SettingsStore>,
    pub embedder: Arc<dyn Embedder>,
    pub reranker: Arc<dyn Reranker>,
}

/// Something for the small model to read.
#[derive(Clone, Copy)]
enum Unread {
    Memory(Uuid),
    Passage(i64),
}

impl Recall {
    /// What was said in other conversations that may answer a question, the best
    /// first. It is for the model that works on `reader`, which still has what was
    /// said there, but for what a summary took the place of.
    pub async fn find(&self, question: &str, reader: &Conversation) -> StoreResult<Vec<Found>> {
        self.cut().await?;
        // The memory belongs to the model that is waiting for this.
        let meaning = read(self.embedder.as_ref(), TO_ANSWER, question, PATIENCE, Duration::ZERO).await;
        let asked = Question::new(question, meaning);
        let summarized = |message| reader.compaction.as_ref().is_some_and(|compaction| message <= compaction.upto);
        let mut compared = self.passages.compare(&asked).await?;
        compared.retain(|(place, _)| place.conversation_id != reader.id || summarized(place.message_id));
        let found = self.fetch(asked.best(compared).into_iter().take(MOST_FOUND)).await?;
        Ok(self.refine(question, found).await)
    }

    /// Leaves out what is about something else, and puts first what is most likely to
    /// answer the question. Without the model that tells, or if it takes too long,
    /// everything stays as it was found.
    async fn refine(&self, question: &str, found: Vec<Found>) -> Vec<Found> {
        if found.is_empty() {
            return found;
        }
        let texts: Vec<String> = found.iter().map(|one| one.passage.in_full(&one.conversation.title)).collect();
        let rated = self.reranker.rate(TO_ANSWER, question, &texts, Duration::ZERO);
        let chances = match timeout(PATIENCE, rated).await {
            Ok(Ok(chances)) if chances.len() == found.len() => chances,
            Ok(Err(error)) => {
                tracing::debug!(%error, "nobody can tell which of these answers the question");
                return found;
            }
            _ => return found,
        };
        let mut rated: Vec<(f32, Found)> = chances.into_iter().zip(found).collect();
        rated.retain(|(chance, _)| *chance >= HARDLY);
        rated.sort_by(|(one, _), (other, _)| other.total_cmp(one));
        rated.into_iter().map(|(_, found)| found).collect()
    }

    /// Conversations about what somebody is looking for, in whatever words, besides
    /// the ones that they have found already. None without the small model, or while
    /// an answer is being written, which needs the computer for itself.
    pub async fn related(&self, query: &str, found: &[ConversationSummary]) -> StoreResult<Vec<ConversationSummary>> {
        if !self.settings.load().await?.recall_conversations || self.runs.any_active().await? {
            return Ok(Vec::new());
        }
        let Some(meaning) = read(self.embedder.as_ref(), TO_LIST, query, PATIENCE, WHILE_TYPING).await else {
            return Ok(Vec::new());
        };
        self.cut().await?;
        let question = Question::new(query, Some(meaning));
        let compared = self.passages.compare(&question).await?;
        let mut seen: HashSet<Uuid> = found.iter().map(|conversation| conversation.id).collect();
        let best = question.best(compared).into_iter().filter(|place| seen.insert(place.conversation_id));
        Ok(self.fetch(best.take(MOST_RELATED)).await?.into_iter().map(Found::in_a_list).collect())
    }

    /// Has the small model read what it has not read yet, the latest first. What does
    /// not fit in a while is left for the next time.
    pub async fn catch_up(&self) -> Result<(), AgentError> {
        if self.settings.load().await?.recall_conversations {
            self.cut().await?;
        }
        for batch in 1..=MOST_BATCHES {
            let mut unread = self.unread(BATCH + 1).await?;
            let is_last = unread.len() <= BATCH || batch == MOST_BATCHES;
            unread.truncate(BATCH);
            // The end of whatever is being answered brings this back.
            if unread.is_empty() || self.runs.any_active().await? {
                break;
            }
            let (ids, texts): (Vec<Unread>, Vec<String>) = unread.into_iter().unzip();
            let linger = if is_last { Duration::ZERO } else { UNTIL_THE_NEXT };
            let vectors = self.embedder.embed(&texts, Side::Document, linger).await?;
            for ((id, text), vector) in ids.into_iter().zip(&texts).zip(vectors) {
                let meaning = Meaning { model: self.embedder.name().to_owned(), vector };
                match id {
                    Unread::Memory(id) => self.memories.understand(id, text, &meaning).await?,
                    Unread::Passage(id) => self.passages.understand(id, &meaning).await?,
                }
            }
            if is_last {
                break;
            }
        }
        Ok(())
    }

    /// What is known about the user goes first, since it is short and matters more.
    async fn unread(&self, limit: usize) -> StoreResult<Vec<(Unread, String)>> {
        let model = self.embedder.name();
        let memories = self.memories.unread(model, limit).await?;
        let passages = self.passages.unread(model, limit - memories.len()).await?;
        let memories = memories.into_iter().map(|(id, text)| (Unread::Memory(id), text));
        Ok(memories.chain(passages.into_iter().map(|(id, text)| (Unread::Passage(id), text))).collect())
    }

    async fn cut(&self) -> StoreResult<()> {
        for conversation in self.passages.outdated().await? {
            let Some(leaf) = conversation.active_leaf_id else { continue };
            let thread = self.messages.thread(leaf).await?;
            self.passages.replace(&conversation, &passages(&thread)).await?;
        }
        Ok(())
    }

    async fn fetch(&self, places: impl Iterator<Item = Place>) -> StoreResult<Vec<Found>> {
        self.passages.read(&places.map(|place| place.id).collect::<Vec<_>>()).await
    }
}

/// What a text means that looks for others. Nothing without the small model, or if
/// it takes too long: whoever waits for this has to go on.
pub(crate) async fn read(
    embedder: &dyn Embedder,
    task: &str,
    text: &str,
    patience: Duration,
    linger: Duration,
) -> Option<Meaning> {
    if text.trim().is_empty() {
        return None;
    }
    let texts = [text.to_owned()];
    match timeout(patience, embedder.embed(&texts, Side::Query { task }, linger)).await {
        Ok(Ok(mut vectors)) => Some(Meaning { model: embedder.name().to_owned(), vector: vectors.pop()? }),
        Ok(Err(error)) => {
            tracing::debug!(%error, "nobody can tell what this means");
            None
        }
        Err(_) => None,
    }
}
