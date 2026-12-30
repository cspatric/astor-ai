//! What the model gets to read: the instructions, the tools, and as much of the
//! thread as fits. When it does not fit, the start gives place to a summary.

use std::sync::Arc;

use super::Work;
use crate::{
    domain::{
        budget::{Budget, size},
        conversation::{Compaction, Conversation, Effort},
        guardrails::Question,
        message::Message,
        model::Model,
        notes::{system_prompt, was_spoken},
        prompt::{self, plain_text},
        run::{Instead, Phase, RunEvent},
        settings::Settings,
        thread::{NO_SUMMARY, SUMMARIZE, can_start_tail, cut_point, lengths, prompt},
        tools::ToolRegistry,
    },
    ports::{Conversations, LanguageModel, ModelError, Purpose, Request},
};

const LONGEST_SUMMARY: u32 = 1200;
/// Low, because the work of a coder is copying exactly. The models that think, or
/// that can, have their own: with one this low they go around in circles, or talk
/// like a machine.
const TEMPERATURE: f32 = 0.2;

/// All that the next step depends on.
pub(super) struct Scene {
    pub conversation: Conversation,
    /// From the first message to the end of the visible thread.
    pub thread: Vec<Message>,
    pub model: Model,
    /// Who should have been there in its place.
    pub instead_of: Option<Instead>,
    /// Whether what was asked deserves a thought at any effort.
    pub is_hard: bool,
    pub settings: Settings,
    /// Said to the model after the thread, for one step only, and never kept.
    pub aside: Option<&'static str>,
    pub functions: Functions,
}

/// What the model may do in the next step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Functions {
    #[default]
    Offered,
    /// It reads about them as before, so that it does not have to read everything
    /// again, but it is stopped when it begins to call one.
    Withheld,
    /// It does not know that there are any.
    Hidden,
}

impl Scene {
    pub fn budget(&self) -> Budget {
        let budget = Budget::new(&self.model, self.settings.summarize_at, self.conversation.effort);
        if self.is_hard { budget.for_a_hard_question(&self.model) } else { budget }
    }

    pub fn compaction(&self) -> Option<&Compaction> {
        self.conversation.compaction.as_ref()
    }
}

pub struct ContextManager {
    pub conversations: Arc<dyn Conversations>,
    pub model: Arc<dyn LanguageModel>,
    pub tools: Arc<ToolRegistry>,
}

impl ContextManager {
    pub(super) fn request(&self, scene: &Scene, compaction: Option<&Compaction>, budget: &Budget) -> Request {
        let tools = match scene.functions {
            Functions::Hidden => Arc::default(),
            _ => self.tools.offered(scene.conversation.mode, scene.settings.reach(&scene.model)),
        };
        let system = system_prompt(&tools, &scene.settings.custom_instructions);
        let mut messages = prompt(&scene.thread, compaction, &scene.model.id);
        messages.extend(scene.aside.map(prompt::Message::user));
        let length = size(&system, &tools, &messages);
        // Somebody who speaks waits for all of it in silence. None at all would be
        // worse: with functions to choose from, a model like that thinks aloud.
        let aloud = was_spoken(&scene.thread);
        let effort = if aloud { Effort::Low } else { scene.conversation.effort };
        let thinking_tokens = budget.thinking_tokens(effort.thinking_tokens(), length);
        Request {
            model: scene.model.id.clone(),
            context_window: scene.model.context_window,
            max_tokens: thinking_tokens + budget.answer_tokens(length),
            thinking_tokens,
            system: Some(system),
            tools,
            messages,
            effort: Some(scene.conversation.effort),
            temperature: (!scene.model.thinks && !scene.model.can_think).then_some(TEMPERATURE),
            aloud,
            purpose: Purpose::Answer(Question::in_thread(scene.conversation.id, &scene.thread)),
            linger: scene.settings.linger(),
            ..Request::default()
        }
    }

    /// Asks the model to summarize its own thread, all of it or all but the
    /// latest `keep` tokens. The request extends the prompt it has just read, so
    /// most of it comes from the cache.
    pub(super) async fn compact(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        full: Request,
        budget: &Budget,
        keep: Option<u32>,
    ) -> Result<Option<Compaction>, super::AgentError> {
        let previous = scene.compaction();
        let thread = &scene.thread;
        let covered = previous.and_then(|c| thread.iter().position(|m| m.id == c.upto)).map_or(0, |at| at + 1);
        let open = &thread[covered..];
        let cut = if let Some(keep) = keep {
            let sizes: Vec<u32> = lengths(open, &full.model).into_iter().map(|length| budget.tokens(length)).collect();
            let can_start: Vec<bool> = (0..open.len()).map(|at| can_start_tail(open, at)).collect();
            cut_point(&sizes, &can_start, keep)
        } else {
            (open.len() > 1).then_some(open.len())
        };
        let Some(cut) = cut else { return Ok(None) };

        work.phase(Phase::Compacting);
        let upto = open[cut - 1].id;
        let mut messages = prompt(&thread[..covered + cut], previous, &full.model);
        messages.push(prompt::Message::user(SUMMARIZE));
        let request = Request { messages, max_tokens: LONGEST_SUMMARY, purpose: Purpose::Chore, ..full };
        let written = match self.model.complete(request, work.stop.token(), &mut |_| {}).await {
            // Too long even to summarize: the only way forward is without it.
            Err(ModelError::ContextOverflow) => String::new(),
            // Anything else may work next time. A summary is kept for good, so a
            // passing failure or a click on stop must not leave a bad one behind.
            done => plain_text(&done?.blocks),
        };
        if work.stop.reason().is_some() {
            return Ok(None);
        }
        let summary = if written.is_empty() { NO_SUMMARY.to_owned() } else { written };
        let compaction = Compaction { upto, summary };
        self.conversations.set_compaction(scene.conversation.id, &compaction).await?;
        work.emit(RunEvent::Compacted { compaction: compaction.clone() });
        Ok(Some(compaction))
    }
}

/// Roughly how long the whole prompt is, in characters.
pub(super) fn length(request: &Request) -> usize {
    size(request.system.as_deref().unwrap_or_default(), &request.tools, &request.messages)
}
