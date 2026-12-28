//! The loop that lets a model act: ask it, do what it calls for, show it the
//! results, and repeat until it has nothing left to do.
//!
//! Every turn of the loop starts from what is saved, and nothing else. That is
//! what lets another worker pick up a run where a crash left it, and lets the
//! user turn a knob while the agent works.

mod calls;
mod compaction;

use std::{sync::Arc, time::Instant};

use uuid::Uuid;

use crate::{
    domain::{
        Kind, Problem,
        budget::{Budget, size},
        change,
        conversation::{Compaction, Conversation, Effort},
        message::{Block, Message, NewMessage},
        model::Model,
        notes::system_prompt,
        progress::{Progress, Step},
        prompt::{self, Role, StopReason, plain_text},
        run::{Delta, Phase, Run, RunEvent, RunKind, RunStatus},
        settings::Settings,
        text::shorten,
        thread, title, tools,
    },
    ports::{
        Calls, Changes, Completion, Conversations, LanguageModel, Messages, ModelError, Models, Request, Runs,
        SettingsStore, Signals, StoreError, StoreResult, Ticket, Urgency, Workspace, WorkspaceError, Written,
    },
    recorder::Recorder,
    stop::{Reason, Stop},
};

const TEMPERATURE: f32 = 0.2;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    #[error("Stopped after {0} steps without finishing. Ask to continue, raise the effort, or split the task.")]
    TooManySteps(usize),
    #[error("The model kept repeating the same action without getting anywhere. Try asking in another way.")]
    Stuck,
    #[error("There is nothing new to summarize in this conversation.")]
    NothingToSummarize,
}

impl AgentError {
    pub fn problem(&self) -> Problem {
        match self {
            Self::Store(error) => error.problem(),
            Self::Model(error) => error.problem(),
            Self::Workspace(error) => error.problem(),
            Self::TooManySteps(max) => {
                Problem::new(Kind::Conflict, "too_many_steps", self.to_string()).with("max", *max)
            }
            Self::Stuck => Problem::new(Kind::Conflict, "stuck", self.to_string()),
            Self::NothingToSummarize => Problem::new(Kind::Conflict, "nothing_to_summarize", self.to_string()),
        }
    }
}

pub struct AgentRuntime {
    pub conversations: Arc<dyn Conversations>,
    pub messages: Arc<dyn Messages>,
    pub runs: Arc<dyn Runs>,
    pub calls: Arc<dyn Calls>,
    pub changes: Arc<dyn Changes>,
    pub settings: Arc<dyn SettingsStore>,
    pub signals: Arc<dyn Signals>,
    pub model: Arc<dyn LanguageModel>,
    pub models: Arc<dyn Models>,
    pub workspace: Arc<dyn Workspace>,
}

/// A run in the hands of this worker.
pub struct Work<'a> {
    pub run: &'a Run,
    pub ticket: Ticket,
    pub recorder: &'a Recorder,
    pub stop: &'a Stop,
}

impl Work<'_> {
    fn emit(&self, event: RunEvent) {
        self.recorder.emit(event);
    }

    fn phase(&self, phase: Phase) {
        self.emit(RunEvent::Status { phase });
    }

    /// How the run ends, if it was told to stop.
    fn stopped(&self) -> StoreResult<Option<RunStatus>> {
        match self.stop.reason() {
            None => Ok(None),
            Some(Reason::User) => Ok(Some(RunStatus::Cancelled)),
            Some(Reason::Shutdown) => Ok(Some(RunStatus::Interrupted)),
            Some(Reason::HandedOver | Reason::Superseded) => Err(StoreError::Superseded),
        }
    }
}

/// All that the next step depends on.
struct Scene {
    conversation: Conversation,
    /// From the first message to the end of the visible thread.
    thread: Vec<Message>,
    model: Model,
    settings: Settings,
}

impl Scene {
    fn budget(&self) -> Budget {
        Budget::new(self.model.context_window, self.settings.summarize_at, self.conversation.effort)
    }

    fn request(&self, compaction: Option<&Compaction>, budget: &Budget) -> Request {
        let system = system_prompt(&self.settings.custom_instructions);
        let tools = tools::offered(self.conversation.mode);
        let messages = thread::prompt(&self.thread, compaction);
        Request {
            model: self.model.id.clone(),
            context_window: self.model.context_window,
            max_tokens: budget.answer_tokens(size(&system, &tools, &messages)),
            system: Some(system),
            tools,
            messages,
            temperature: Some(TEMPERATURE),
            linger: self.settings.linger(),
            ..Request::default()
        }
    }
}

fn length(request: &Request) -> usize {
    size(request.system.as_deref().unwrap_or_default(), &request.tools, &request.messages)
}

impl AgentRuntime {
    /// Works on a run until it ends or is told to stop.
    pub async fn work(&self, work: &Work<'_>) -> Result<RunStatus, AgentError> {
        match work.run.kind {
            RunKind::Answer => self.answer(work).await,
            RunKind::Compact => self.compact_now(work).await,
        }
    }

    async fn answer(&self, work: &Work<'_>) -> Result<RunStatus, AgentError> {
        let mut budget = Budget::new(0, 0, Effort::default());
        loop {
            if let Some(status) = work.stopped()? {
                return Ok(status);
            }
            let scene = self.scene(work.run.conversation_id).await?;
            let effort = scene.conversation.effort;
            budget.adjust(scene.model.context_window, scene.settings.summarize_at, effort);
            let progress = Progress::of(&scene.thread, work.run.id);
            match progress.next(effort) {
                Step::Ask if progress.steps >= effort.max_steps() => {
                    return Err(AgentError::TooManySteps(effort.max_steps()));
                }
                Step::Ask => self.ask(work, &scene, &mut budget).await?,
                Step::Act => {
                    let halt = self.act(work, &scene, progress, &budget).await?;
                    if halt && work.stopped()?.is_none() {
                        return Ok(RunStatus::Completed);
                    }
                }
                Step::Review => self.review(work, &scene, &progress.unreviewed, &budget).await?,
                Step::Finish => return Ok(RunStatus::Completed),
            }
        }
    }

    async fn scene(&self, conversation: Uuid) -> Result<Scene, AgentError> {
        let conversation = self.conversations.get(conversation).await?;
        let settings = self.settings.load().await?;
        let model = settings.apply_to(self.models.find(&conversation.model).await?);
        let thread = match conversation.active_leaf_id {
            Some(leaf) => self.messages.thread(leaf).await?,
            None => Vec::new(),
        };
        Ok(Scene { conversation, thread, model, settings })
    }

    async fn save(&self, work: &Work<'_>, message: NewMessage) -> StoreResult<()> {
        let message = self.runs.append(work.ticket, message).await?;
        work.emit(RunEvent::Message { message: Box::new(message) });
        Ok(())
    }

    /// Has the model write the next message.
    async fn ask(&self, work: &Work<'_>, scene: &Scene, budget: &mut Budget) -> Result<(), AgentError> {
        let started = Instant::now();
        let written = self.write(work, scene, budget).await?;
        let nothing = written.stop_reason == StopReason::Cancelled && written.blocks.is_empty();
        if nothing || work.stop.is_out_of_hands() {
            return Ok(());
        }
        let content = written.blocks.into_iter().map(|block| match block {
            prompt::Block::ToolUse { id, name, input } => {
                Block::ToolUse { defect: written.defects.get(&id).copied(), id, name, input }
            }
            prompt::Block::Text { text } => Block::Text { text },
            prompt::Block::ToolResult { .. } => unreachable!("only the agent answers calls"),
        });
        let message = NewMessage {
            role: Role::Assistant,
            content: content.collect(),
            raw: written.raw,
            model: Some(scene.model.id.clone()),
            stop_reason: Some(written.stop_reason),
            usage: Some(written.usage),
            duration_ms: Some(u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX)),
            ..NewMessage::from_user(scene.conversation.active_leaf_id, Vec::new())
        };
        Ok(self.save(work, message).await?)
    }

    /// One message, summarizing the thread first if it has grown too long.
    async fn write(&self, work: &Work<'_>, scene: &Scene, budget: &mut Budget) -> Result<Completion, AgentError> {
        let keep = budget.prompt_limit() / 2;
        let request = scene.request(scene.conversation.compaction.as_ref(), budget);
        let too_long = budget.tokens(length(&request)) > budget.prompt_limit();
        let request = if too_long {
            match self.compact(work, scene, request.clone(), budget, Some(keep)).await? {
                Some(compaction) => scene.request(Some(&compaction), budget),
                None => request,
            }
        } else {
            match self.complete(work, request.clone(), budget).await {
                // The size was only an estimate. The server has the last word.
                Err(ModelError::ContextOverflow) => {
                    match self.compact(work, scene, request, budget, Some(keep)).await? {
                        Some(compaction) => scene.request(Some(&compaction), budget),
                        None if work.stop.reason().is_some() => return Ok(Completion::cancelled()),
                        None => return Err(ModelError::ContextOverflow.into()),
                    }
                }
                done => return Ok(done?),
            }
        };
        Ok(self.complete(work, request, budget).await?)
    }

    async fn complete(&self, work: &Work<'_>, request: Request, budget: &mut Budget) -> Result<Completion, ModelError> {
        let length = length(&request);
        work.emit(RunEvent::MessageStart { model: request.model.clone() });
        let completion =
            self.model.complete(request, work.stop.token(), &mut |written| work.emit(written.into())).await?;
        budget.calibrate(length, completion.usage.input_tokens);
        Ok(completion)
    }

    /// Asks the model to go over everything it changed.
    async fn review(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        unreviewed: &[Uuid],
        budget: &Budget,
    ) -> Result<(), AgentError> {
        let mut changes = Vec::with_capacity(unreviewed.len());
        for id in unreviewed {
            changes.push(self.changes.get(*id).await?.file);
        }
        let changes = shorten(&change::as_patch(changes), budget.tool_output_bytes());
        let message = NewMessage::from_user(scene.conversation.active_leaf_id, vec![Block::Review { changes }]);
        Ok(self.save(work, message).await?)
    }

    /// Loads the model and has it read the conversation ahead of time, so that
    /// the first answer of a spoken conversation starts sooner.
    pub async fn warm_up(&self, conversation: Uuid, stop: &Stop) -> Result<(), AgentError> {
        let scene = self.scene(conversation).await?;
        let budget = scene.budget();
        let request = scene.request(scene.conversation.compaction.as_ref(), &budget);
        if budget.tokens(length(&request)) < budget.prompt_limit() {
            self.model.complete(Request { max_tokens: 1, ..request }, stop.token(), &mut |_| {}).await?;
        }
        Ok(())
    }

    /// Finds a better title after the first answer. Nobody waits for it.
    pub async fn suggest_title(&self, conversation: Uuid, stop: &Stop) -> Result<(), AgentError> {
        let scene = self.scene(conversation).await?;
        let requests = scene.thread.iter().filter(|message| message.is_request()).count();
        if scene.conversation.titled_by_user || requests != 1 {
            return Ok(());
        }
        // At the end of the very prompt that the model has just read, which
        // costs almost nothing.
        let mut request = scene.request(scene.conversation.compaction.as_ref(), &scene.budget());
        request.messages.push(prompt::Message::user(title::REQUEST));
        let request = Request { max_tokens: 32, urgency: Urgency::Background, ..request };
        let written = self.model.complete(request, stop.token(), &mut |_| {}).await?;
        if stop.reason().is_none()
            && let Some(title) = title::clean(&plain_text(&written.blocks))
        {
            self.conversations.suggest_title(conversation, &title).await?;
        }
        Ok(())
    }
}

impl From<Written> for RunEvent {
    fn from(written: Written) -> Self {
        match written {
            Written::Phase(phase) => Self::Status { phase },
            Written::Start { index, block } => Self::ContentBlockStart { index, content_block: block },
            Written::Text { index, text } => Self::ContentBlockDelta { index, delta: Delta::TextDelta { text } },
            Written::Input { index, json } => {
                Self::ContentBlockDelta { index, delta: Delta::InputJsonDelta { partial_json: json } }
            }
            Written::Stop { index } => Self::ContentBlockStop { index },
        }
    }
}
