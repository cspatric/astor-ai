//! Having a picture painted, and leaving it in the folder.

use std::sync::Arc;

use astor_protocol::{
    ToolOutcome, ToolRequest,
    painting::{Canvas, PaintRequest, Shape},
    tool,
};
use serde::Deserialize as _;
use serde_json::Value;
use uuid::Uuid;

use super::{AgentError, Work};
use crate::{
    domain::{message::Call, picture::SHOWN, run::RunEvent},
    ports::{Files, Painted, Painter, StoreError, Workspace},
};

/// What it takes to paint.
#[derive(Clone)]
pub struct Studio {
    pub painter: Arc<dyn Painter>,
    /// The pictures that the user sent, which are in no folder.
    pub files: Arc<dyn Files>,
}

impl Studio {
    /// `None` when it was told to stop before there was a picture.
    pub(super) async fn paint(
        &self,
        work: &Work<'_>,
        workspace: &dyn Workspace,
        call: &Call,
        request: &ToolRequest,
    ) -> Result<Option<ToolOutcome>, AgentError> {
        let text = |name: &str| call.input.get(name).and_then(Value::as_str).unwrap_or_default();
        let canvas = if call.name == tool::EDIT_IMAGE {
            match self.original(workspace, request).await? {
                Ok(picture) => Canvas::Picture(picture),
                Err(reason) => return Ok(Some(failed(reason))),
            }
        } else {
            Canvas::Blank(Shape::deserialize(&call.input["shape"]).unwrap_or_default())
        };
        let painting = PaintRequest { prompt: text("prompt").to_owned(), canvas };
        let mut tell = |painted| {
            work.emit(match painted {
                Painted::Phase(phase) => RunEvent::Status { phase },
                Painted::Step { step, steps } => RunEvent::ToolProgress { tool_use_id: call.id.clone(), step, steps },
            });
        };
        Ok(match self.painter.paint(&painting, work.stop.token(), &mut tell).await {
            Ok(None) => None,
            Ok(made) => {
                let saved = workspace.call(&ToolRequest { made, ..request.clone() }).await?;
                let shown = if saved.is_error { "" } else { SHOWN };
                Some(ToolOutcome { content: format!("{} {shown}", saved.content).trim_end().to_owned(), ..saved })
            }
            Err(error) => Some(failed(error.to_string())),
        })
    }

    /// The picture that has to change, or why there is none.
    async fn original(
        &self,
        workspace: &dyn Workspace,
        request: &ToolRequest,
    ) -> Result<Result<Vec<u8>, String>, StoreError> {
        let picture = request.input.get("picture").and_then(Value::as_str).unwrap_or_default();
        let Ok(id) = Uuid::parse_str(picture) else {
            return Ok(workspace.file(&request.workspace, picture).await.map_err(|error| error.to_string()));
        };
        match self.files.contents(id).await {
            Ok(sent) => Ok(Ok(sent.data)),
            Err(StoreError::NotFound(_)) => {
                Ok(Err("this picture is no longer kept. Ask the user to send it again.".to_owned()))
            }
            Err(error) => Err(error),
        }
    }
}

fn failed(reason: String) -> ToolOutcome {
    ToolOutcome { content: reason, is_error: true, change: None }
}
