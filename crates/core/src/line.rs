//! Who gets to use the model next.
//!
//! There is a single GPU, so answers are written one at a time. Ollama has a
//! line too, but it serves in order of arrival. This one knows whether somebody
//! is waiting: work that nobody waits for gives way at once and is done later.
//! That work never loads a model either: it waits until somebody else needs it.

use std::sync::Arc;

use astor_protocol::painting::PaintRequest;
use async_trait::async_trait;
use tokio::sync::{Semaphore, SemaphorePermit, watch};
use tokio_util::sync::CancellationToken;

use crate::{
    domain::run::Phase,
    ports::{
        Completion, LanguageModel, ModelError, Models, OnPainted, OnWritten, Painted, Painter, PainterError, Request,
        Urgency, Written,
    },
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

    /// The turn of somebody who is waiting, or `None` if they give up. They are
    /// told when there are others before them.
    async fn turn(&self, cancel: &CancellationToken, on_wait: impl FnOnce()) -> Option<Turn<'_>> {
        let somebody = Somebody::arrives(&self.people);
        let permit = if let Ok(permit) = self.turn.try_acquire() {
            permit
        } else {
            on_wait();
            tokio::select! {
                () = cancel.cancelled() => return None,
                permit = self.turn.acquire() => permit.expect("the line never closes"),
            }
        };
        Some(Turn { _permit: permit, _somebody: somebody })
    }

    /// For work that nobody waits for and that does not need the model, but would
    /// keep it from having the computer for itself. `None` when somebody arrived,
    /// and it was dropped.
    pub async fn aside<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut people = self.people.subscribe();
        let somebody_arrives = async { drop(people.wait_for(|people| *people > 0).await) };
        tokio::select! {
            biased;
            () = somebody_arrives => None,
            done = work => Some(done),
        }
    }

    async fn for_somebody(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let turn = self.turn(cancel, || on_written(Written::Phase(Phase::Queued))).await;
        let Some(_turn) = turn else { return Ok(Completion::cancelled()) };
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

/// Somebody who paints, in the same line: a picture takes the whole card, and
/// whoever asked for it is waiting.
pub struct PainterInLine {
    pub painter: Arc<dyn Painter>,
    pub line: Arc<TurnQueue>,
}

#[async_trait]
impl Painter for PainterInLine {
    async fn is_answering(&self) -> bool {
        self.painter.is_answering().await
    }

    async fn paint(
        &self,
        request: &PaintRequest,
        cancel: &CancellationToken,
        on_painted: OnPainted<'_>,
    ) -> Result<Option<Vec<u8>>, PainterError> {
        let turn = self.line.turn(cancel, || on_painted(Painted::Phase(Phase::Queued))).await;
        let Some(_turn) = turn else { return Ok(None) };
        on_painted(Painted::Phase(Phase::RunningTool));
        self.painter.paint(request, cancel, on_painted).await
    }
}

/// Lasts for as long as it is kept.
struct Turn<'a> {
    _permit: SemaphorePermit<'a>,
    _somebody: Somebody<'a>,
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

    use astor_protocol::painting::{Canvas, Shape};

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

    #[async_trait]
    impl Painter for Slow {
        async fn is_answering(&self) -> bool {
            true
        }

        async fn paint(
            &self,
            _: &PaintRequest,
            _: &CancellationToken,
            on_painted: OnPainted<'_>,
        ) -> Result<Option<Vec<u8>>, PainterError> {
            on_painted(Painted::Step { step: 0, steps: 4 });
            tokio::time::sleep(Duration::from_secs(100)).await;
            Ok(Some(b"PNG".to_vec()))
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

        // What does not need the model does not even begin.
        assert_eq!(line.aside(async { panic!("somebody is waiting") }).await, None::<()>);

        let (done, phases) = first.await.unwrap();
        assert_eq!((done.unwrap(), phases), (StopReason::EndTurn, vec![Written::Phase(Phase::Queued)]));
        assert_eq!(second.await.unwrap().0.unwrap(), StopReason::EndTurn);
        assert_eq!(ask(Urgency::Background).await.0.unwrap(), StopReason::EndTurn);
        assert_eq!(line.aside(async { 1 }).await, Some(1));
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_paints_while_somebody_is_answered_nor_the_other_way_round() {
        let line = Arc::new(TurnQueue::new(Arc::new(Slow), Arc::new(Slow)));
        let painter = Arc::new(PainterInLine { painter: Arc::new(Slow), line: line.clone() });
        let start = tokio::time::Instant::now();
        let answer = |urgency| {
            let line = line.clone();
            tokio::spawn(async move {
                let done = line.complete(request(urgency), &CancellationToken::new(), &mut |_| {}).await;
                (done.map(|completion| completion.stop_reason), start.elapsed().as_secs())
            })
        };
        let paint = |cancel: CancellationToken| {
            let painter = painter.clone();
            tokio::spawn(async move {
                let (mut seen, painting) =
                    (Vec::new(), PaintRequest { prompt: "A cat".into(), canvas: Canvas::Blank(Shape::Wide) });
                let picture = painter.paint(&painting, &cancel, &mut |painted| seen.push(painted)).await.unwrap();
                (picture, seen, start.elapsed().as_secs())
            })
        };
        let wait = || tokio::time::sleep(Duration::from_secs(1));

        let first = answer(Urgency::Interactive);
        wait().await;
        let (cancel, picture) = (CancellationToken::new(), paint(CancellationToken::new()));
        wait().await;
        let unwanted = paint(cancel.clone());
        let last = answer(Urgency::Interactive);
        wait().await;
        cancel.cancel();

        assert_eq!(unwanted.await.unwrap(), (None, vec![Painted::Phase(Phase::Queued)], 3));
        assert_eq!(first.await.unwrap().1, 10);
        let steps = [Phase::Queued, Phase::RunningTool].map(Painted::Phase).into_iter();
        let steps = steps.chain([Painted::Step { step: 0, steps: 4 }]).collect();
        assert_eq!(picture.await.unwrap(), (Some(b"PNG".to_vec()), steps, 110));
        assert_eq!(last.await.unwrap().1, 120);
    }
}
