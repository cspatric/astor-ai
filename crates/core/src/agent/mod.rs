//! The loop that lets a model act: ask it, do what it calls for, show it the
//! results, and repeat until it has nothing left to do.
//!
//! Every turn of the loop starts from what is saved, and nothing else. That is
//! what lets another worker pick up a run where a crash left it, and lets the
//! user turn a knob while the agent works.

mod context;
mod executor;
mod internet;
mod permissions;
mod studio;

use std::{
    pin::pin,
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::time::{sleep, timeout};
use uuid::Uuid;

pub use context::ContextManager;
pub use executor::ToolExecutor;
pub use permissions::PermissionManager;
pub use studio::Studio;

use context::{Functions, Scene, length};

use crate::{
    domain::{
        Kind, Problem,
        budget::Budget,
        change,
        conversation::{Conversation, Upcoming, Within},
        guardrails::{Category, Rulebooks, Stage},
        message::{Block, Message, NewMessage},
        progress::{self, Progress, Step},
        promise,
        prompt::{self, Role, StopReason, plain_text},
        run::{Delta, Ending, Instead, Phase, Run, RunEvent, RunKind, RunStatus},
        sorter::Sorter,
        text::shorten,
        title,
        tools::ToolRegistry,
        unasked,
    },
    ports::{
        Calls, Changes, Completion, Conversations, GuardrailLog, LanguageModel, Messages, ModelError, Purpose, Request,
        Runs, SettingsStore, Signals, StoreError, StoreResult, Ticket, Urgency, Web, Workspace, WorkspaceError,
        Written,
    },
    recall::Recall,
    recorder::Recorder,
    router::{self, Asked, Chosen, Router},
    stop::{Reason, Stop},
};

/// For the model to sort a message. The answer is there already, and does not
/// end while this goes on.
const PATIENCE: Duration = Duration::from_secs(10);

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
    conversations: Arc<dyn Conversations>,
    messages: Arc<dyn Messages>,
    runs: Arc<dyn Runs>,
    changes: Arc<dyn Changes>,
    settings: Arc<dyn SettingsStore>,
    model: Arc<dyn LanguageModel>,
    router: Arc<Router>,
    context: ContextManager,
    executor: ToolExecutor,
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

impl AgentRuntime {
    pub fn new<S>(
        store: &Arc<S>,
        signals: Arc<dyn Signals>,
        model: Arc<dyn LanguageModel>,
        router: Arc<Router>,
        workspace: Arc<dyn Workspace>,
        tools: Arc<ToolRegistry>,
        rules: Arc<Rulebooks>,
    ) -> Self
    where
        S: Conversations + Messages + Runs + Calls + Changes + SettingsStore + GuardrailLog + 'static,
    {
        let permissions = PermissionManager {
            conversations: store.clone(),
            calls: store.clone(),
            signals,
            workspace: workspace.clone(),
            rules,
            log: store.clone(),
        };
        Self {
            conversations: store.clone(),
            messages: store.clone(),
            runs: store.clone(),
            changes: store.clone(),
            settings: store.clone(),
            context: ContextManager { conversations: store.clone(), model: model.clone(), tools: tools.clone() },
            executor: ToolExecutor {
                tools,
                permissions,
                conversations: store.clone(),
                calls: store.clone(),
                changes: store.clone(),
                workspace,
                web: None,
                studio: None,
                recall: None,
            },
            model,
            router,
        }
    }

    /// Lets it look things up on the internet, if there is a way to it.
    #[must_use]
    pub fn with_web(mut self, web: Option<Arc<dyn Web>>) -> Self {
        self.executor.web = web;
        self
    }

    /// Lets it have pictures painted, if there is somebody who paints.
    #[must_use]
    pub fn with_studio(mut self, studio: Option<Studio>) -> Self {
        self.executor.studio = studio;
        self
    }

    /// Lets it search what was said in other conversations.
    #[must_use]
    pub fn with_recall(mut self, recall: Arc<Recall>) -> Self {
        self.executor.recall = Some(recall);
        self
    }

    /// Works on a run until it ends or is told to stop.
    pub async fn work(&self, work: &Work<'_>) -> Result<RunStatus, AgentError> {
        match work.run.kind {
            RunKind::Answer => self.answer(work).await,
            RunKind::Compact => self.compact_now(work).await,
        }
    }

    async fn answer(&self, work: &Work<'_>) -> Result<RunStatus, AgentError> {
        let (mut earlier, mut answering) = (None, None);
        let (mut failed, mut failure) = (Vec::new(), None);
        loop {
            if let Some(status) = work.stopped()? {
                return Ok(status);
            }
            let scene = match self.next_scene(work, &failed).await {
                // Nobody is left to try. What went wrong first says the most.
                Err(AgentError::Model(ModelError::NoneInstalled)) if let Some(error) = failure.take() => {
                    return Err(error);
                }
                scene => scene?,
            };
            let Some(scene) = scene else { continue };
            let (is_automatic, model) = (scene.conversation.is_automatic(), scene.model.id.clone());
            if is_automatic && answering.as_ref() != Some(&model) {
                work.emit(RunEvent::ModelChosen { model: model.clone(), instead_of: scene.instead_of.clone() });
                answering = Some(model.clone());
            }
            let mut budget = scene.budget().or_as_learned_by(earlier.as_ref());
            match self.step(work, scene, &mut budget).await {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => earlier = Some(budget),
                Err(AgentError::Model(error)) if is_automatic && let Some(reason) = router::unfit(&error) => {
                    tracing::warn!(model, %error, "somebody else has to answer");
                    failed.push(Instead { model, reason });
                    failure.get_or_insert(AgentError::Model(error));
                    earlier = None;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// What the next step of an answer starts from, or nothing when it is told to stop
    /// before anybody knows who gives it.
    async fn next_scene(&self, work: &Work<'_>, failed: &[Instead]) -> Result<Option<Scene>, AgentError> {
        /// What takes longer than this is a model being loaded, be it only the small one
        /// that tells who answers.
        const A_MOMENT: Duration = Duration::from_secs(1);
        let mut scene = pin!(self.scene(work.run.conversation_id, Some((work.run.id, failed))));
        let mut is_told = false;
        loop {
            tokio::select! {
                scene = &mut scene => return scene.map(Some),
                () = work.stop.token().cancelled() => return Ok(None),
                () = sleep(A_MOMENT), if !is_told => {
                    is_told = true;
                    work.phase(Phase::LoadingModel);
                }
            }
        }
    }

    /// Does what comes next in a run. Tells how it ended, once there is nothing left.
    async fn step(
        &self,
        work: &Work<'_>,
        mut scene: Scene,
        budget: &mut Budget,
    ) -> Result<Option<RunStatus>, AgentError> {
        let effort = scene.conversation.effort;
        let progress = Progress::of(&scene.thread, work.run.id);
        match progress.next(effort) {
            Step::Ask if progress.steps >= effort.max_steps() => {
                return Err(AgentError::TooManySteps(effort.max_steps()));
            }
            Step::Ask => self.ask(work, &mut scene, budget).await?,
            Step::Conclude => self.conclude(work, scene, budget).await?,
            Step::Act => {
                let halt = self.act(work, &scene, progress, budget).await?;
                if halt && work.stopped()?.is_none() {
                    return Ok(Some(RunStatus::Completed));
                }
            }
            Step::Review => self.review(work, &scene, &progress.unreviewed, budget).await?,
            Step::Confirm if self.only_promised(work, &scene, budget).await => {
                scene.aside = Some(promise::REMINDER);
                self.ask(work, &mut scene, budget).await?;
            }
            Step::Confirm | Step::Finish => return Ok(Some(RunStatus::Completed)),
        }
        Ok(None)
    }

    /// What a step starts from. When it is part of an answer, with who has to give
    /// it: `answer` is the run, and the models that have failed in it.
    async fn scene(&self, conversation: Uuid, answer: Option<(Uuid, &[Instead])>) -> Result<Scene, AgentError> {
        let conversation = self.conversations.get(conversation).await?;
        let settings = self.settings.load().await?;
        let thread = self.thread(&conversation).await?;
        let asked = Asked { conversation: &conversation, thread: &thread, settings: &settings };
        let Chosen { model, instead_of, is_hard } = match answer {
            Some((run, failed)) => self.router.choose(&asked, run, failed).await?,
            None => Chosen::simply(self.router.find(&asked).await?),
        };
        let functions = Functions::default();
        Ok(Scene { conversation, thread, model, instead_of, is_hard, settings, aside: None, functions })
    }

    /// Does what the last message asked for, and saves the results as one
    /// message. Tells whether the turn ends here.
    async fn act(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        progress: Progress,
        budget: &Budget,
    ) -> Result<bool, AgentError> {
        let mut results = Vec::new();
        let ended = self.executor.answer(work, scene, progress, budget, &mut results).await;
        // However it ended, what was done has to be known. When others go on
        // with the run, they find it in the record of the calls.
        let others_go_on = work.stop.is_out_of_hands() || matches!(ended, Err(AgentError::Store(_)));
        if !results.is_empty() && !others_go_on {
            self.save(work, NewMessage::from_user(scene.conversation.active_leaf_id, results)).await?;
        }
        ended
    }

    /// Summarizes because the user asked.
    async fn compact_now(&self, work: &Work<'_>) -> Result<RunStatus, AgentError> {
        let scene = self.scene(work.run.conversation_id, None).await?;
        let budget = scene.budget();
        let request = self.context.request(&scene, scene.compaction(), &budget);
        let done = self.context.compact(work, &scene, request, &budget, None).await?;
        if let Some(status) = work.stopped()? {
            return Ok(status);
        }
        done.map(|_| RunStatus::Completed).ok_or(AgentError::NothingToSummarize)
    }

    async fn save(&self, work: &Work<'_>, message: NewMessage) -> StoreResult<()> {
        let message = self.runs.append(work.ticket, message).await?;
        work.emit(RunEvent::Message { message: Box::new(message) });
        Ok(())
    }

    /// Has the model write the next message.
    async fn ask(&self, work: &Work<'_>, scene: &mut Scene, budget: &mut Budget) -> Result<(), AgentError> {
        let started = Instant::now();
        let mut written = self.write(work, scene, budget).await?;
        if self.only_wanted_to_read(work, scene, &written, budget).await {
            scene.aside = Some(unasked::NO_PICTURE);
            written = self.write(work, scene, budget).await?;
        }
        self.keep(work, scene, written, started).await
    }

    /// Has the model answer with what it has, because its functions lead nowhere.
    async fn conclude(&self, work: &Work<'_>, scene: Scene, budget: &mut Budget) -> Result<(), AgentError> {
        let started = Instant::now();
        let mut scene = Scene { aside: Some(progress::CONCLUDE), functions: Functions::Withheld, ..scene };
        let mut written = self.write(work, &scene, budget).await?;
        if written.stop_reason == StopReason::ToolUse && !scene.model.is_remote {
            // It called one all the same. What it does not know, it cannot call.
            scene.functions = Functions::Hidden;
            written = self.write(work, &scene, budget).await?;
        }
        if written.stop_reason == StopReason::ToolUse {
            if plain_text(&written.blocks).trim().is_empty() {
                return Err(AgentError::Stuck);
            }
            written.blocks.retain(|block| !matches!(block, prompt::Block::ToolUse { .. }));
            written = Completion { raw: None, stop_reason: StopReason::EndTurn, ..written };
        }
        self.keep(work, &scene, written, started).await
    }

    async fn keep(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        written: Completion,
        started: Instant,
    ) -> Result<(), AgentError> {
        let nothing = written.stop_reason == StopReason::Cancelled && written.blocks.is_empty();
        if nothing || work.stop.is_out_of_hands() {
            return Ok(());
        }
        let is_declined = written.refusal.as_ref().is_some_and(|refusal| refusal.stage == Some(Stage::Input));
        if is_declined && scene.thread.iter().all(|message| message.is_request() || message.declines_the_question()) {
            // So far, the title is how the question starts.
            self.conversations.suggest_title(scene.conversation.id, title::UNTITLED).await?;
        }
        let content = written.blocks.into_iter().map(|block| match block {
            prompt::Block::ToolUse { id, name, input } => {
                Block::ToolUse { defect: written.defects.get(&id).copied(), id, name, input }
            }
            prompt::Block::Thinking { thinking, duration_ms } => Block::Thinking { thinking, duration_ms },
            prompt::Block::Text { text } => Block::Text { text },
            prompt::Block::ToolResult { .. } | prompt::Block::Image { .. } => {
                unreachable!("only the agent answers calls, and only the user shows pictures")
            }
        });
        let message = NewMessage {
            role: Role::Assistant,
            content: content.collect(),
            raw: written.raw,
            model: Some(scene.model.id.clone()),
            stop_reason: Some(written.stop_reason),
            stop_details: written.refusal,
            usage: Some(written.usage),
            duration_ms: Some(u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX)),
            ..NewMessage::from_user(scene.conversation.active_leaf_id, Vec::new())
        };
        Ok(self.save(work, message).await?)
    }

    /// One message, summarizing the thread first if it has grown too long.
    async fn write(&self, work: &Work<'_>, scene: &Scene, budget: &mut Budget) -> Result<Completion, AgentError> {
        let keep = budget.prompt_limit() / 2;
        let request = self.context.request(scene, scene.compaction(), budget);
        let too_long = budget.tokens(length(&request)) > budget.prompt_limit();
        let request = if too_long {
            match self.context.compact(work, scene, request.clone(), budget, Some(keep)).await? {
                Some(compaction) => self.context.request(scene, Some(&compaction), budget),
                None => request,
            }
        } else {
            match self.complete(work, scene, request.clone(), budget).await {
                // The size was only an estimate. The server has the last word.
                Err(ModelError::ContextOverflow) => {
                    match self.context.compact(work, scene, request, budget, Some(keep)).await? {
                        Some(compaction) => self.context.request(scene, Some(&compaction), budget),
                        None if work.stop.reason().is_some() => return Ok(Completion::cancelled()),
                        None => return Err(ModelError::ContextOverflow.into()),
                    }
                }
                done => return Ok(done?),
            }
        };
        Ok(self.complete(work, scene, request, budget).await?)
    }

    async fn complete(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        request: Request,
        budget: &mut Budget,
    ) -> Result<Completion, ModelError> {
        let length = length(&request);
        work.emit(RunEvent::MessageStart { model: request.model.clone() });
        let sorting = request.sorting(&unasked::REQUESTS);
        // Apart, because a model that may not call anything is stopped when it does.
        let (hush, may_call) = (work.stop.token().child_token(), scene.functions == Functions::Offered);
        let mut on_written = |written: Written| match written {
            Written::Start { block: prompt::Block::ToolUse { .. }, .. } if !may_call => hush.cancel(),
            _ if hush.is_cancelled() && !work.stop.token().is_cancelled() => {}
            written => work.emit(written.into()),
        };
        let mut completion = self.model.complete(request, &hush, &mut on_written).await?;
        if hush.is_cancelled() && !work.stop.token().is_cancelled() {
            completion.stop_reason = StopReason::ToolUse;
        }
        budget.calibrate(length, completion.usage.input_tokens);
        if may_call && self.only_wanted_words(work, scene, &completion, sorting).await {
            completion = say_instead(completion, |written| work.emit(written.into()));
        }
        let delta = Ending { stop_reason: completion.stop_reason, stop_details: completion.refusal.clone() };
        work.emit(RunEvent::MessageDelta { delta, usage: completion.usage });
        work.emit(RunEvent::MessageStop);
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
        let hides_secrets = scene.settings.guardrails.covers(Category::Secrets);
        let changes = shorten(&change::as_patch(changes, hides_secrets), budget.tool_output_bytes());
        let message = NewMessage::from_user(scene.conversation.active_leaf_id, vec![Block::Review { changes }]);
        Ok(self.save(work, message).await?)
    }

    /// Whether the model writes a file for a user who only expects an answer. The
    /// remote ones know better, and so do those that have thought about it.
    async fn only_wanted_words(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        completion: &Completion,
        sorting: Request,
    ) -> bool {
        if !may_be_unasked(scene, completion) {
            return false;
        }
        let Some(question) = unasked::question(&completion.blocks, &scene.thread, work.run.id) else { return false };
        self.sort(work, sorting, question, &unasked::REQUESTS).await.is_some_and(unasked::wants_words)
    }

    /// The same about a picture, which takes minutes to paint.
    async fn only_wanted_to_read(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        completion: &Completion,
        budget: &Budget,
    ) -> bool {
        if !may_be_unasked(scene, completion) {
            return false;
        }
        let Some(question) = unasked::painting(&completion.blocks, &scene.thread, work.run.id) else { return false };
        let sorting = self.context.request(scene, scene.compaction(), budget).sorting(&unasked::PAINTINGS);
        self.sort(work, sorting, question, &unasked::PAINTINGS).await.is_some_and(unasked::wants_words)
    }

    /// Whether the last message only announces something, which is yet to be
    /// done. The remote models keep their word, and charge for the question. Those
    /// that think do not tell one from the other without thinking.
    async fn only_promised(&self, work: &Work<'_>, scene: &Scene, budget: &Budget) -> bool {
        if scene.model.is_remote || scene.model.thinks {
            return false;
        }
        let Some(question) = promise::question(&scene.thread) else { return false };
        let request = self.context.request(scene, scene.compaction(), budget);
        let sorting = request.sorting(&promise::ANSWERS);
        self.sort(work, sorting, question, &promise::ANSWERS).await.is_some_and(promise::is_pending)
    }

    /// Asks the model which kind of message this is, with nothing else of the
    /// conversation. Ollama keeps what it had read of that, so whoever goes on
    /// with it does not wait for it to be read again.
    async fn sort(&self, work: &Work<'_>, sorting: Request, about: String, by: &Sorter) -> Option<&'static str> {
        let request = Request { messages: vec![prompt::Message::user(about)], ..sorting };
        let reply = timeout(PATIENCE, self.model.complete(request, work.stop.token(), &mut |_| {})).await;
        by.kind(&plain_text(&reply.ok()?.ok()?.blocks))
    }

    /// Loads whoever is about to answer a message that is still being written, and has
    /// them read, or look at, all that goes before its words.
    pub async fn warm_up(&self, message: Upcoming, stop: &Stop) -> Result<(), AgentError> {
        let conversation = match &message.within {
            Within::Conversation(id) => self.conversations.get(*id).await?,
            Within::New(new) => new.clone().imagined(),
        };
        // The message was sent in the meantime.
        if conversation.run_id.is_some() {
            return Ok(());
        }
        let settings = self.settings.load().await?;
        let mut thread = self.thread(&conversation).await?;
        let has_words = matches!(message.content.last(), Some(Block::Text { .. }));
        thread.push(message.into_message());
        let asked = Asked { conversation: &conversation, thread: &thread, settings: &settings };
        let model = self.router.expect(&asked).await?;
        let scene = Scene {
            model,
            instead_of: None,
            is_hard: false,
            aside: None,
            functions: Functions::default(),
            conversation,
            thread,
            settings,
        };
        let budget = scene.budget();
        let mut request = self.context.request(&scene, scene.compaction(), &budget);
        // They come after all that goes with them, and there may be more of them.
        if has_words && let Some(message) = request.messages.last_mut() {
            message.blocks.pop();
        }
        // Otherwise it is summarized first, once the message is there.
        if budget.tokens(length(&request)) < budget.prompt_limit() {
            let request = Request { max_tokens: 1, urgency: Urgency::Soon, purpose: Purpose::Reading, ..request };
            self.model.complete(request, stop.token(), &mut |_| {}).await?;
        }
        // Last, because the small model has to leave while a large one is loaded.
        let Scene { conversation, thread, settings, .. } = &scene;
        self.router.get_ready(&Asked { conversation, thread, settings }).await;
        Ok(())
    }

    /// From the first message to the last one in view.
    async fn thread(&self, conversation: &Conversation) -> StoreResult<Vec<Message>> {
        match conversation.active_leaf_id {
            Some(leaf) => self.messages.thread(leaf).await,
            None => Ok(Vec::new()),
        }
    }

    /// Finds a better title after the first answer. Nobody waits for it.
    pub async fn suggest_title(&self, conversation: Uuid, stop: &Stop) -> Result<(), AgentError> {
        let scene = self.scene(conversation, None).await?;
        let requests = scene.thread.iter().filter(|message| message.is_request()).count();
        let was_declined = scene.thread.iter().any(|message| message.stop_reason == Some(StopReason::Refusal));
        if scene.conversation.titled_by_user || requests != 1 || was_declined {
            return Ok(());
        }
        // At the end of the very prompt that the model has just read, which
        // costs almost nothing.
        let mut request = self.context.request(&scene, scene.compaction(), &scene.budget());
        request.messages.push(prompt::Message::user(title::REQUEST));
        let request = Request { max_tokens: 32, urgency: Urgency::Background, purpose: Purpose::Chore, ..request };
        let written = self.model.complete(request, stop.token(), &mut |_| {}).await?;
        if stop.reason().is_none()
            && let Some(title) = title::clean(&plain_text(&written.blocks))
        {
            self.conversations.suggest_title(conversation, &title).await?;
        }
        Ok(())
    }
}

fn may_be_unasked(scene: &Scene, completion: &Completion) -> bool {
    let is_whole = completion.stop_reason == StopReason::ToolUse && completion.defects.is_empty();
    is_whole && !scene.model.is_remote && !scene.model.thinks
}

/// Puts what is in the file that an answer writes in the answer itself, which
/// then has nothing left to call for. Whoever follows it sees the same.
fn say_instead(completion: Completion, mut on_written: impl FnMut(Written)) -> Completion {
    let Some((index, text)) = unasked::as_words(&completion.blocks) else { return completion };
    let mut blocks = completion.blocks;
    blocks.truncate(index);
    blocks.push(prompt::Block::text(text.clone()));
    on_written(Written::Start { index, block: prompt::Block::text("") });
    on_written(Written::Text { index, text });
    on_written(Written::Stop { index });
    Completion { blocks, raw: None, stop_reason: StopReason::EndTurn, ..completion }
}

impl From<Written> for RunEvent {
    fn from(written: Written) -> Self {
        match written {
            Written::Phase(phase) => Self::Status { phase },
            Written::Start { index, block } => Self::ContentBlockStart { index, content_block: block },
            Written::Thinking { index, text } => {
                Self::ContentBlockDelta { index, delta: Delta::ThinkingDelta { thinking: text } }
            }
            Written::Text { index, text } => Self::ContentBlockDelta { index, delta: Delta::TextDelta { text } },
            Written::Input { index, json } => {
                Self::ContentBlockDelta { index, delta: Delta::InputJsonDelta { partial_json: json } }
            }
            Written::Stop { index } => Self::ContentBlockStop { index },
        }
    }
}
