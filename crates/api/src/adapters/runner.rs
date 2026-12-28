//! Client for the runner, the only process allowed to touch the user's files.

use std::time::Duration;

use astor_core::{
    domain::output::Ending,
    ports::{Workspace, WorkspaceError, WorkspaceResult},
};
use astor_protocol::{
    CommandEvent, CommandRequest, ErrorBody, FileChange, FolderListing, RevertRequest, ToolOutcome, ToolRequest,
    WorkspaceSummary,
};
use async_trait::async_trait;
use reqwest::{RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::{Endpoint, ndjson::Lines};

const TOOL_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Runner {
    endpoint: Endpoint,
    token: String,
}

impl Runner {
    pub fn new(endpoint: Endpoint, token: String) -> Self {
        Self { endpoint, token }
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> WorkspaceResult<T> {
        self.send(request.timeout(TOOL_TIMEOUT)).await?.json().await.map_err(unreachable)
    }

    async fn send(&self, request: RequestBuilder) -> WorkspaceResult<Response> {
        let response = request.bearer_auth(&self.token).send().await.map_err(unreachable)?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let message = response.json::<ErrorBody>().await.map_or_else(|_| status.to_string(), |body| body.error);
        Err(match status {
            StatusCode::GONE => WorkspaceError::Gone,
            StatusCode::NOT_FOUND => WorkspaceError::NotFound(message),
            StatusCode::PAYLOAD_TOO_LARGE => WorkspaceError::TooLarge(message),
            // Not something that the user did.
            StatusCode::UNAUTHORIZED => unreachable(message),
            status if status.is_server_error() => unreachable(message),
            _ => WorkspaceError::Refused(message),
        })
    }
}

fn unreachable(error: impl std::fmt::Display) -> WorkspaceError {
    tracing::warn!(%error, "the runner failed");
    WorkspaceError::Unreachable
}

#[async_trait]
impl Workspace for Runner {
    async fn healthy(&self) -> bool {
        let request = self.endpoint.get("/health").timeout(Duration::from_secs(3));
        request.send().await.is_ok_and(|response| response.status().is_success())
    }

    async fn call(&self, request: &ToolRequest) -> WorkspaceResult<ToolOutcome> {
        self.json(self.endpoint.post("/v1/tools/call").json(request)).await
    }

    async fn preview(&self, request: &ToolRequest) -> WorkspaceResult<ToolOutcome> {
        self.json(self.endpoint.post("/v1/tools/preview").json(request)).await
    }

    async fn revert(&self, workspace: String, change: FileChange) -> WorkspaceResult<ToolOutcome> {
        self.json(self.endpoint.post("/v1/changes/revert").json(&RevertRequest { workspace, change })).await
    }

    /// Dropping the connection is how the runner learns that it must stop.
    async fn command(
        &self,
        request: &CommandRequest,
        cancel: &CancellationToken,
        on_output: &mut (dyn FnMut(&str) + Send),
    ) -> WorkspaceResult<(String, Ending)> {
        const CANCELLED: Ending = Ending { code: None, timed_out: false, cancelled: true };
        let started = timeout(TOOL_TIMEOUT, self.send(self.endpoint.post("/v1/commands").json(request)));
        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok((String::new(), CANCELLED)),
            response = started => response.map_err(unreachable)??,
        };
        let mut lines = Lines::new(Box::pin(response.bytes_stream()));
        let mut output = String::new();
        loop {
            let event = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok((output, CANCELLED)),
                event = lines.next::<CommandEvent>() => event,
            };
            match event {
                Some(Ok(CommandEvent::Output { data })) => {
                    on_output(&data);
                    output.push_str(&data);
                }
                Some(Ok(CommandEvent::Exit { code, timed_out })) => {
                    return Ok((output, Ending { code, timed_out, cancelled: false }));
                }
                Some(Err(error)) => return Err(unreachable(error)),
                None => return Ok((output, Ending::default())),
            }
        }
    }

    async fn folders(&self, path: &str) -> WorkspaceResult<FolderListing> {
        self.json(self.endpoint.get("/v1/folders").query(&[("path", path)])).await
    }

    async fn summary(&self, workspace: &str) -> WorkspaceResult<WorkspaceSummary> {
        self.json(self.endpoint.get("/v1/summary").query(&[("workspace", workspace)])).await
    }

    async fn suggest(&self, workspace: &str, query: &str) -> WorkspaceResult<Vec<String>> {
        self.json(self.endpoint.get("/v1/suggest").query(&[("workspace", workspace), ("query", query)])).await
    }

    async fn file(&self, workspace: &str, path: &str) -> WorkspaceResult<Vec<u8>> {
        let request = self.endpoint.get("/v1/file").query(&[("workspace", workspace), ("path", path)]);
        let response = self.send(request.timeout(TOOL_TIMEOUT)).await?;
        Ok(response.bytes().await.map_err(unreachable)?.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use tokio::net::TcpListener;

    use super::*;
    use crate::adapters::Address;

    #[tokio::test]
    async fn a_command_can_be_stopped_before_it_says_anything() {
        // Accepts whoever comes and never says a word.
        let deaf = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = Address::Http(format!("http://{}", deaf.local_addr().unwrap()));
        let runner = Runner::new(Endpoint::new(&address).unwrap(), "token".to_owned());
        let request = CommandRequest { workspace: "/".into(), command: "sleep 9".into(), timeout_seconds: 9 };
        let (cancel, started) = (CancellationToken::new(), Instant::now());
        let stop = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        };
        let mut ignore = |_: &str| {};
        let (done, ()) = tokio::join!(runner.command(&request, &cancel, &mut ignore), stop);
        assert!(done.unwrap().1.cancelled);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
