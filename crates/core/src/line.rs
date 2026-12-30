//! Who gets to use the model next.
//!
//! There is a single GPU, so answers are written one at a time. Ollama has a
//! line too, but it serves in order of arrival. This one knows whether somebody
//! is waiting: work that nobody waits for gives way at once and is done later.
//! That work never loads a model either: it waits until somebody else needs it.
//! A model is only loaded ahead of time for somebody who is about to ask, and
//! that is over as soon as they have asked.

use std::{collections::BTreeMap, pin::pin, sync::Arc, time::Duration};

use astor_protocol::painting::PaintRequest;
use async_trait::async_trait;
use tokio::{
    sync::{Semaphore, SemaphorePermit, watch},
    time::sleep,
};
use tokio_util::sync::CancellationToken;

use crate::{
    domain::run::Phase,
    ports::{
        Completion, LanguageModel, ModelError, Models, OnPainted, OnWritten, Painted, Painter, PainterError, Request,
        Urgency, Written,
    },
};

/// For how long somebody is about to ask. After that they have changed their mind,
/// or have said again that they are.
pub const SOON: Duration = Duration::from_mins(1);

pub struct TurnQueue {
    model: Arc<dyn LanguageModel>,
    models: Arc<dyn Models>,
    turn: Semaphore,
    people: watch::Sender<People>,
    /// What those who wait for their turn have before them.
    ahead: watch::Sender<Ahead>,
}

impl TurnQueue {
    pub fn new(model: Arc<dyn LanguageModel>, models: Arc<dyn Models>) -> Self {
        let (people, ahead) = (watch::Sender::default(), watch::Sender::new(Ahead::Somebody));
        Self { model, models, turn: Semaphore::new(1), people, ahead }
    }

    /// The turn of somebody who is waiting, or `None` if they give up. In the
    /// meantime they are told what for. `needs` is a model, or nothing for who
    /// has no use for any.
    async fn turn(
        &self,
        needs: Option<&str>,
        cancel: &CancellationToken,
        mut on_wait: impl FnMut(Phase),
    ) -> Option<Turn<'_>> {
        let somebody = Somebody::arrives(&self.people, Person { needs: needs.map(str::to_owned), has_asked: true });
        let permit = if let Ok(permit) = self.turn.try_acquire() {
            permit
        } else {
            let (mut turn, mut ahead) = (pin!(self.turn.acquire()), self.ahead.subscribe());
            let mut told = None;
            loop {
                let phase = ahead.borrow_and_update().phase();
                if let Some(phase) = phase.filter(|phase| told != Some(*phase)) {
                    on_wait(phase);
                    told = Some(phase);
                }
                tokio::select! {
                    biased;
                    permit = &mut turn => break permit.expect("the line never closes"),
                    () = cancel.cancelled() => return None,
                    changed = ahead.changed() => changed.expect("the line is still there"),
                }
            }
        };
        self.ahead.send_replace(Ahead::Somebody);
        Some(Turn { _permit: permit, _somebody: somebody })
    }

    /// For work that nobody waits for and that does not need the model, but would
    /// keep it from having the computer for itself. `None` when somebody arrived,
    /// and it was dropped.
    pub async fn aside<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut people = self.people.subscribe();
        let somebody_arrives = async { drop(people.wait_for(|people| !people.0.is_empty()).await) };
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
        let turn = self.turn(Some(&request.model), cancel, |phase| on_written(Written::Phase(phase))).await;
        let Some(_turn) = turn else { return Ok(Completion::cancelled()) };
        self.model.complete(request, cancel, on_written).await
    }

    /// For somebody who is about to ask. Once they have, this gives way: what was
    /// read stays read, and the answer goes on from there. It also gives way to
    /// somebody else who is about to ask, if they need another model.
    async fn for_later(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let needs = request.model.clone();
        let somebody = Somebody::arrives(&self.people, Person { needs: Some(needs.clone()), has_asked: false });
        let (mut people, mut ahead) = (self.people.subscribe(), self.ahead.subscribe());
        let _turn = tokio::select! {
            () = cancel.cancelled() => return Ok(Completion::cancelled()),
            () = sleep(SOON) => return Err(ModelError::Preempted),
            turn = self.turn.acquire() => turn.expect("the line never closes"),
        };
        if people.borrow_and_update().hurry(somebody.at, &needs) != Hurry::None {
            return Err(ModelError::Preempted);
        }
        self.ahead.send_replace(Ahead::Astor(None));
        let give_way = cancel.child_token();
        let mut on_written = |written: Written| {
            if let Written::Phase(phase) = written {
                self.ahead.send_replace(Ahead::Astor(Some(phase)));
            }
            on_written(written);
        };
        let mut writing = self.model.complete(request, &give_way, &mut on_written);
        let has_to_go = async {
            drop(people.wait_for(|people| people.hurry(somebody.at, &needs) != Hurry::None).await);
            // Half of a model is of no use to anybody. All of it is, to who needs the same.
            tokio::select! {
                _ = people.wait_for(|people| people.hurry(somebody.at, &needs) == Hurry::ForAnother) => {}
                _ = ahead.wait_for(|ahead| ahead.phase() != Some(Phase::LoadingModel)) => {}
            }
        };
        tokio::select! {
            // It tells how far it is, and may have to go right then.
            biased;
            done = &mut writing => done,
            () = has_to_go => {
                give_way.cancel();
                writing.await?;
                Err(ModelError::Preempted)
            }
        }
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
        if !people.borrow_and_update().0.is_empty() {
            return Err(ModelError::Preempted);
        }
        self.ahead.send_replace(Ahead::Astor(None));
        let give_way = cancel.child_token();
        let mut writing = self.model.complete(request, &give_way, on_written);
        let somebody_arrives = async { drop(people.wait_for(|people| !people.0.is_empty()).await) };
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
            Urgency::Soon => self.for_later(request, cancel, on_written).await,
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
        let turn = self.line.turn(None, cancel, |phase| on_painted(Painted::Phase(phase))).await;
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

/// What somebody waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ahead {
    /// The answer of somebody else, or a picture.
    Somebody,
    /// Something that Astor does by itself, and leaves as soon as it can. When it
    /// gets a model ready, how far it is.
    Astor(Option<Phase>),
}

impl Ahead {
    /// What there is to tell about it.
    const fn phase(self) -> Option<Phase> {
        match self {
            Self::Somebody => Some(Phase::Queued),
            Self::Astor(phase) => phase,
        }
    }
}

/// Everybody who is being answered, who waits for it, or who is about to ask, in
/// the order in which they came.
#[derive(Debug, Default)]
struct People(BTreeMap<u64, Person>);

#[derive(Debug)]
struct Person {
    needs: Option<String>,
    has_asked: bool,
}

/// Why getting a model ready has to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hurry {
    None,
    /// Somebody has asked, and needs this very one.
    ForThis,
    ForAnother,
}

impl People {
    /// For whoever came `at` this point, and is about to need this model.
    fn hurry(&self, at: u64, model: &str) -> Hurry {
        let mut hurry = Hurry::None;
        for (&other, person) in &self.0 {
            let is_another = person.needs.as_deref() != Some(model);
            match (person.has_asked || other > at, is_another) {
                (true, true) => return Hurry::ForAnother,
                (true, false) if person.has_asked => hurry = Hurry::ForThis,
                _ => {}
            }
        }
        hurry
    }
}

/// One of the people, for as long as this is kept.
struct Somebody<'a> {
    people: &'a watch::Sender<People>,
    at: u64,
}

impl<'a> Somebody<'a> {
    fn arrives(people: &'a watch::Sender<People>, person: Person) -> Self {
        let mut at = 0;
        people.send_modify(|People(people)| {
            at = people.last_key_value().map_or(0, |(last, _)| last + 1);
            people.insert(at, person);
        });
        Self { people, at }
    }
}

impl Drop for Somebody<'_> {
    fn drop(&mut self) {
        self.people.send_modify(|People(people)| drop(people.remove(&self.at)));
    }
}

#[cfg(test)]
mod tests {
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
                () = sleep(Duration::from_secs(10)) => Ok(Completion {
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
            sleep(Duration::from_secs(100)).await;
            Ok(Some(b"PNG".to_vec()))
        }
    }

    fn request(urgency: Urgency) -> Request {
        Request { model: "loaded".into(), urgency, ..Request::default() }
    }

    /// Takes 4 seconds to load, and as many to read.
    struct Large;

    #[async_trait]
    impl LanguageModel for Large {
        async fn complete(
            &self,
            _: Request,
            cancel: &CancellationToken,
            on_written: OnWritten<'_>,
        ) -> Result<Completion, ModelError> {
            for phase in [Phase::LoadingModel, Phase::ReadingPrompt] {
                on_written(Written::Phase(phase));
                tokio::select! {
                    () = cancel.cancelled() => return Ok(Completion::cancelled()),
                    () = sleep(Duration::from_secs(4)) => {}
                }
            }
            Ok(Completion { stop_reason: StopReason::EndTurn, ..Completion::cancelled() })
        }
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
        sleep(Duration::from_secs(1)).await;
        let first = tokio::spawn(ask(Urgency::Interactive));
        assert!(matches!(background.await.unwrap().0, Err(ModelError::Preempted)));

        // Background work that is ahead in the line gets its turn, and gives it up.
        let background = tokio::spawn(ask(Urgency::Background));
        sleep(Duration::from_secs(1)).await;
        let second = tokio::spawn(ask(Urgency::Interactive));
        assert!(matches!(background.await.unwrap().0, Err(ModelError::Preempted)));

        // What does not need the model does not even begin.
        assert_eq!(line.aside(async { panic!("somebody is waiting") }).await, None::<()>);

        let (done, phases) = first.await.unwrap();
        assert_eq!((done.unwrap(), phases), (StopReason::EndTurn, vec![]), "only Astor was before them");
        let (done, phases) = second.await.unwrap();
        assert_eq!((done.unwrap(), phases), (StopReason::EndTurn, vec![Written::Phase(Phase::Queued)]));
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
        let wait = || sleep(Duration::from_secs(1));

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

    #[tokio::test(start_paused = true)]
    async fn getting_ready_ends_when_somebody_asks_but_does_not_leave_half_of_their_model() {
        /// When getting ready ended and how, and when the answer did and what was said before it.
        async fn after(seconds: u64, needs: &'static str, urgency: Urgency) -> (u64, bool, u64, Vec<Phase>) {
            let line = Arc::new(TurnQueue::new(Arc::new(Large), Arc::new(Slow)));
            let start = tokio::time::Instant::now();
            let ask = |model: &str, urgency| {
                let (line, request) = (line.clone(), Request { model: model.into(), ..request(urgency) });
                tokio::spawn(async move {
                    let mut phases = Vec::new();
                    let mut on_written = |written| {
                        if let Written::Phase(phase) = written {
                            phases.push(phase);
                        }
                    };
                    let done = line.complete(request, &CancellationToken::new(), &mut on_written).await;
                    (start.elapsed().as_secs(), matches!(done, Err(ModelError::Preempted)), phases)
                })
            };
            let soon = ask("loaded", Urgency::Soon);
            sleep(Duration::from_secs(seconds)).await;
            let answer = ask(needs, urgency).await.unwrap();
            let soon = soon.await.unwrap();
            (soon.0, soon.1, answer.0, answer.2)
        }
        use Phase::{LoadingModel, ReadingPrompt};
        // This model loads again every time. A real one would not.
        let own = [LoadingModel, ReadingPrompt];
        assert_eq!(after(1, "loaded", Urgency::Interactive).await, (4, true, 12, [&[LoadingModel], &own[..]].concat()));
        assert_eq!(
            after(5, "loaded", Urgency::Interactive).await,
            (5, true, 13, [&[ReadingPrompt], &own[..]].concat())
        );
        assert_eq!(after(1, "other", Urgency::Interactive).await, (1, true, 9, [&[LoadingModel], &own[..]].concat()));
        assert_eq!(after(9, "loaded", Urgency::Interactive).await, (8, false, 17, own.to_vec()));
        // Whoever is about to ask as well only sends it away when they need another one.
        assert_eq!(after(1, "other", Urgency::Soon).await, (1, true, 9, own.to_vec()));
        assert_eq!(after(1, "loaded", Urgency::Soon).await, (8, false, 16, own.to_vec()));
    }

    #[tokio::test(start_paused = true)]
    async fn getting_ready_waits_for_an_answer_and_is_dropped_if_another_was_asked_for() {
        let line = Arc::new(TurnQueue::new(Arc::new(Slow), Arc::new(Slow)));
        let ask = |urgency| {
            let line = line.clone();
            tokio::spawn(async move { line.complete(request(urgency), &CancellationToken::new(), &mut |_| {}).await })
        };
        let wait = || sleep(Duration::from_secs(1));
        let first = ask(Urgency::Interactive);
        wait().await;
        let soon = ask(Urgency::Soon);
        wait().await;
        assert!(!soon.is_finished(), "one thing at a time");
        let second = ask(Urgency::Interactive);
        first.await.unwrap().unwrap();
        assert!(matches!(soon.await.unwrap(), Err(ModelError::Preempted)));
        // Work that can wait does not take the place of who is about to ask.
        let soon = ask(Urgency::Soon);
        second.await.unwrap().unwrap();
        wait().await;
        let background = ask(Urgency::Background);
        assert_eq!(soon.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(background.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_gets_ready_for_somebody_who_was_about_to_ask_long_ago() {
        let line = Arc::new(TurnQueue::new(Arc::new(Slow), Arc::new(Slow)));
        let painter = PainterInLine { painter: Arc::new(Slow), line: line.clone() };
        let canvas = Canvas::Blank(Shape::Wide);
        let picture = tokio::spawn(async move {
            let painting = PaintRequest { prompt: "A cat".into(), canvas };
            painter.paint(&painting, &CancellationToken::new(), &mut |_| {}).await
        });
        sleep(Duration::from_secs(1)).await;
        let start = tokio::time::Instant::now();
        let soon = line.complete(request(Urgency::Soon), &CancellationToken::new(), &mut |_| {}).await;
        assert!(matches!(soon, Err(ModelError::Preempted)));
        assert_eq!(start.elapsed(), SOON);
        assert!(!picture.is_finished());
    }
}
