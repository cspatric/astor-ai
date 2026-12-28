//! Who gets to use the model next.
//!
//! There is a single GPU, so answers are written one at a time. Ollama has a
//! line too, but it serves in order of arrival. This one knows whether somebody
//! is waiting: work that nobody waits for gives way at once and is done later.
//! That work never loads a model either: it waits until somebody else needs it.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

use crate::{
    domain::run::Phase,
    ports::{Completion, LanguageModel, ModelError, Models, OnWritten, Request, Urgency, Written},
};

pub struct TurnQueue {
    model: Arc<dyn LanguageModel>,
    models: Arc<dyn Models>,
    turn: Semaphore,
    /// People being answered or waiting for it.
    people: watch::Sender<usize>,
}

impl TurnQueue {
    pub fn new(model: Arc<dyn LanguageModel>, models: Arc<dyn Models>) -> Self {
        Self { model, models, turn: Semaphore::new(1), people: watch::Sender::new(0) }
    }

    async fn for_somebody(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let _somebody = Somebody::arrives(&self.people);
        let _turn = if let Ok(turn) = self.turn.try_acquire() {
            turn
        } else {
            on_written(Written::Phase(Phase::Queued));
            tokio::select! {
                () = cancel.cancelled() => return Ok(Completion::cancelled()),
                turn = self.turn.acquire() => turn.expect("the line never closes"),
            }
        };
        self.model.complete(request, cancel, on_written).await
    }

    async fn for_nobody(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let mut people = self.people.subscribe();
        let _turn = tokio::select! {
            () = cancel.cancelled() => return Ok(Completion::cancelled()),
            turn = self.turn.acquire() => turn.expect("the line never closes"),
        };
        if !self.models.loaded().await?.iter().any(|loaded| loaded.name == request.model) {
            return Err(ModelError::NotLoaded);
        }
        if *people.borrow_and_update() > 0 {
            return Err(ModelError::Preempted);
        }
        let give_way = cancel.child_token();
        let mut writing = self.model.complete(request, &give_way, on_written);
        let somebody_arrives = async { drop(people.wait_for(|people| *people > 0).await) };
        tokio::select! {
            done = &mut writing => done,
            () = somebody_arrives => {
                give_way.cancel();
                // Until the model has really stopped, the turn is not over.
                writing.await?;
                Err(ModelError::Preempted)
            }
        }
    }
}

#[async_trait]
impl LanguageModel for TurnQueue {
    async fn complete(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        match request.urgency {
            Urgency::Interactive => self.for_somebody(request, cancel, on_written).await,
            Urgency::Background => self.for_nobody(request, cancel, on_written).await,
        }
    }
}

struct Somebody<'a>(&'a watch::Sender<usize>);

impl<'a> Somebody<'a> {
    fn arrives(people: &'a watch::Sender<usize>) -> Self {
        people.send_modify(|people| *people += 1);
        Self(people)
    }
}

impl Drop for Somebody<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|people| *people -= 1);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::domain::{
        model::{LoadedModel, Model},
        prompt::{Block, StopReason, Usage},
    };

    /// Takes a while to say one word.
    struct Slow;

    #[async_trait]
    impl LanguageModel for Slow {
        async fn complete(
            &self,
            _: Request,
            cancel: &CancellationToken,
            _: OnWritten<'_>,
        ) -> Result<Completion, ModelError> {
            tokio::select! {
                () = cancel.cancelled() => Ok(Completion::cancelled()),
                () = tokio::time::sleep(Duration::from_secs(10)) => Ok(Completion {
                    blocks: vec![Block::text("done")],
                    stop_reason: StopReason::EndTurn,
                    usage: Usage::default(),
                    ..Completion::cancelled()
                }),
            }
        }
    }

    #[async_trait]
    impl Models for Slow {
        async fn installed(&self) -> Result<Vec<Model>, ModelError> {
            unreachable!()
        }

        async fn find(&self, _: &str) -> Result<Model, ModelError> {
            unreachable!()
        }

        async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError> {
            Ok(vec![LoadedModel { name: "loaded".into(), size: 0, size_vram: 0, expires_at: None }])
        }

        async fn unload(&self, _: &str) -> Result<(), ModelError> {
            unreachable!()
        }
    }

    fn request(urgency: Urgency) -> Request {
        Request { model: "loaded".into(), urgency, ..Request::default() }
    }

    #[tokio::test(start_paused = true)]
    async fn only_somebody_waiting_is_worth_loading_a_model() {
        let line = TurnQueue::new(Arc::new(Slow), Arc::new(Slow));
        let ask = async |urgency| {
            let request = Request { model: "other".into(), ..request(urgency) };
            line.complete(request, &CancellationToken::new(), &mut |_| {}).await
        };
        assert!(matches!(ask(Urgency::Background).await, Err(ModelError::NotLoaded)));
        assert_eq!(ask(Urgency::Interactive).await.unwrap().stop_reason, StopReason::EndTurn);
    }

    #[tokio::test(start_paused = true)]
    async fn somebody_waiting_goes_before_work_that_can_wait() {
        let line = Arc::new(TurnQueue::new(Arc::new(Slow), Arc::new(Slow)));
        let ask = |urgency| {
            let line = line.clone();
            async move {
                let mut phases = Vec::new();
                let done = line
                    .complete(request(urgency), &CancellationToken::new(), &mut |written| phases.push(written))
                    .await
                    .map(|completion| completion.stop_reason);
                (done, phases)
            }
        };

        let background = tokio::spawn(ask(Urgency::Background));
        tokio::time::sleep(Duration::from_secs(1)).await;
        let first = tokio::spawn(ask(Urgency::Interactive));
        assert!(matches!(background.await.unwrap().0, Err(ModelError::Preempted)));

        // Background work that is ahead in the line gets its turn, and gives it up.
        let background = tokio::spawn(ask(Urgency::Background));
        tokio::time::sleep(Duration::from_secs(1)).await;
        let second = tokio::spawn(ask(Urgency::Interactive));
        assert!(matches!(background.await.unwrap().0, Err(ModelError::Preempted)));

        let (done, phases) = first.await.unwrap();
        assert_eq!((done.unwrap(), phases), (StopReason::EndTurn, vec![Written::Phase(Phase::Queued)]));
        assert_eq!(second.await.unwrap().0.unwrap(), StopReason::EndTurn);
        assert_eq!(ask(Urgency::Background).await.0.unwrap(), StopReason::EndTurn);
    }
}
