//! What a person can ask of a conversation.

use std::sync::Arc;

use uuid::Uuid;

use crate::{
    domain::{
        Kind, Problem,
        budget::Budget,
        change::Change,
        conversation::{
            AUTO, Conversation, ConversationPatch, Effort, Mode, NewConversation, Upcoming, Within, is_for_astor,
        },
        memory::own_words,
        message::{Block, Message, NewMessage},
        notes::{self, Notes},
        prompt::{PICTURE_LENGTH, Role},
        run::{Decision, RunKind},
        settings::Settings,
        title,
    },
    jobs,
    memory::MemoryEngine,
    ports::{
        Calls, Changes, Conversations, Jobs, Messages, ModelError, Models, NewJob, NewRun, Runs, SettingsStore, Start,
        StoreError, Workspace,
    },
};

pub struct ConversationService {
    conversations: Arc<dyn Conversations>,
    messages: Arc<dyn Messages>,
    runs: Arc<dyn Runs>,
    calls: Arc<dyn Calls>,
    changes: Arc<dyn Changes>,
    settings: Arc<dyn SettingsStore>,
    jobs: Arc<dyn Jobs>,
    models: Arc<dyn Models>,
    workspace: Arc<dyn Workspace>,
    memory: Arc<MemoryEngine>,
}

/// For a new conversation. What is missing comes from the settings.
#[derive(Debug, Default)]
pub struct Choices {
    pub model: Option<String>,
    pub workspace: Option<String>,
    pub mode: Option<Mode>,
    pub effort: Option<Effort>,
}

#[derive(Debug)]
pub struct Outgoing {
    pub content: Vec<Block>,
    /// Pieces of the text that came from somewhere else. They are not something
    /// that the user says.
    pub pasted: Vec<String>,
    pub place: Place,
    /// Said out loud, so the answer should be good to hear.
    pub spoken: bool,
}

/// What there is of a message that is still being written.
#[derive(Debug, Default)]
pub struct Draft {
    pub content: Vec<Block>,
    pub pasted: Vec<String>,
    pub spoken: bool,
}

/// Where a new message goes in the tree.
#[derive(Debug, Default)]
pub enum Place {
    #[default]
    End,
    /// After this message, or at the start of the conversation.
    After(Option<Uuid>),
}

#[derive(Debug)]
pub struct Started {
    pub run: Uuid,
    pub message: Option<Message>,
}

impl ConversationService {
    pub fn new<S>(
        store: &Arc<S>,
        models: Arc<dyn Models>,
        workspace: Arc<dyn Workspace>,
        memory: Arc<MemoryEngine>,
    ) -> Self
    where
        S: Conversations + Messages + Runs + Calls + Changes + SettingsStore + Jobs + 'static,
    {
        Self {
            conversations: store.clone(),
            messages: store.clone(),
            runs: store.clone(),
            calls: store.clone(),
            changes: store.clone(),
            settings: store.clone(),
            jobs: store.clone(),
            models,
            workspace,
            memory,
        }
    }

    pub async fn create(&self, choices: Choices) -> Result<Conversation, Problem> {
        Ok(self.conversations.create(self.settle(choices).await?).await?)
    }

    async fn settle(&self, choices: Choices) -> Result<NewConversation, Problem> {
        let settings = self.settings.load().await?;
        let model = match choices.model.or(settings.default_model) {
            Some(id) if !is_for_astor(&id) => self.models.find(&id).await?.id,
            _ if self.models.installed().await?.is_empty() => return Err(ModelError::NoneInstalled.into()),
            choice => choice.unwrap_or_else(|| AUTO.to_owned()),
        };
        // Asking for the listing both checks the folder and resolves its path.
        let workspace = self.workspace.folders(&choices.workspace.unwrap_or_default()).await?;
        Ok(NewConversation {
            title: title::UNTITLED.to_owned(),
            model,
            workspace: workspace.path,
            mode: choices.mode.unwrap_or(settings.default_mode),
            effort: choices.effort.unwrap_or(settings.default_effort),
        })
    }

    pub async fn change(&self, id: Uuid, mut patch: ConversationPatch) -> Result<Conversation, Problem> {
        if let Some(title) = &mut patch.title {
            *title = title.trim().chars().take(title::LONGEST).collect();
            if title.is_empty() {
                return Err(Problem::invalid("title_empty", "The title cannot be empty."));
            }
        }
        if let Some(model) = patch.model.as_mut().filter(|model| !is_for_astor(model)) {
            *model = self.models.find(model).await?.id;
        }
        if let Some(workspace) = &mut patch.workspace {
            *workspace = self.workspace.folders(workspace).await?.path;
        }
        // An answer goes on from the thread and in the folder where it started.
        let would_disturb = patch.active_leaf_id.is_some() || patch.workspace.is_some();
        if would_disturb && self.conversations.get(id).await?.run_id.is_some() {
            return Err(StoreError::Busy.into());
        }
        Ok(self.conversations.update(id, patch).await?)
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), Problem> {
        if let Some(run) = self.conversations.get(id).await?.run_id {
            self.runs.request_cancel(run).await?;
        }
        Ok(self.conversations.delete(id).await?)
    }

    pub async fn send(&self, id: Uuid, outgoing: Outgoing) -> Result<Started, Problem> {
        let content = tidy(outgoing.content);
        if content.is_empty() {
            return Err(Problem::invalid("message_empty", "The message is empty."));
        }
        let conversation = self.conversations.get(id).await?;
        if conversation.run_id.is_some() {
            return Err(StoreError::Busy.into());
        }
        self.check_size(&conversation, &content).await?;

        let (parent, versions) = match outgoing.place {
            Place::End => (conversation.active_leaf_id, Vec::new()),
            Place::After(parent) => (parent, self.versions(id, parent).await?),
        };
        let thread = match parent {
            Some(parent) => {
                self.messages.get(id, parent).await?;
                self.messages.thread(parent).await?
            }
            None => Vec::new(),
        };
        // An earlier version may have the same pieces, and whoever sends this one
        // may not know any more that they were pasted.
        let earlier = versions.iter().flat_map(|version| &version.pasted);
        let pasted: Vec<String> = earlier.chain(&outgoing.pasted).cloned().collect();
        let heard = self.memory.hear(id, parent, &own_words(texts(&content), &pasted)).await?;
        let notes = self.notes(&conversation, &thread, heard.note, outgoing.spoken).await;
        let is_untitled = thread.is_empty() || conversation.title == title::UNTITLED;
        let title = title::provisional(&content).filter(|_| is_untitled);
        let message = NewMessage { notes, pasted: outgoing.pasted, ..NewMessage::from_user(parent, content) };
        let start = Start::Message { message: Box::new(message), memory: heard.changes, title };
        let is_worth_it = !heard.lesson.is_empty() || !versions.is_empty();
        self.start(id, RunKind::Answer, start, is_worth_it.then(|| jobs::learn(&heard.lesson))).await
    }

    /// What goes along with a message, after this thread.
    async fn notes(
        &self,
        conversation: &Conversation,
        thread: &[Message],
        memories: Option<String>,
        spoken: bool,
    ) -> Option<String> {
        let workspace = self.describe_workspace(thread, &conversation.workspace).await;
        Notes { workspace, memories, voice: notes::voice(thread, spoken), effort: conversation.effort }.write()
    }

    /// The messages whose place would be taken by a new one after `parent`.
    async fn versions(&self, conversation: Uuid, parent: Option<Uuid>) -> Result<Vec<Message>, Problem> {
        let mut messages = self.messages.all(conversation).await?;
        messages.retain(|message| message.parent_id == parent && message.is_request());
        Ok(messages)
    }

    /// Answers a message of the user again, as another branch. Without one, the
    /// last of the conversation.
    pub async fn answer_again(&self, id: Uuid, from: Option<Uuid>) -> Result<Started, Problem> {
        let conversation = self.conversations.get(id).await?;
        let Some(from) = from.or(conversation.active_leaf_id) else {
            return Err(Problem::invalid("conversation_empty", "The conversation has no messages yet."));
        };
        let message = self.messages.get(id, from).await?;
        if message.role != Role::User {
            return Err(Problem::invalid("not_a_request", "Only a message from the user can be answered."));
        }
        let notes = message.is_request().then(|| notes::change_effort(message.notes.as_deref(), conversation.effort));
        self.start(id, RunKind::Answer, Start::Again { message: from, notes }, None).await
    }

    /// Frees room in the context without waiting for it to fill up.
    pub async fn compact(&self, id: Uuid) -> Result<Started, Problem> {
        self.start(id, RunKind::Compact, Start::AsItIs, None).await
    }

    async fn start(
        &self,
        conversation: Uuid,
        kind: RunKind,
        start: Start,
        later: Option<NewJob>,
    ) -> Result<Started, Problem> {
        let run = Uuid::now_v7();
        let jobs = [jobs::run(run)].into_iter().chain(later).collect();
        let message = self.runs.start(NewRun { id: run, conversation, kind, start }, jobs).await?;
        Ok(Started { run, message })
    }

    /// Gets a model ready to answer a message that is still being written, or said.
    pub async fn warm_up(&self, id: Uuid, draft: Draft) -> Result<(), Problem> {
        let conversation = self.conversations.get(id).await?;
        if conversation.run_id.is_some() {
            return Ok(());
        }
        self.get_ready(Within::Conversation(id), &conversation, draft).await
    }

    /// The same for a message that a new conversation begins with. The conversation is
    /// not there until the message is.
    pub async fn warm_up_new(&self, choices: Choices, draft: Draft) -> Result<(), Problem> {
        let new = self.settle(choices).await?;
        self.get_ready(Within::New(new.clone()), &new.imagined(), draft).await
    }

    async fn get_ready(&self, within: Within, conversation: &Conversation, draft: Draft) -> Result<(), Problem> {
        let Draft { content, pasted, spoken } = draft;
        let parent = conversation.active_leaf_id;
        let thread = match parent {
            Some(leaf) => self.messages.thread(leaf).await?,
            None => Vec::new(),
        };
        // It is said again once the message is there, and nothing is kept until then.
        let heard = self.memory.hear(conversation.id, parent, &own_words(texts(&content), &pasted)).await?;
        let notes = self.notes(conversation, &thread, heard.note, spoken).await;
        Ok(self.jobs.enqueue(jobs::warm_up(&Upcoming { within, content, pasted, notes })).await?)
    }

    /// Stops getting the model ready, for this conversation or for any.
    pub async fn cool_down(&self, id: Option<Uuid>) -> Result<(), Problem> {
        Ok(self.jobs.withdraw(&jobs::warm_ups(id)).await?)
    }

    /// Asks a run to stop. It may take a moment to do so.
    pub async fn cancel(&self, run: Uuid) -> Result<(), Problem> {
        Ok(self.runs.request_cancel(run).await?)
    }

    pub async fn decide(&self, run: Uuid, tool_use_id: &str, decision: &Decision) -> Result<(), Problem> {
        if self.calls.decide(run, tool_use_id, decision).await? {
            return Ok(());
        }
        if self.runs.get(run).await?.status.is_over() {
            return Err(Problem::conflict("run_over", "This answer has already ended."));
        }
        match self.calls.decision(run, tool_use_id).await? {
            Some(_) => Err(Problem::conflict("already_decided", "This request was already answered.")),
            None => Err(StoreError::NotFound("approval").into()),
        }
    }

    pub async fn revert(&self, id: Uuid) -> Result<Change, Problem> {
        let change = self.changes.get(id).await?;
        if change.listed.reverted_at.is_some() {
            return Err(Problem::conflict("already_reverted", "This change was already reverted."));
        }
        if self.workspace.revert(change.workspace, change.file).await?.is_error {
            let message = "The file changed after this edit. Reverting it now would erase newer changes.";
            return Err(Problem::conflict("file_changed_since", message));
        }
        Ok(self.changes.mark_reverted(id).await?)
    }

    pub async fn save_settings(&self, settings: &Settings) -> Result<Settings, Problem> {
        settings.check()?;
        self.settings.save(settings).await?;
        Ok(self.settings.load().await?)
    }

    async fn check_size(&self, conversation: &Conversation, content: &[Block]) -> Result<(), Problem> {
        let settings = self.settings.load().await?;
        let model = if conversation.is_automatic() {
            // Whoever is chosen has to read it, and is not chosen yet.
            let near = self.models.installed().await?.into_iter().filter(|model| !model.is_remote);
            let widest = near.map(|model| settings.apply_to(model)).max_by_key(|model| model.context_window);
            widest.ok_or(ModelError::NoneInstalled)?
        } else {
            settings.apply_to(self.models.find(&conversation.model).await?)
        };
        let budget = Budget::new(&model, settings.summarize_at, conversation.effort);
        let chars = content.iter().map(|block| match block {
            Block::Text { text } | Block::Attachment { text, .. } => text.len(),
            Block::Image { .. } => PICTURE_LENGTH,
            _ => 0,
        });
        let (tokens, max) = (budget.tokens(chars.sum()), budget.prompt_limit());
        if tokens <= max {
            return Ok(());
        }
        let message = format!(
            "The message has about {tokens} tokens and this model takes up to {max}. \
             Send less text, or ask to have the file read a part at a time."
        );
        Err(Problem::new(Kind::TooLarge, "message_too_long", message).with("tokens", tokens).with("max", max))
    }

    /// What the folder looks like and what day it is, for a message that needs to
    /// say it.
    async fn describe_workspace(&self, thread: &[Message], workspace: &str) -> Option<String> {
        const LONGEST_INSTRUCTIONS: usize = 4000;
        let today = jiff::ZonedDateTime::now().date().to_string();
        if notes::knows_workspace(thread, workspace, &today) {
            return None;
        }
        Some(match self.workspace.summary(workspace).await {
            Ok(summary) => notes::describe_workspace(&summary, &today, LONGEST_INSTRUCTIONS),
            Err(error) => {
                tracing::warn!(%error, "could not describe the folder");
                notes::describe_day(&today)
            }
        })
    }
}

fn texts(content: &[Block]) -> impl Iterator<Item = &str> {
    content.iter().filter_map(|block| match block {
        Block::Text { text } => Some(text.as_str()),
        _ => None,
    })
}

/// Drops blank texts, and the characters of a name that would confuse the model.
fn tidy(content: Vec<Block>) -> Vec<Block> {
    content
        .into_iter()
        .filter_map(|block| match block {
            Block::Text { text } => {
                let text = text.trim();
                (!text.is_empty()).then(|| Block::Text { text: text.to_owned() })
            }
            Block::Attachment { name, text } => {
                Some(Block::Attachment { name: name.replace(['"', '<', '>'], ""), text })
            }
            Block::Image { .. } => Some(block),
            _ => None,
        })
        .collect()
}
