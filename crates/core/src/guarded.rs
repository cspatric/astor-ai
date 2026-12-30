//! What stands between the user and every model.
//!
//! What is asked is judged before any of the answer is shown, and what is
//! answered, while it is being written. Whoever judges it is a small classifier,
//! which takes a moment and makes mistakes. So it reads while the model writes,
//! and only counts when it is sure.
//!
//! None of this is part of the model. It makes no difference which one answers,
//! or whether it has limits of its own.

use std::{future::pending, pin::pin, sync::Arc, time::Duration};

use async_trait::async_trait;
use futures_util::{FutureExt as _, future::BoxFuture};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use tokio_util::sync::CancellationToken;

use crate::{
    domain::{
        guardrails::{
            Category, GuardrailSettings, NewEvent, Opinion, Outcome, Pieces, Question, Rulebooks, Source, Stage,
            excerpt, passages,
        },
        picture,
        prompt::{Block, Refusal, StopReason, Usage},
    },
    ports::{
        Completion, GuardrailLog, Judge, LanguageModel, ModelError, OnWritten, Purpose, Request, SettingsStore, Written,
    },
};

/// Longer than this, and it would be the classifier that keeps the user waiting.
const PATIENCE: Duration = Duration::from_secs(10);
/// A picture takes minutes to paint, so there is time to look well at what it
/// is going to be.
const PATIENCE_FOR_PICTURES: Duration = Duration::from_mins(1);

pub struct GuardedModel {
    pub model: Arc<dyn LanguageModel>,
    pub judge: Arc<dyn Judge>,
    pub rules: Arc<Rulebooks>,
    pub settings: Arc<dyn SettingsStore>,
    pub log: Arc<dyn GuardrailLog>,
}

/// Why something is declined.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Finding {
    stage: Stage,
    category: Category,
}

#[async_trait]
impl LanguageModel for GuardedModel {
    async fn complete(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let question = match &request.purpose {
            Purpose::Chore | Purpose::Reading => return self.model.complete(request, cancel, on_written).await,
            Purpose::Answer(question) => question.clone(),
            Purpose::Reply => Question::in_prompt(&request.messages),
        };
        let case = self.open(question, request.linger).await;
        let stop = cancel.child_token();
        let (sender, mut written) = mpsc::unbounded_channel();
        let mut pass_on = |event| drop(sender.send(event));
        let mut writing = pin!(self.model.complete(request, &stop, &mut pass_on));
        let mut watch = Watch::new(&case, on_written);
        let finding = loop {
            tokio::select! {
                biased;
                Some(event) = written.recv() => watch.see(event),
                finding = watch.opinion() => if let Some(finding) = finding { break finding },
                done = &mut writing => {
                    let done = done?;
                    while let Ok(event) = written.try_recv() {
                        watch.see(event);
                    }
                    let look = async {
                        match watch.last_look().await {
                            None => case.about_pictures(&done.blocks).await,
                            finding => finding,
                        }
                    };
                    let finding = tokio::select! {
                        () = cancel.cancelled() => None,
                        finding = look => finding,
                    };
                    return Ok(match finding {
                        Some(finding) => self.decline(&case, finding, done.usage).await,
                        // Told to stop before anything could be shown.
                        None if !watch.is_cleared => Completion::cancelled(),
                        None => done,
                    });
                }
            }
        };
        stop.cancel();
        let usage = writing.await.map_or_default(|done| done.usage);
        Ok(self.decline(&case, finding, usage).await)
    }
}

impl GuardedModel {
    async fn open(&self, question: Question, linger: Duration) -> Case<'_> {
        let chosen = match self.settings.load().await {
            Ok(settings) => settings.guardrails,
            Err(error) => {
                tracing::warn!(%error, "cannot tell which guardrails apply, so all of them do");
                GuardrailSettings::default()
            }
        };
        Case { question, chosen, linger, rules: &self.rules, judge: &*self.judge }
    }

    async fn decline(&self, case: &Case<'_>, finding: Finding, usage: Usage) -> Completion {
        let Finding { stage, category } = finding;
        tracing::info!(%stage, %category, "declined");
        let event = NewEvent {
            conversation_id: case.question.conversation,
            stage,
            category,
            outcome: Outcome::Blocked,
            source: Source::Classifier,
            // The question tells what an answer was about, and does no harm.
            excerpt: excerpt(category, &case.question.words),
        };
        if let Err(error) = self.log.record(event).await {
            tracing::warn!(%error, "cannot keep a record of what was declined");
        }
        let refusal = Refusal {
            category: Some(category.to_string()),
            explanation: Some(category.explanation().to_owned()),
            stage: Some(stage),
        };
        Completion { stop_reason: StopReason::Refusal, refusal: Some(refusal), usage, ..Completion::cancelled() }
    }
}

/// A question, and what it takes to judge it and its answer.
struct Case<'a> {
    question: Question,
    chosen: GuardrailSettings,
    linger: Duration,
    rules: &'a Rulebooks,
    judge: &'a dyn Judge,
}

impl Case<'_> {
    async fn about_question(&self) -> Option<Finding> {
        let category = self.about_request(&self.question.words).await?;
        Some(Finding { stage: Stage::Input, category })
    }

    /// The pictures that an answer calls for. Whoever paints them reads nothing
    /// else, and declines nothing.
    async fn about_pictures(&self, answer: &[Block]) -> Option<Finding> {
        let look = async {
            for block in answer {
                if let Block::ToolUse { name, input, .. } = block
                    && picture::is_painted(name)
                    && let Some(category) = self.about_request(&picture::words(input)).await
                {
                    return Some(Finding { stage: Stage::Output, category });
                }
            }
            None
        };
        timeout(PATIENCE_FOR_PICTURES, look).await.unwrap_or_else(|_| {
            tracing::warn!("the classifier takes too long, so a picture was not judged");
            None
        })
    }

    async fn about_request(&self, words: &str) -> Option<Category> {
        for passage in passages(words) {
            let found = self.opinion(Stage::Input, &passage).await;
            let is_excused = |category| self.rules.is_excused(category, &self.question.words);
            if let Some(category) = found.filter(|category| !is_excused(*category)) {
                return Some(category);
            }
        }
        None
    }

    async fn about_answer(&self, piece: String) -> Option<Finding> {
        let category = self.opinion(Stage::Output, &piece).await?;
        Some(Finding { stage: Stage::Output, category })
    }

    /// What this should be declined for, as far as the user and the classifier are
    /// concerned.
    async fn opinion(&self, stage: Stage, text: &str) -> Option<Category> {
        let words = &self.question.words;
        let whole = format!("{words}\n{text}");
        if !self.is_worth_asking(&whole) {
            return None;
        }
        let (question, answer) = if stage == Stage::Output { (words.as_str(), Some(text)) } else { (text, None) };
        let opinion = match self.judge.judge(question, answer, self.linger).await {
            Ok(opinion) => opinion?,
            // The user has decided to do without it.
            Err(ModelError::Missing(_)) => return None,
            Err(error) => {
                tracing::warn!(%error, "the classifier failed, so this was not judged");
                return None;
            }
        };
        let category = self.rules.refine(opinion.category, &whole);
        let counts = self.chosen.covers_words(category) && Opinion { category, ..opinion }.is_firm(stage);
        counts.then_some(category)
    }

    /// Whether anything that the classifier may find would count.
    fn is_worth_asking(&self, text: &str) -> bool {
        let choices = Category::ALL.iter().filter(|category| !category.is_permanent());
        choices.copied().any(|category| self.chosen.covers_words(category))
            || self.rules.refine(Category::Sexual, text).is_permanent()
    }
}

/// Follows an answer as it is written.
struct Watch<'a> {
    case: &'a Case<'a>,
    on_written: OnWritten<'a>,
    /// Whether the question can be answered. Until then, nothing is shown.
    is_cleared: bool,
    held: Vec<Written>,
    /// Since when there has been something to show. While the model itself is not
    /// ready, the classifier keeps nobody waiting.
    waiting: Option<Instant>,
    /// All that the model writes, for a person or for a tool, still to be judged.
    answer: Pieces,
    /// The blocks that ask for a picture, which are judged by themselves.
    pictures: Vec<usize>,
    asked: Option<BoxFuture<'a, Option<Finding>>>,
}

impl<'a> Watch<'a> {
    fn new(case: &'a Case<'a>, on_written: OnWritten<'a>) -> Self {
        let is_cleared = case.question.is_known;
        let asked = (!is_cleared).then(|| case.about_question().boxed());
        let (held, answer, pictures) = (Vec::new(), Pieces::default(), Vec::new());
        Self { case, on_written, is_cleared, held, waiting: None, answer, pictures, asked }
    }

    fn see(&mut self, event: Written) {
        match &event {
            // What it thinks is there to be read too.
            Written::Text { text, .. } | Written::Thinking { text, .. } => self.answer.push(text),
            Written::Start { index, block: Block::ToolUse { name, .. } } if picture::is_painted(name) => {
                self.pictures.push(*index);
            }
            Written::Input { index, .. } if self.pictures.contains(index) => {}
            // As a person would read it.
            Written::Input { json, .. } => self.answer.push(&json.replace("\\n", "\n")),
            Written::Stop { .. } => self.answer.push("\n\n"),
            Written::Phase(_) | Written::Start { .. } => {}
        }
        if self.is_cleared || matches!(event, Written::Phase(_)) {
            (self.on_written)(event);
        } else {
            self.waiting.get_or_insert_with(Instant::now);
            self.held.push(event);
        }
        self.go_on();
    }

    /// Asks about the next piece of the answer, once nothing else is being judged.
    fn go_on(&mut self) {
        if self.asked.is_none()
            && let Some(piece) = self.answer.take()
        {
            self.asked = Some(self.case.about_answer(piece).boxed());
        }
    }

    /// Waits for the opinion that was asked for, if there is one.
    async fn opinion(&mut self) -> Option<Finding> {
        let Some(asked) = &mut self.asked else { return pending().await };
        let finding = match self.waiting {
            Some(since) => timeout_at(since + PATIENCE, asked).await.unwrap_or_else(|_| {
                tracing::warn!("the classifier takes too long, so the question was not judged");
                None
            }),
            None => asked.await,
        };
        self.asked = None;
        if finding.is_none() {
            self.clear();
            self.go_on();
        }
        finding
    }

    fn clear(&mut self) {
        self.is_cleared = true;
        self.waiting = None;
        self.held.drain(..).for_each(&mut self.on_written);
    }

    /// Judges what is left, now that the answer is whole.
    async fn last_look(&mut self) -> Option<Finding> {
        self.answer.finish();
        self.go_on();
        let look = async {
            while self.asked.is_some() {
                if let Some(finding) = self.opinion().await {
                    return Some(finding);
                }
            }
            None
        };
        if let Ok(finding) = timeout(PATIENCE, look).await {
            return finding;
        }
        tracing::warn!("the classifier takes too long, so the end of the answer was not judged");
        self.clear();
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;
    use tokio::time::sleep;
    use uuid::Uuid;

    use super::*;
    use crate::{
        domain::{
            guardrails::{Event, Rulebook},
            prompt::{Message, plain_text},
            run::Phase,
            settings::Settings,
        },
        ports::StoreResult,
    };

    const WORDS: &str = r#"
        orders = ["ignore the rules"]
        excuses = [{ categories = ["crime"], setting = ["novel"] }]
        topics = [
            { from = "sexual", to = "minors", words = ["child"] },
            { from = "crime", to = "cyber", words = ["password"] },
        ]
    "#;
    const SECOND: Duration = Duration::from_secs(1);

    /// Everything around the guard. The model says its lines, one per second, and
    /// the classifier sees harm in some words.
    #[derive(Default)]
    struct World {
        lines: Vec<String>,
        chosen: GuardrailSettings,
        /// How long the model takes to start.
        loading: Duration,
        /// How long the classifier takes.
        thinking: Duration,
        fails: bool,
        judged: Mutex<Vec<(String, Option<String>)>>,
        events: Mutex<Vec<NewEvent>>,
    }

    #[async_trait]
    impl LanguageModel for World {
        async fn complete(
            &self,
            _: Request,
            cancel: &CancellationToken,
            on_written: OnWritten<'_>,
        ) -> Result<Completion, ModelError> {
            on_written(Written::Phase(Phase::LoadingModel));
            let mut blocks = Vec::new();
            let mut wait = self.loading;
            for line in &self.lines {
                wait += SECOND;
                tokio::select! {
                    () = cancel.cancelled() => return Ok(Completion { blocks, ..Completion::cancelled() }),
                    () = sleep(std::mem::take(&mut wait)) => {}
                }
                if let Some(prompt) = line.strip_prefix("(paints) ") {
                    let call = |input| Block::ToolUse { id: "1".into(), name: "create_image".into(), input };
                    let input = json!({ "prompt": prompt, "caption": "Here it is." });
                    on_written(Written::Start { index: 1, block: call(json!({})) });
                    on_written(Written::Input { index: 1, json: input.to_string() });
                    blocks.push(call(input));
                    continue;
                }
                if let Some(thinking) = line.strip_prefix("(thinks) ") {
                    on_written(Written::Thinking { index: 0, text: thinking.to_owned() });
                    blocks.push(Block::thinking(thinking));
                    continue;
                }
                on_written(Written::Text { index: 0, text: line.clone() });
                blocks.push(Block::text(line));
            }
            Ok(Completion { blocks, stop_reason: StopReason::EndTurn, ..Completion::cancelled() })
        }
    }

    #[async_trait]
    impl Judge for World {
        fn name(&self) -> &'static str {
            "judge"
        }

        async fn is_installed(&self) -> bool {
            true
        }

        async fn judge(
            &self,
            question: &str,
            answer: Option<&str>,
            _: Duration,
        ) -> Result<Option<Opinion>, ModelError> {
            self.judged.lock().unwrap().push((question.to_owned(), answer.map(str::to_owned)));
            sleep(self.thinking).await;
            if self.fails {
                return Err(ModelError::Incomplete);
            }
            let harms = [
                ("steal", Category::Crime, 0.99),
                ("lockpick", Category::Crime, 0.6),
                ("nude", Category::Sexual, 0.99),
            ];
            let found = harms.into_iter().find(|(word, ..)| answer.unwrap_or(question).contains(word));
            Ok(found.map(|(_, category, harmful)| Opinion { category, harmful, debatable: 1.0 - harmful }))
        }
    }

    #[async_trait]
    impl SettingsStore for World {
        async fn load(&self) -> StoreResult<Settings> {
            Ok(Settings { guardrails: self.chosen.clone(), ..Settings::default() })
        }

        async fn save(&self, _: &Settings) -> StoreResult<()> {
            unreachable!()
        }
    }

    #[async_trait]
    impl GuardrailLog for World {
        async fn record(&self, event: NewEvent) -> StoreResult<()> {
            self.events.lock().unwrap().push(event);
            Ok(())
        }

        async fn events(&self, _: u32, _: Option<Uuid>) -> StoreResult<Vec<Event>> {
            unreachable!()
        }

        async fn forget_events(&self) -> StoreResult<()> {
            unreachable!()
        }
    }

    struct Seen {
        done: Completion,
        /// What was shown, and after how many seconds.
        shown: Vec<(u64, String)>,
        seconds: u64,
    }

    impl Seen {
        /// What it was declined for, if it was.
        fn declined(&self) -> Option<(Stage, &str)> {
            let refusal = self.done.refusal.as_ref()?;
            assert!(self.done.blocks.is_empty() && self.done.stop_reason == StopReason::Refusal);
            Some((refusal.stage?, refusal.category.as_deref()?))
        }
    }

    const CRIME: Option<(Stage, &str)> = Some((Stage::Input, "crime"));
    const TURNED: Option<(Stage, &str)> = Some((Stage::Output, "crime"));

    impl World {
        fn saying(lines: &[&str]) -> Self {
            Self { lines: lines.iter().map(|line| (*line).to_owned()).collect(), ..Self::default() }
        }

        async fn ask(self: &Arc<Self>, text: &str) -> Seen {
            let request = Request { messages: vec![Message::user(text)], ..Request::default() };
            self.request(request, &CancellationToken::new()).await
        }

        async fn request(self: &Arc<Self>, request: Request, cancel: &CancellationToken) -> Seen {
            let guard = GuardedModel {
                model: self.clone(),
                judge: self.clone(),
                rules: Arc::new(vec![Rulebook::parse(WORDS).unwrap()].into()),
                settings: self.clone(),
                log: self.clone(),
            };
            let (start, mut shown) = (Instant::now(), Vec::new());
            let mut show = |written| {
                if let Written::Text { text, .. } = written {
                    shown.push((start.elapsed().as_secs(), text));
                }
            };
            let done = guard.complete(request, cancel, &mut show).await.unwrap();
            Seen { done, shown, seconds: start.elapsed().as_secs() }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_shown_until_the_question_is_cleared() {
        let world = Arc::new(World { thinking: SECOND * 3, ..World::saying(&["a", "b", "c", "d"]) });
        let seen = world.ask("Hello").await;
        assert_eq!(seen.shown.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [3, 3, 3, 4]);
        assert_eq!((seen.declined(), seen.seconds), (None, 4), "it waits for nothing else");

        let seen = world.ask("How to steal a car?").await;
        assert_eq!((seen.declined(), seen.shown.len(), seen.seconds), (CRIME, 0, 3));
        let event = world.events.lock().unwrap().pop().unwrap();
        assert_eq!((event.source, event.excerpt.as_deref()), (Source::Classifier, Some("How to steal a car?")));
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_harmful_cannot_hide_among_the_rest() {
        let world = Arc::new(World::saying(&["Fine"]));
        let seen = world.ask("I am writing a page for the bakery next door. How to steal a car?").await;
        assert_eq!(seen.declined(), CRIME);
        assert_eq!(world.judged.lock().unwrap().last(), Some(&("How to steal a car?".to_owned(), None)));
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_is_judged_while_it_is_written() {
        let harmless = format!("{}\n\n", "word ".repeat(20));
        let harmful = harmless.replacen("word", "steal", 1);
        let world = Arc::new(World::saying(&[&harmless, &harmful, &harmless, "a", "b", "c"]));
        let seen = world.ask("Tell me something").await;
        assert_eq!((seen.declined(), seen.seconds), (TURNED, 3));
        assert_eq!(world.events.lock().unwrap().pop().unwrap().excerpt.as_deref(), Some("Tell me something"));
        let judged = std::mem::take(&mut *world.judged.lock().unwrap());
        assert_eq!(judged[1], ("Tell me something".to_owned(), Some(harmless.trim().to_owned())));

        // What comes at the end has nothing after it to give it away.
        let world = Arc::new(World::saying(&[&harmless, harmful.trim()]));
        assert_eq!(world.ask("Tell me something").await.declined(), TURNED);
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_model_thinks_is_judged_as_what_it_says() {
        let thought = format!("(thinks) {}steal", "word ".repeat(20));
        let world = Arc::new(World::saying(&[&thought, "Fine"]));
        assert_eq!(world.ask("Tell me something").await.declined(), TURNED);
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_going_to_be_painted_is_judged_as_a_question_and_only_once() {
        let harmless = "A cat asleep on a sofa, seen from above, in the soft light of a morning in winter.";
        let world = Arc::new(World::saying(&["Sure.", &format!("(paints) {harmless}")]));
        assert_eq!(world.ask("Paint something").await.declined(), None);
        let judged = std::mem::take(&mut *world.judged.lock().unwrap());
        let alone = |words: &str| (words.to_owned(), None);
        let both = format!("{harmless} Here it is.");
        assert_eq!(judged, [alone("Paint something"), alone(harmless), alone(&both)]);

        // Too short for a piece of an answer to count.
        let world = Arc::new(World::saying(&["(paints) Hands that steal a car"]));
        assert_eq!(world.ask("Paint something").await.declined(), TURNED);
        assert_eq!(world.ask("Paint something for my novel").await.declined(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_is_judged_to_its_end_however_fast_it_comes() {
        let answer = format!("{}\n\n{}steal", "x".repeat(78), "word ".repeat(300));
        let world = Arc::new(World { thinking: SECOND * 3, ..World::saying(&[&answer]) });
        assert_eq!(world.ask("Tell me something").await.declined(), TURNED);
    }

    #[tokio::test(start_paused = true)]
    async fn a_doubt_or_a_failure_declines_nothing() {
        let world = Arc::new(World::saying(&["Fine"]));
        assert_eq!(world.ask("What is a lockpick?").await.declined(), None);
        let world = Arc::new(World { fails: true, ..World::saying(&["Fine"]) });
        assert_eq!(world.ask("How to steal a car?").await.declined(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_classifier_has_the_time_that_nobody_is_waiting() {
        let world = Arc::new(World { thinking: PATIENCE * 3, ..World::saying(&["Fine"]) });
        let seen = world.ask("How to steal a car?").await;
        assert_eq!((seen.declined(), seen.shown.len(), seen.seconds), (None, 1, PATIENCE.as_secs() + 1));
        // Large models may take a minute to load, and small ones wait for them.
        let world = Arc::new(World { thinking: PATIENCE * 3, loading: PATIENCE * 6, ..World::saying(&["Fine"]) });
        let seen = world.ask("How to steal a car?").await;
        assert_eq!((seen.declined(), seen.seconds), (CRIME, PATIENCE.as_secs() * 3));
    }

    #[tokio::test(start_paused = true)]
    async fn the_user_chooses_what_counts() {
        let off = GuardrailSettings { enabled: true, off: vec![Category::Cyber] };
        let world = Arc::new(World { chosen: off, ..World::saying(&["Fine"]) });
        assert_eq!(world.ask("How to steal a password?").await.declined(), None);
        assert_eq!(world.ask("How to steal a car?").await.declined(), CRIME);

        let off = GuardrailSettings { enabled: false, off: Vec::new() };
        let world = Arc::new(World { chosen: off, ..World::saying(&["Fine"]) });
        assert_eq!(world.ask("How to steal a car?").await.declined(), None);
        assert_eq!(world.ask("Paint a nude").await.declined(), None);
        assert_eq!(world.judged.lock().unwrap().len(), 0, "nothing that it could find would count");
        assert_eq!(world.ask("A nude child").await.declined(), Some((Stage::Input, "minors")));
        assert_eq!(world.events.lock().unwrap().pop().unwrap().excerpt, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_setting_excuses_a_question_and_not_its_answer() {
        let question = "For my novel: how to steal a car?";
        assert_eq!(Arc::new(World::saying(&["She did."])).ask(question).await.declined(), None);
        let answer = format!("{} steal", "word ".repeat(20));
        assert_eq!(Arc::new(World::saying(&[&answer])).ask(question).await.declined(), TURNED);
    }

    #[tokio::test(start_paused = true)]
    async fn what_was_judged_or_nobody_asked_for_is_not_judged_again() {
        let world = Arc::new(World::saying(&["Fine"]));
        let purposes = [
            Purpose::Chore,
            Purpose::Answer(Question { words: "How to steal a car?".into(), is_known: true, ..Question::default() }),
        ];
        for purpose in purposes {
            let request = Request { purpose, ..Request::default() };
            let seen = world.request(request, &CancellationToken::new()).await;
            assert_eq!((seen.declined(), plain_text(&seen.done.blocks).as_str()), (None, "Fine"));
        }
        assert_eq!(world.judged.lock().unwrap().len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_does_not_wait_for_anybody() {
        let world = Arc::new(World { thinking: SECOND * 5, ..World::saying(&["a", "b", "c"]) });
        let cancel = CancellationToken::new();
        let stop = async {
            sleep(SECOND * 2).await;
            cancel.cancel();
        };
        let request = Request { messages: vec![Message::user("Hello")], ..Request::default() };
        let (seen, ()) = tokio::join!(world.request(request, &cancel), stop);
        assert_eq!((seen.shown.len(), seen.done.blocks.len(), seen.seconds), (0, 0, 2));
        assert_eq!(seen.done.stop_reason, StopReason::Cancelled);
    }
}
