//! Client for the painter, a large model with a service of its own. Neither the
//! graphics card nor the memory has room for it and another one, so those that
//! write leave before it starts, and wait for it to end.

use std::{sync::Arc, time::Duration};

use astor_core::ports::{Models, OnPainted, Painted, Painter, PainterError};
use astor_protocol::{
    ErrorBody,
    painting::{PaintEvent, PaintRequest},
};
use async_trait::async_trait;
use reqwest::{RequestBuilder, Response};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::{Endpoint, Speech, lines::Lines};

/// For a model to leave. One that is in the middle of an answer ends it first.
const TIME_TO_LEAVE: Duration = Duration::from_mins(3);
/// The painter gives up on a picture before this.
const LONGEST_PAINTING: Duration = Duration::from_mins(25);

/// The service that paints.
#[derive(Clone)]
pub struct Easel(Endpoint);

impl Easel {
    pub fn new(endpoint: Endpoint) -> Self {
        Self(endpoint)
    }

    /// Waits until nothing is being painted, by this process or by another. A
    /// service that is not running does not paint either.
    pub async fn idle(&self) {
        let request = self.0.get("/idle").timeout(LONGEST_PAINTING);
        if let Err(error) = request.send().await {
            tracing::debug!(%error, "nobody can tell whether something is being painted");
        }
    }

    /// Fails with what keeps it from painting, if anything does.
    async fn check(&self) -> Result<(), PainterError> {
        accepted(self.0.get("/health").timeout(Duration::from_secs(3))).await.map(drop)
    }

    async fn paint(&self, request: &PaintRequest, on_painted: OnPainted<'_>) -> Result<Vec<u8>, PainterError> {
        let response = accepted(self.0.post("/paint").json(request)).await?;
        let mut lines = Lines::new(Box::pin(response.bytes_stream()));
        while let Some(line) = lines.next().await {
            match line.unwrap_or_else(|error| PaintEvent::Failed(error.to_string())) {
                PaintEvent::Step { done, of } => on_painted(Painted::Step { step: done, steps: of }),
                PaintEvent::Picture(picture) => return Ok(picture),
                PaintEvent::Failed(reason) => {
                    tracing::warn!(reason, "the painting failed");
                    return Err(PainterError::Failed);
                }
            }
        }
        Err(PainterError::Failed)
    }
}

/// The answer, unless it is a refusal, which comes with words for the model.
async fn accepted(request: RequestBuilder) -> Result<Response, PainterError> {
    let response = request.send().await.map_err(unreachable)?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let refusal: ErrorBody = response.json().await.map_err(|_| unreachable(status))?;
    Err(PainterError::Refused(refusal.error))
}

fn unreachable(error: impl std::fmt::Display) -> PainterError {
    tracing::warn!(%error, "the painter is not answering");
    PainterError::Unreachable
}

/// Paints with the whole graphics card to itself.
pub struct LonePainter {
    pub easel: Easel,
    pub models: Arc<dyn Models>,
    pub speech: Option<Speech>,
}

impl LonePainter {
    async fn make_room(&self) {
        if let Some(speech) = &self.speech
            && let Err(problem) = speech.rest().await
        {
            tracing::warn!("the voice keeps its place on the graphics card: {problem}");
        }
        // Where there is nobody to ask, there is no model either.
        for model in self.models.loaded().await.unwrap_or_default() {
            if let Err(error) = self.models.unload(&model.name).await {
                tracing::warn!(%error, "cannot tell {} to leave", model.name);
            }
        }
        while self.models.loaded().await.is_ok_and(|loaded| !loaded.is_empty()) {
            sleep(Duration::from_millis(200)).await;
        }
    }
}

#[async_trait]
impl Painter for LonePainter {
    async fn is_answering(&self) -> bool {
        self.easel.check().await.is_ok()
    }

    async fn paint(
        &self,
        request: &PaintRequest,
        cancel: &CancellationToken,
        on_painted: OnPainted<'_>,
    ) -> Result<Option<Vec<u8>>, PainterError> {
        let work = async {
            // Before the model leaves, since it would have to come back to say it.
            self.easel.check().await?;
            if timeout(TIME_TO_LEAVE, self.make_room()).await.is_err() {
                let reason = "another program is using the graphics card. Do not try again: tell the user, who can \
                              close it.";
                return Err(PainterError::Refused(reason.to_owned()));
            }
            self.easel.paint(request, on_painted).await
        };
        // Whoever stops listening stops the painter.
        tokio::select! {
            () = cancel.cancelled() => Ok(None),
            picture = work => picture.map(Some),
        }
    }
}
