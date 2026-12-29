use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    agent::AgentError,
    domain::{
        memory::{
            COMPARE, Compared, Fact, Lexicon, MOST, Memory, MemoryPatch, NewMemory, Origin, Picked, Relation, Sieve,
            comparison, how_to_pick, related, said,
        },
        model::Model,
        prompt::{Message, StopReason, plain_text},
    },
    ports::{
        Conversations, Job, LanguageModel, Memories, Messages, ModelError, Purpose, Request, SettingsStore, StoreError,
        StoreResult, Urgency,
    },
    router::{Asked, Router},
    stop::Stop,
};

/// What to look at after a message, once there is time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lesson {
    pub conversation: Uuid,
    /// What came before the message that it is about, if anything did.
    #[serde(default)]
    pub after: Option<Uuid>,
    /// What the user wrote, if some of it may be about them.
    pub said: String,
    /// Memories that they asked for, still to be compared with the others.
    pub told: Vec<Uuid>,
}

impl Lesson {
    pub fn is_empty(&self) -> bool {
        self.said.is_empty() && self.told.is_empty()
    }
}

/// Picks up what the user says about themselves. A model points at sentences,
/// and the [`Sieve`] decides.
pub struct Learner {
    pub conversations: Arc<dyn Conversations>,
    pub messages: Arc<dyn Messages>,
    pub memories: Arc<dyn Memories>,
    pub settings: Arc<dyn SettingsStore>,
    pub router: Arc<Router>,
    pub model: Arc<dyn LanguageModel>,
    pub sieve: Arc<Sieve>,
    /// Each one brings examples in its language.
    pub lexicons: Arc<[Lexicon]>,
}

/// A question whose answer is data, for when the model has nothing else to do.
pub fn ask_for(model: &Model, system: String, question: String, format: Value) -> Request {
    Request {
        model: model.id.clone(),
        context_window: model.context_window,
        system: Some(system),
        messages: vec![Message::user(question)],
        max_tokens: 300,
        temperature: Some(0.0),
        format: Some(format),
        urgency: Urgency::Background,
        purpose: Purpose::Chore,
        ..Request::default()
    }
}

/// More than this would be a sign that something is wrong.
const MOST_IN_A_DAY: usize = 10;

impl Learner {
    pub async fn learn(&self, job: &Job, lesson: &Lesson, stop: &Stop) -> Result<(), AgentError> {
        if lesson.is_empty() {
            return Ok(());
        }
        // What was said in a conversation that is gone is gone too.
        let conversation = self.conversations.get(lesson.conversation).await?;
        let settings = self.settings.load().await?;
        if !settings.learn_about_me {
            return Ok(());
        }
        if self.was_declined(lesson).await? {
            for id in &lesson.told {
                match self.memories.forget(*id).await {
                    Ok(()) | Err(StoreError::NotFound(_)) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            return Ok(());
        }
        // Exactly the one that is in memory, or it would have to be loaded again.
        let thread = match conversation.active_leaf_id {
            Some(leaf) => self.messages.thread(leaf).await?,
            None => Vec::new(),
        };
        let asked = Asked { conversation: &conversation, thread: &thread, settings: &settings };
        let model = self.router.find(&asked).await?;
        for id in &lesson.told {
            self.settle(&model, *id, stop).await?;
        }
        let promising = self.sieve.promising(&lesson.said);
        if promising.is_empty() {
            return Ok(());
        }
        // The model reads the whole message, since the rest of it may say that
        // these are somebody else's words.
        let instructions = how_to_pick(&self.lexicons);
        let picked: Option<Picked> = self.ask(&model, instructions, said(&lesson.said), Picked::format(), stop).await?;
        for fact in picked.map_or_default(|picked| picked.facts) {
            if let Some((mut new, instead_of)) = self.consider(&model, &fact, &promising, stop).await? {
                new.conversation_id = Some(lesson.conversation);
                self.memories.learn(job, new, instead_of).await?;
            }
        }
        Ok(())
    }

    /// Whether a guardrail declined the message, which is then better forgotten.
    async fn was_declined(&self, lesson: &Lesson) -> StoreResult<bool> {
        let messages = self.messages.all(lesson.conversation).await?;
        let mut versions = messages.iter().filter(|message| message.parent_id == lesson.after && message.is_request());
        let Some(last) = versions.next_back() else { return Ok(false) };
        Ok(messages.iter().any(|message| message.parent_id == Some(last.id) && message.declines_the_question()))
    }

    /// Makes a memory of what a model pointed at, if it deserves it. Also says
    /// which other one is out of date because of it.
    async fn consider(
        &self,
        model: &Model,
        fact: &Fact,
        promising: &[String],
        stop: &Stop,
    ) -> Result<Option<(NewMemory, Option<Uuid>)>, AgentError> {
        let Some(kind) = fact.kind.of_memory() else { return Ok(None) };
        let (text, sentence) = match self.sieve.keep(fact, promising) {
            Ok(found) => found,
            Err(reason) => {
                tracing::debug!(%reason, "not worth remembering");
                return Ok(None);
            }
        };
        let known = self.memories.list().await?;
        let yesterday = Timestamp::now() - SignedDuration::from_hours(24);
        let lately = known.iter().filter(|m| m.origin == Origin::Learned && m.created_at > yesterday).count();
        if known.len() >= MOST || lately >= MOST_IN_A_DAY {
            return Ok(None);
        }
        let related = related(&known, &text, Some(kind));
        let compared = if related.is_empty() { None } else { self.compare(model, &related, &text, stop).await? };
        let old = compared.and_then(|compared| compared.with(&related));
        if matches!(old, Some((_, Relation::Repeats))) {
            return Ok(None);
        }
        let evidence = sentence.filter(|sentence| *sentence != text);
        let (id, origin) = (Uuid::now_v7(), Origin::Learned);
        let new = NewMemory { id, kind, text, origin, evidence, conversation_id: None };
        Ok(Some((new, old.map(|(old, _)| old.id))))
    }

    /// Finds the place, among everything else, of something that the user asked
    /// for. It is kept already, and stays even if it says less than another.
    async fn settle(&self, model: &Model, id: Uuid, stop: &Stop) -> Result<(), AgentError> {
        let mut known = self.memories.list().await?;
        let Some(at) = known.iter().position(|memory| memory.id == id) else { return Ok(()) };
        let new = known.remove(at);
        let related = related(&known, &new.text, None);
        let Some(compared) = self.compare(model, &related, &new.text, stop).await? else { return Ok(()) };
        if compared.kind != new.kind {
            self.memories.edit(id, &MemoryPatch { kind: Some(compared.kind), text: None }).await?;
        }
        if let Some((old, _)) = compared.with(&related) {
            self.memories.replace(old.id, id).await?;
        }
        Ok(())
    }

    async fn compare(
        &self,
        model: &Model,
        known: &[&Memory],
        new: &str,
        stop: &Stop,
    ) -> Result<Option<Compared>, AgentError> {
        self.ask(model, COMPARE.to_owned(), comparison(known, new), Compared::format(known.len()), stop).await
    }

    /// Returns nothing when the model did not answer as it should.
    async fn ask<T: DeserializeOwned>(
        &self,
        model: &Model,
        system: String,
        question: String,
        format: Value,
        stop: &Stop,
    ) -> Result<Option<T>, AgentError> {
        let linger = self.settings.load().await?.linger();
        let question = Request { linger, ..ask_for(model, system, question, format) };
        let written = self.model.complete(question, stop.token(), &mut |_| {}).await?;
        if written.stop_reason == StopReason::Cancelled {
            return Err(ModelError::Preempted.into());
        }
        Ok(serde_json::from_str(&plain_text(&written.blocks)).ok())
    }
}
