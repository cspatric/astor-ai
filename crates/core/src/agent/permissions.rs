//! Who has to agree before a call runs, and asking them.

use std::sync::Arc;

use astor_protocol::{FileChange, ToolRequest};
use serde_json::Value;

use super::{AgentError, Work};
use crate::{
    domain::{
        conversation::{Conversation, ConversationPatch, Mode},
        diff,
        message::{Call, Defect},
        run::{Decision, Phase, RunEvent},
        tools::Access,
    },
    ports::{Calls, Conversations, Signal, Signals, StoreResult, Workspace},
};

/// Editors and git run what these folders say, on the user's computer and
/// without asking. That makes them a way out of the runner's container.
const RUN_BY_OTHERS: [&str; 3] = [".vscode", ".idea", ".husky"];

pub struct PermissionManager {
    pub conversations: Arc<dyn Conversations>,
    pub calls: Arc<dyn Calls>,
    pub signals: Arc<dyn Signals>,
    pub workspace: Arc<dyn Workspace>,
}

/// What came out of asking.
pub enum Verdict {
    Granted,
    /// Against the rules, and the model is told why.
    Refused(String),
    /// The user said no, perhaps with something to say about it.
    Denied(String),
}

/// What the rules say, before anybody is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Allow,
    Ask,
    Deny,
}

impl PermissionManager {
    /// The change that the user agrees to stays in the request, and nothing else
    /// may be written in its name.
    pub(super) async fn review(
        &self,
        work: &Work<'_>,
        conversation: &Conversation,
        call: &Call,
        access: Access,
        request: &mut ToolRequest,
    ) -> Result<Verdict, AgentError> {
        let mut planned = None;
        if access == Access::Edit {
            let plan = self.workspace.preview(request).await?;
            if plan.is_error {
                return Ok(Verdict::Refused(plan.content));
            }
            planned = plan.change;
        }
        // The path that the model wrote may be a link to another place.
        let file = planned.as_ref().map(|change| change.path.as_str());
        match rule(conversation.mode, access, call, file, &conversation.allowed_commands) {
            Rule::Allow => return Ok(Verdict::Granted),
            Rule::Deny => {
                let reason = "this conversation is in read-only mode, so nothing can be changed.";
                return Ok(Verdict::Refused(reason.to_owned()));
            }
            Rule::Ask => {}
        }
        match self.ask(work, call, planned.as_ref()).await? {
            Some(Decision::Deny { feedback }) => return Ok(Verdict::Denied(feedback.trim().to_owned())),
            Some(Decision::AllowAlways) => self.stop_asking(work, conversation, call, access).await?,
            Some(Decision::Allow) | None => {}
        }
        request.approved = planned;
        Ok(Verdict::Granted)
    }

    /// `None` when it was told to stop before an answer came.
    async fn ask(&self, work: &Work<'_>, call: &Call, planned: Option<&FileChange>) -> StoreResult<Option<Decision>> {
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
            warning: None,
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

    async fn stop_asking(
        &self,
        work: &Work<'_>,
        conversation: &Conversation,
        call: &Call,
        access: Access,
    ) -> StoreResult<()> {
        if access == Access::Edit {
            // The other modes already ask less than this.
            if conversation.mode == Mode::Ask {
                let mode = Mode::AcceptEdits;
                let patch = ConversationPatch { mode: Some(mode), ..ConversationPatch::default() };
                self.conversations.update(conversation.id, patch).await?;
                work.emit(RunEvent::Mode { mode });
            }
        } else if let Some(command) = command(call) {
            self.conversations.allow_command(conversation.id, command).await?;
        }
        Ok(())
    }
}

fn command(call: &Call) -> Option<&str> {
    call.input.get("command").and_then(Value::as_str).map(str::trim)
}

/// `file` is the one that an edit would change.
fn rule(mode: Mode, access: Access, call: &Call, file: Option<&str>, allowed_commands: &[String]) -> Rule {
    if access == Access::Read {
        return Rule::Allow;
    }
    if mode == Mode::Plan {
        return Rule::Deny;
    }
    let allowed = call.defect != Some(Defect::Quoted)
        && match (access, mode) {
            (_, Mode::Auto) => true,
            (Access::Edit, Mode::AcceptEdits) => !file.is_some_and(is_run_by_others),
            // Exact match only: a prefix rule would let "npm test; rm -rf ." through.
            (Access::Execute, _) => {
                command(call).is_some_and(|command| allowed_commands.iter().any(|allowed| allowed == command))
            }
            _ => false,
        };
    if allowed { Rule::Allow } else { Rule::Ask }
}

fn is_run_by_others(file: &str) -> bool {
    file.split('/').any(|part| RUN_BY_OTHERS.iter().any(|folder| part.eq_ignore_ascii_case(folder)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(input: Value) -> Call {
        Call { id: "1".into(), name: "any".into(), input, defect: None }
    }

    #[test]
    fn rules_follow_the_mode() {
        let table = [
            (Mode::Plan, Access::Read, Rule::Allow),
            (Mode::Plan, Access::Edit, Rule::Deny),
            (Mode::Plan, Access::Execute, Rule::Deny),
            (Mode::Ask, Access::Read, Rule::Allow),
            (Mode::Ask, Access::Edit, Rule::Ask),
            (Mode::Ask, Access::Execute, Rule::Ask),
            (Mode::AcceptEdits, Access::Edit, Rule::Allow),
            (Mode::AcceptEdits, Access::Execute, Rule::Ask),
            (Mode::Auto, Access::Execute, Rule::Allow),
        ];
        for (mode, access, expected) in table {
            let call = call(json!({"command": "npm test"}));
            assert_eq!(rule(mode, access, &call, None, &[]), expected, "{mode:?} {access:?}");
        }
    }

    #[test]
    fn some_edits_are_asked_about_even_when_edits_are_accepted() {
        let call = call(json!({"path": "docs/link"}));
        let asked = |mode, file| rule(mode, Access::Edit, &call, Some(file), &[]) == Rule::Ask;
        assert!(asked(Mode::AcceptEdits, ".vscode/tasks.json") && asked(Mode::AcceptEdits, "web/.Husky/pre-commit"));
        assert!(!asked(Mode::AcceptEdits, "src/vscode.rs") && !asked(Mode::Auto, ".vscode/tasks.json"));
    }

    #[test]
    fn what_may_be_a_quote_never_runs_by_itself() {
        let quoted = Call { defect: Some(Defect::Quoted), ..call(json!({"command": "npm test"})) };
        let check = |mode, access| rule(mode, access, &quoted, Some("a.md"), &["npm test".to_owned()]);
        assert_eq!(check(Mode::Auto, Access::Execute), Rule::Ask);
        assert_eq!(check(Mode::Ask, Access::Execute), Rule::Ask);
        assert_eq!(check(Mode::AcceptEdits, Access::Edit), Rule::Ask);
        assert_eq!(check(Mode::Plan, Access::Edit), Rule::Deny);
        assert_eq!(check(Mode::Ask, Access::Read), Rule::Allow);
    }

    #[test]
    fn remembered_commands_match_exactly() {
        let allowed = ["npm test".to_owned()];
        let check =
            |command: &str| rule(Mode::Ask, Access::Execute, &call(json!({ "command": command })), None, &allowed);
        assert_eq!(check("npm test"), Rule::Allow);
        assert_eq!(check("npm test; rm -rf ."), Rule::Ask);
    }
}
