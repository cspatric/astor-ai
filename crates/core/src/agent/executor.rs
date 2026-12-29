//! Doing what the model calls for, once it is allowed.

use std::{sync::Arc, time::Instant};

use astor_protocol::{CommandRequest, FileChange, ToolOutcome, ToolRequest, tool};
use serde_json::Value;

use super::{
    AgentError, Work,
    context::Scene,
    internet,
    permissions::{PermissionManager, Verdict},
    studio::Studio,
};
use crate::{
    domain::{
        budget::Budget,
        change::NewChange,
        conversation::{Conversation, ConversationSummary},
        diagram, diff,
        guardrails::{Category, Warning},
        message::{Block, Call, ChangeSummary, DeadEnd, Defect, Mention, Message, ResultDetails, visible_text},
        output, picture,
        progress::Progress,
        recall::describe,
        run::{Phase, RunEvent},
        tools::{self, Access, ToolRegistry},
    },
    ports::{Attempted, Calls, Changes, Conversations, StoreResult, Web, Workspace},
    recall::Recall,
    stop::Reason,
};

/// One more gets a warning instead.
const MAX_IDENTICAL_CALLS: usize = 3;

pub struct ToolExecutor {
    pub tools: Arc<ToolRegistry>,
    pub permissions: PermissionManager,
    pub conversations: Arc<dyn Conversations>,
    pub calls: Arc<dyn Calls>,
    pub changes: Arc<dyn Changes>,
    pub workspace: Arc<dyn Workspace>,
    /// Without it, the tools of the internet are not in the registry either.
    pub web: Option<Arc<dyn Web>>,
    /// Nor those that paint, without this.
    pub studio: Option<Studio>,
    pub recall: Option<Arc<Recall>>,
}

struct Executed {
    result: Block,
    /// Whether the turn ends here.
    halt: bool,
}

impl ToolExecutor {
    /// Goes through the calls in order. Each result is in `results` as soon as
    /// there is one, however this ends. Tells whether the turn ends here.
    pub(super) async fn answer(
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
                Some(repeated(&call))
            };
            let Some(Executed { result, halt }) = done else { break };
            progress.repeated(&call);
            if matches!(&result, Block::ToolResult { details, .. } if details.change.is_some()) {
                progress.changed();
            }
            work.emit(RunEvent::ToolResult { result: Box::new(result.clone()) });
            results.push(result);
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
        // A name that does not exist is refused just below.
        let access = self.tools.access(&call.name).unwrap_or(Access::Read);
        if let Some(done) = self.look_before(work, scene, call, access).await? {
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
            hide_secrets: scene.settings.guardrails.covers(Category::Secrets),
            made: None,
        };
        if let Err(mistake) = picture::point_at(&mut request.input, &scene.thread) {
            return Ok(Some(refused(call, &mistake)));
        }
        match self.permissions.review(work, scene, &conversation, call, access, &mut request).await? {
            Verdict::Granted => {}
            Verdict::Refused(reason) => return Ok(Some(refused(call, &reason))),
            Verdict::Denied(feedback) => return Ok(Some(denied(call, &feedback))),
            Verdict::Blocked(warning) => return Ok(Some(blocked(call, warning))),
        }
        // The last chance to stop. From here on, it runs.
        let done = match work.stop.reason() {
            None => self.carry_out(work, &conversation, &scene.thread, call, &request, budget).await?,
            Some(_) => None,
        };
        Ok(done.or_else(|| (work.stop.reason() == Some(Reason::User)).then(|| stopped(call))))
    }

    /// Returns the result of a call that must not run, or that has already run.
    async fn look_before(
        &self,
        work: &Work<'_>,
        scene: &Scene,
        call: &Call,
        access: Access,
    ) -> StoreResult<Option<Executed>> {
        // Reading half a path is harmless; writing half a file is not.
        let harmful = matches!(access, Access::Edit | Access::Execute);
        let mistake = match call.defect {
            Some(Defect::Unreadable) => {
                Some("the function call was malformed. Call it again in the required format.".to_owned())
            }
            Some(Defect::CutOff) if harmful => Some(
                "the call was cut off before it ended, so nothing was changed. Write less at a time: create the file \
                 with the first part, then add the rest with edit_file."
                    .to_owned(),
            ),
            Some(Defect::CutOff) if access == Access::Show => {
                Some("the call was cut off before it ended, so nothing was drawn. Draw a smaller one.".to_owned())
            }
            _ => {
                let reach = scene.settings.reach(&scene.model);
                self.tools.validate(scene.conversation.mode, reach, &call.name, &call.input).err()
            }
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

    /// `None` when it was told to stop and nothing came of it.
    async fn carry_out(
        &self,
        work: &Work<'_>,
        conversation: &Conversation,
        thread: &[Message],
        call: &Call,
        request: &ToolRequest,
        budget: &Budget,
    ) -> Result<Option<Executed>, AgentError> {
        let started = Instant::now();
        self.calls.start(work.ticket, &call.id).await?;
        work.phase(Phase::RunningTool);
        work.emit(RunEvent::ToolStart { tool_use_id: call.id.clone() });
        let (outcome, mut details) = match call.name.as_str() {
            tool::RUN_COMMAND => self.run_command(work, call, request, budget).await?,
            tool::DRAW_DIAGRAM => (show_diagram(call), ResultDetails::default()),
            tool::CREATE_IMAGE | tool::EDIT_IMAGE if let Some(studio) = &self.studio => {
                match studio.paint(work, &*self.workspace, call, request).await? {
                    Some(outcome) => (outcome, ResultDetails::default()),
                    None => return Ok(None),
                }
            }
            tool::SEARCH_CONVERSATIONS if let Some(recall) = &self.recall => {
                let searching = search_conversations(recall, call, conversation, thread, budget.tool_output_bytes());
                match work.stop.token().run_until_cancelled(searching).await {
                    Some(found) => found?,
                    None => return Ok(None),
                }
            }
            tool::WEB_SEARCH | tool::WEB_FETCH if let Some(web) = &self.web => {
                let appetite =
                    internet::Appetite { effort: conversation.effort, max_bytes: budget.tool_output_bytes() };
                match internet::look_up(web.as_ref(), call, thread, appetite, work.stop.token()).await {
                    Some(found) => found,
                    None => return Ok(None),
                }
            }
            _ => (self.workspace.call(request).await?, ResultDetails::default()),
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
        Ok(Some(Executed { result, halt: false }))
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

    async fn run_command(
        &self,
        work: &Work<'_>,
        call: &Call,
        asked: &ToolRequest,
        budget: &Budget,
    ) -> Result<(ToolOutcome, ResultDetails), AgentError> {
        let text = |name| call.input.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        let request = CommandRequest {
            workspace: asked.workspace.clone(),
            command: text("command"),
            timeout_seconds: tools::time_limit(&call.input),
        };
        let (output, ending) = self
            .workspace
            .command(&request, work.stop.token(), &mut |data| {
                work.emit(RunEvent::ToolOutput { tool_use_id: call.id.clone(), data: data.to_owned() });
            })
            .await?;
        let max = budget.tool_output_bytes();
        let content = output::describe(&output, &ending, request.timeout_seconds, max, asked.hide_secrets);
        let details = ResultDetails { exit_code: ending.code, timed_out: ending.timed_out, ..ResultDetails::default() };
        Ok((ToolOutcome { content, is_error: ending.code != Some(0), change: None }, details))
    }
}

/// `reader` is the conversation that wants to know, and `thread` what was said in it.
async fn search_conversations(
    recall: &Recall,
    call: &Call,
    reader: &Conversation,
    thread: &[Message],
    max: usize,
) -> StoreResult<(ToolOutcome, ResultDetails)> {
    let query = call.input.get("query").and_then(Value::as_str).unwrap_or_default();
    let found = recall.find(query, reader).await?;
    let asked = thread.iter().rfind(|message| message.is_request());
    let asked = asked.map_or_default(|message| visible_text(&message.content));
    let content = describe(&asked, &found, max, &jiff::ZonedDateTime::now());
    let mut conversations: Vec<Mention> = Vec::new();
    for ConversationSummary { id, title, .. } in found.into_iter().map(|found| found.conversation) {
        if conversations.iter().all(|known| known.id != id) {
            conversations.push(Mention { id, title });
        }
    }
    let details = ResultDetails { conversations, ..ResultDetails::default() };
    Ok((ToolOutcome { content, is_error: false, change: None }, details))
}

/// The page draws it from the call, so there is nothing to do but to say so.
fn show_diagram(call: &Call) -> ToolOutcome {
    let shown = diagram::show(call.input.get("mermaid").and_then(Value::as_str).unwrap_or_default());
    let (Ok(content) | Err(content)) = shown;
    ToolOutcome { content: content.to_owned(), is_error: shown.is_err(), change: None }
}

/// The call did not run, and the model is told why so that it can do better.
fn refused(call: &Call, reason: &str) -> Executed {
    Executed { result: failure(call, format!("Error: {reason}"), ResultDetails::default()), halt: false }
}

fn repeated(call: &Call) -> Executed {
    let content = "Error: you already made this exact call several times. Do something different, or stop.".to_owned();
    let details = ResultDetails { dead_end: Some(DeadEnd::Repeated), ..ResultDetails::default() };
    Executed { result: failure(call, content, details), halt: false }
}

/// A guardrail stopped the call. Models look for other ways to do what they were
/// refused, so they are told not to.
fn blocked(call: &Call, warning: Warning) -> Executed {
    let reason = warning.reason.refusal().unwrap_or_default();
    let content = format!("Error: {reason} Do not look for a way around this.");
    let details = ResultDetails { blocked: Some(warning), ..ResultDetails::default() };
    Executed { result: failure(call, content, details), halt: false }
}

fn stopped(call: &Call) -> Executed {
    Executed { result: failure(call, "Error: the user stopped before this ran.".to_owned(), declined()), halt: true }
}

/// A refusal with a reason is guidance to keep going; one without ends the turn.
fn denied(call: &Call, feedback: &str) -> Executed {
    let mut content = "The user declined this action. Nothing was changed.".to_owned();
    if !feedback.is_empty() {
        content = format!("{content} They said: {feedback}");
    }
    Executed { result: failure(call, content, declined()), halt: feedback.is_empty() }
}

fn declined() -> ResultDetails {
    ResultDetails { denied: true, ..ResultDetails::default() }
}

fn failure(call: &Call, content: String, details: ResultDetails) -> Block {
    Block::ToolResult { tool_use_id: call.id.clone(), content, is_error: true, details }
}
