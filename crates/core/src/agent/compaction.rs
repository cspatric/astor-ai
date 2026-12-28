//! Making room: the start of a long thread gives place to a summary of it.

use super::{AgentError, AgentRuntime, Scene, Work};
use crate::{
    domain::{
        budget::Budget,
        conversation::Compaction,
        prompt::{Message, plain_text},
        run::{Phase, RunEvent, RunStatus},
        thread::{NO_SUMMARY, SUMMARIZE, can_start_tail, cut_point, prompt},
    },
    ports::{ModelError, Request},
};

const LONGEST_SUMMARY: u32 = 1200;

impl AgentRuntime {
    /// Summarizes because the user asked.
    pub(super) async fn compact_now(&self, work: &Work<'_>) -> Result<RunStatus, AgentError> {
        let scene = self.scene(work.run.conversation_id).await?;
        let budget = scene.budget();
        let request = scene.request(scene.conversation.compaction.as_ref(), &budget);
        let done = self.compact(work, &scene, request, &budget, None).await?;
        if let Some(status) = work.stopped()? {
            return Ok(status);
        }
        done.map(|_| RunStatus::Completed).ok_or(AgentError::NothingToSummarize)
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
    ) -> Result<Option<Compaction>, AgentError> {
        let previous = scene.conversation.compaction.as_ref();
        let thread = &scene.thread;
        let covered = previous.and_then(|c| thread.iter().position(|m| m.id == c.upto)).map_or(0, |at| at + 1);
        let open = &thread[covered..];
        let cut = if let Some(keep) = keep {
            let size = |message| prompt(std::slice::from_ref(message), None).iter().map(Message::length).sum();
            let sizes: Vec<u32> = open.iter().map(|message| budget.tokens(size(message))).collect();
            let can_start: Vec<bool> = open.iter().map(can_start_tail).collect();
            cut_point(&sizes, &can_start, keep)
        } else {
            (open.len() > 1).then_some(open.len())
        };
        let Some(cut) = cut else { return Ok(None) };

        work.phase(Phase::Compacting);
        let upto = open[cut - 1].id;
        let mut messages = prompt(&thread[..covered + cut], previous);
        messages.push(Message::user(SUMMARIZE));
        let request = Request { messages, max_tokens: LONGEST_SUMMARY, ..full };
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
