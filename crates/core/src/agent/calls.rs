//! Doing what the model calls for, with the user's permission.

use std::time::Instant;

use astor_protocol::{CommandRequest, FileChange, ToolOutcome, ToolRequest, tool};
use serde_json::Value;

use super::{AgentError, AgentRuntime, Scene, Work};
use crate::{
    domain::{
        budget::Budget,
        change::NewChange,
        conversation::{Conversation, ConversationPatch, Mode},
        diff,
        message::{Block, Call, ChangeSummary, Defect, NewMessage, ResultDetails},
        output,
        progress::Progress,
        run::{Decision, Phase, RunEvent},
        tools::{self, Access, Permission},
    },
    ports::{Attempted, Signal, StoreResult},
    stop::Reason,
};

/// One more gets a warning instead, and the one after that ends the run.
const MAX_IDENTICAL_CALLS: usize = 3;

struct Executed {
    result: Block,
    /// Whether the turn ends here.
    halt: bool,
}

impl AgentRuntime {
    /// Does what the last message asked for, in order, and saves the results as
    /// one message. Tells whether the turn ends here.
    pub(super) async fn act(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        progress: Progress,
        budget: &Budget,
    ) -> Result<bool, AgentError> {
        let mut results = Vec::new();
        let ended = self.answer_calls(work, scene, progress, budget, &mut results).await;
        // However it ended, what was done has to be known. When others go on
        // with the run, they find it in the record of the calls.
        let others_go_on = work.stop.is_out_of_hands() || matches!(ended, Err(AgentError::Store(_)));
        if !results.is_empty() && !others_go_on {
            self.save(work, NewMessage::from_user(scene.conversation.active_leaf_id, results)).await?;
        }
        ended
    }

    async fn answer_calls(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        mut progress: Progress,
        budget: &Budget,
        results: &mut Vec<Block>,
    ) -> Result<bool, AgentError> {
        for call in std::mem::take(&mut progress.pending) {
            let times = progress.times(&call);
            let done = if times < MAX_IDENTICAL_CALLS {
                self.execute(work, scene, &call, budget).await?
            } else {
                Some(refused(&call, "you already made this exact call several times. Do something different, or stop."))
            };
            let Some(Executed { result, halt }) = done else { break };
            progress.repeated(&call);
            if matches!(&result, Block::ToolResult { details, .. } if details.change.is_some()) {
                progress.changed();
            }
            work.emit(RunEvent::ToolResult { result: Box::new(result.clone()) });
            results.push(result);
            if times > MAX_IDENTICAL_CALLS {
                return Err(AgentError::Stuck);
            }
            if halt {
                return Ok(true);
            }
            if work.stop.reason().is_some() {
                break;
            }
        }
        Ok(false)
    }

    /// `None` when it was told to stop before the call could run.
    async fn execute(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        call: &Call,
        budget: &Budget,
    ) -> Result<Option<Executed>, AgentError> {
        if let Some(done) = self.look_before(work, scene, call).await? {
            return Ok(Some(done));
        }
        // Read again: an answer to an earlier call may have changed the mode.
        let conversation = self.conversations.get(scene.conversation.id).await?;
        let mut request = ToolRequest {
            workspace: conversation.workspace.clone(),
            name: call.name.clone(),
            input: call.input.clone(),
            max_output_bytes: budget.tool_output_bytes(),
            approved: None,
        };
        if let Some(refusal) = self.ask_permission(work, &conversation, call, &mut request).await? {
            return Ok(Some(refusal));
        }
        // The last chance to stop. From here on, it runs.
        match work.stop.reason() {
            None => self.carry_out(work, &conversation, call, &request, budget).await.map(Some),
            Some(Reason::User) => Ok(Some(stopped(call))),
            Some(_) => Ok(None),
        }
    }

    /// Returns the result of a call that must not run, or that has already run.
    async fn look_before(&self, work: &Work<'_>, scene: &Scene, call: &Call) -> StoreResult<Option<Executed>> {
        // Reading half a path is harmless; writing half a file is not.
        let harmful = tools::access(&call.name) != Access::Read;
        let mistake = match call.defect {
            Some(Defect::Unreadable) => {
                Some("the function call was malformed. Call it again in the required format.".to_owned())
            }
            Some(Defect::CutOff) if harmful => Some(
                "the call was cut off before it ended, so nothing was changed. Write less at a time: create the file \
                 with the first part, then add the rest with edit_file."
                    .to_owned(),
            ),
            _ => tools::validate(&tools::offered(scene.conversation.mode), &call.name, &call.input).err(),
        };
        if let Some(mistake) = mistake {
            return Ok(Some(refused(call, &mistake)));
        }
        Ok(match self.calls.look(work.run.id, &call.id).await? {
            Attempted::Finished(result) => Some(Executed { result: *result, halt: false }),
            Attempted::Unknown if harmful => Some(refused(
                call,
                "the application stopped while this was running, so it may have been done, in whole or in part. Check \
                 the current state before you try again.",
            )),
            Attempted::Never | Attempted::Unknown => None,
        })
    }

    /// Returns the refusal of a call that may not run. The change that the user
    /// agreed to stays in the request.
    async fn ask_permission(
        &self,
        work: &Work<'_>,
        conversation: &Conversation,
        call: &Call,
        request: &mut ToolRequest,
    ) -> Result<Option<Executed>, AgentError> {
        let mut planned = None;
        if tools::access(&call.name) == Access::Edit {
            let plan = self.workspace.preview(request).await?;
            if plan.is_error {
                return Ok(Some(refused(call, &plan.content)));
            }
            planned = plan.change;
        }
        // The path that the model wrote may be a link to another place.
        let file = planned.as_ref().map(|change| change.path.as_str());
        match tools::permission(conversation.mode, call, file, &conversation.allowed_commands) {
            Permission::Granted => return Ok(None),
            Permission::Forbidden => {
                return Ok(Some(refused(call, "this conversation is in read-only mode, so nothing can be changed.")));
            }
            Permission::AskUser => {}
        }
        match self.ask_user(work, call, planned.as_ref()).await? {
            Some(Decision::Deny { feedback }) => return Ok(Some(denied(call, feedback.trim()))),
            Some(Decision::AllowAlways) => self.stop_asking(work, conversation, call).await?,
            Some(Decision::Allow) | None => {}
        }
        request.approved = planned;
        Ok(None)
    }

    async fn carry_out(
        &self,
        work: &Work<'_>,
        conversation: &Conversation,
        call: &Call,
        request: &ToolRequest,
        budget: &Budget,
    ) -> Result<Executed, AgentError> {
        let started = Instant::now();
        self.calls.start(work.ticket, &call.id).await?;
        work.phase(Phase::RunningTool);
        work.emit(RunEvent::ToolStart { tool_use_id: call.id.clone() });
        let (outcome, mut details) = if call.name == tool::RUN_COMMAND {
            self.run_command(work, call, conversation, budget).await?
        } else {
            (self.workspace.call(request).await?, ResultDetails::default())
        };
        if let Some(file) = outcome.change {
            details.change = Some(self.record(conversation, call, file).await?);
        }
        details.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let content = if outcome.is_error && call.name != tool::RUN_COMMAND {
            format!("Error: {}", outcome.content)
        } else {
            outcome.content
        };
        let result = Block::ToolResult { tool_use_id: call.id.clone(), content, is_error: outcome.is_error, details };
        self.calls.finish(work.ticket, &call.id, &result).await?;
        Ok(Executed { result, halt: false })
    }

    async fn record(&self, conversation: &Conversation, call: &Call, file: FileChange) -> StoreResult<ChangeSummary> {
        let stat = diff::between(file.before.as_deref(), file.after.as_deref()).stat;
        let (path, kind) = (file.path.clone(), file.kind);
        let id = self
            .changes
            .record(NewChange {
                conversation_id: conversation.id,
                tool_use_id: call.id.clone(),
                workspace: conversation.workspace.clone(),
                file,
                stat,
            })
            .await?;
        Ok(ChangeSummary { id, path, kind, stat })
    }

    /// `None` when it was told to stop before an answer came.
    async fn ask_user(
        &self,
        work: &Work<'_>,
        call: &Call,
        planned: Option<&FileChange>,
    ) -> StoreResult<Option<Decision>> {
        let run = work.run.id;
        let mut signals = self.signals.subscribe();
        let mut decision = self.calls.ask(work.ticket, &call.id).await?;
        if decision.is_some() {
            return Ok(decision);
        }
        work.phase(Phase::WaitingApproval);
        work.emit(RunEvent::ApprovalRequested {
            tool_use_id: call.id.clone(),
            path: planned.map(|change| change.path.clone()),
            preview: planned.map(|change| diff::between(change.before.as_deref(), change.after.as_deref())),
        });
        while decision.is_none() && work.stop.reason().is_none() {
            tokio::select! {
                () = work.stop.token().cancelled() => {}
                () = signals.wait_for(Signal::Control(run)) => {
                    decision = self.calls.decision(run, &call.id).await?;
                }
            }
        }
        work.emit(RunEvent::ApprovalResolved { tool_use_id: call.id.clone() });
        Ok(decision)
    }

    async fn stop_asking(&self, work: &Work<'_>, conversation: &Conversation, call: &Call) -> StoreResult<()> {
        if tools::access(&call.name) == Access::Edit {
            // The other modes already ask less than this.
            if conversation.mode == Mode::Ask {
                let mode = Mode::AcceptEdits;
                let patch = ConversationPatch { mode: Some(mode), ..ConversationPatch::default() };
                self.conversations.update(conversation.id, patch).await?;
                work.emit(RunEvent::Mode { mode });
            }
        } else if let Some(command) = call.input.get("command").and_then(Value::as_str) {
            self.conversations.allow_command(conversation.id, command.trim()).await?;
        }
        Ok(())
    }

    async fn run_command(
        &self,
        work: &Work<'_>,
        call: &Call,
        conversation: &Conversation,
        budget: &Budget,
    ) -> Result<(ToolOutcome, ResultDetails), AgentError> {
        let text = |name| call.input.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        let request = CommandRequest {
            workspace: conversation.workspace.clone(),
            command: text("command"),
            timeout_seconds: tools::time_limit(&call.input),
        };
        let (output, ending) = self
            .workspace
            .command(&request, work.stop.token(), &mut |data| {
                work.emit(RunEvent::ToolOutput { tool_use_id: call.id.clone(), data: data.to_owned() });
            })
            .await?;
        let content = output::describe(&output, &ending, request.timeout_seconds, budget.tool_output_bytes());
        let details = ResultDetails { exit_code: ending.code, timed_out: ending.timed_out, ..ResultDetails::default() };
        Ok((ToolOutcome { content, is_error: ending.code != Some(0), change: None }, details))
    }
}

/// The call did not run, and the model is told why so that it can do better.
fn refused(call: &Call, reason: &str) -> Executed {
    Executed { result: failure(call, format!("Error: {reason}"), false), halt: false }
}

fn stopped(call: &Call) -> Executed {
    Executed { result: failure(call, "Error: the user stopped before this ran.".to_owned(), true), halt: true }
}

/// A refusal with a reason is guidance to keep going; one without ends the turn.
fn denied(call: &Call, feedback: &str) -> Executed {
    let mut content = "The user declined this action. Nothing was changed.".to_owned();
    if !feedback.is_empty() {
        content = format!("{content} They said: {feedback}");
    }
    Executed { result: failure(call, content, true), halt: feedback.is_empty() }
}

fn failure(call: &Call, content: String, denied: bool) -> Block {
    let details = ResultDetails { denied, ..ResultDetails::default() };
    Block::ToolResult { tool_use_id: call.id.clone(), content, is_error: true, details }
}
