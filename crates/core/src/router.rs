//! Chooses who answers, in the conversations that leave it to Astor. The rules are
//! in [`routing`]; this finds out what they need to know.

use std::{collections::HashMap, sync::Arc, time::Duration};

use tokio::{sync::OnceCell, time::timeout};
use uuid::Uuid;

use crate::{
    domain::{
        budget::Budget,
        conversation::{Conversation, Effort},
        memory::own_words,
        message::{Block, Message, visible_text},
        model::Model,
        notes::was_spoken,
        prompt::Role,
        recall::count_words,
        routing::{self, EXAMPLES, REPLIES, Skill, TASK},
        run::{Instead, Unfit},
        settings::Settings,
        text::shorten,
        thread::lengths,
    },
    ports::{Embedder, Examples, ModelError, Models, Resources, Side},
};

/// For the small model to say what a message is about. Only the very first one takes
/// long, while the examples are read, and one that comes while a large model is being
/// loaded, as that is all that is done until it is over. It is most likely the one that
/// has to answer, so there is no hurry to do without knowing.
const PATIENCE: Duration = Duration::from_secs(45);
/// How much of a message to compare, in bytes: how it starts and how it ends.
const LONGEST: usize = 600;
/// So that something is kept even when the patience ends in the middle.
const EXAMPLES_AT_ONCE: usize = 8;

pub struct Router {
    models: Arc<dyn Models>,
    resources: Arc<dyn Resources>,
    embedder: Arc<dyn Embedder>,
    kept: Arc<dyn Examples>,
    /// What the examples mean, once there was something to compare with them.
    examples: OnceCell<Vec<(Skill, Vec<Vec<f32>>)>>,
}

/// What the choice depends on.
pub struct Asked<'a> {
    pub conversation: &'a Conversation,
    pub thread: &'a [Message],
    pub settings: &'a Settings,
}

/// Who answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Chosen {
    pub model: Model,
    /// Who should have, and could not.
    pub instead_of: Option<Instead>,
    /// Whether it should think first, even at an effort that saves the time.
    pub is_hard: bool,
}

impl Chosen {
    pub const fn simply(model: Model) -> Self {
        Self { model, instead_of: None, is_hard: false }
    }
}

/// What the last message asks for.
struct Sorted {
    skill: Skill,
    is_hard: bool,
}

/// What a message says, without what was pasted in it unless there is nothing else.
fn asks(question: &Message) -> String {
    let texts = question.content.iter().filter_map(|block| match block {
        Block::Text { text } => Some(text.as_str()),
        _ => None,
    });
    let own = own_words(texts, &question.pasted);
    if own.trim().is_empty() { visible_text(&question.content) } else { own }
}

fn thought(answer: &Message) -> bool {
    answer.content.iter().any(|block| matches!(block, Block::Thinking { .. }))
}

/// Why somebody else should try what this model could not do, if it makes sense.
pub fn unfit(error: &ModelError) -> Option<Unfit> {
    match error {
        ModelError::NoMemory(_) => Some(Unfit::Memory),
        ModelError::Missing(_) | ModelError::Unreachable(_) | ModelError::Unauthorized(_) | ModelError::Busy(_) => {
            Some(Unfit::Unavailable)
        }
        _ => None,
    }
}

impl Asked<'_> {
    /// Who answered last, if still here.
    fn last<'a>(&self, installed: &'a [Model]) -> Option<&'a Model> {
        let id = self.thread.iter().rev().find_map(|message| message.model.as_deref())?;
        installed.iter().find(|model| model.id == id)
    }

    /// Whether a message that is still being written already tells what it is about.
    fn says_enough(&self) -> bool {
        /// Less than this could go on to be about anything.
        const WORDS: usize = 3;
        self.thread.last().is_some_and(|message| {
            message.content.iter().any(|block| match block {
                Block::Text { text } => count_words(text) >= WORDS,
                Block::Attachment { .. } | Block::Image { .. } => true,
                _ => false,
            })
        })
    }

    /// Whether there is time to think. Who wants a quick answer has said so, and who
    /// speaks would wait in silence.
    fn has_time(&self) -> bool {
        self.conversation.effort != Effort::Low && !was_spoken(self.thread)
    }

    /// Whether the last answer took a thought.
    fn goes_after_a_thought(&self) -> bool {
        let last = self.thread.iter().rev().find(|message| message.role == Role::Assistant);
        last.is_some_and(thought)
    }

    /// Whether a model can read all of the conversation. The last answer says how
    /// long it was, with everything that goes before it.
    fn fits(&self, model: &Model) -> bool {
        /// The instructions and the tools, when nobody has counted them yet.
        const FIRST: u32 = 4000;
        let budget = Budget::new(model, self.settings.summarize_at, self.conversation.effort);
        let counted = self.thread.iter().rposition(|message| message.input_tokens.is_some());
        let before = counted.map_or(FIRST, |at| {
            let answer = &self.thread[at];
            answer.input_tokens.unwrap_or(0) + answer.output_tokens.unwrap_or(0)
        });
        let after = &self.thread[counted.map_or(0, |at| at + 1)..];
        before + budget.tokens(lengths(after, &model.id).into_iter().sum()) <= budget.prompt_limit()
    }
}

impl Router {
    pub fn new(
        models: Arc<dyn Models>,
        resources: Arc<dyn Resources>,
        embedder: Arc<dyn Embedder>,
        kept: Arc<dyn Examples>,
    ) -> Self {
        Self { models, resources, embedder, kept, examples: OnceCell::new() }
    }

    /// Who does what nobody asked for, such as a title: whoever answered last, as
    /// it is there and has read it all.
    pub async fn find(&self, asked: &Asked<'_>) -> Result<Model, ModelError> {
        if !asked.conversation.is_automatic() {
            return self.named(asked).await;
        }
        let installed = self.installed(asked.settings).await?;
        if let Some(last) = asked.last(&installed) {
            return Ok(last.clone());
        }
        let skill = asked.conversation.skill().unwrap_or(Skill::Talk);
        let able = routing::candidates(skill, &asked.settings.roles, installed);
        able.into_iter().next().ok_or(ModelError::NoneInstalled)
    }

    /// Who is about to answer, going by the part of the message that there is.
    pub async fn expect(&self, asked: &Asked<'_>) -> Result<Model, ModelError> {
        if asked.conversation.is_automatic() && asked.conversation.skill().is_none() && !asked.says_enough() {
            return self.find(asked).await;
        }
        Ok(self.decide(asked, None, &[]).await?.0.model)
    }

    /// Has at hand what it takes to know what the next message is about.
    pub async fn get_ready(&self, asked: &Asked<'_>) {
        /// Any words will do.
        const WORDS: &str = "Hello";
        if asked.conversation.is_automatic() && asked.conversation.skill().is_none() {
            self.meaning(WORDS, asked).await;
        }
    }

    /// Who answers in a run, without those that have failed in it already.
    pub async fn choose(&self, asked: &Asked<'_>, run: Uuid, failed: &[Instead]) -> Result<Chosen, ModelError> {
        let (chosen, sorted) = self.decide(asked, Some(run), failed).await?;
        if let Some(Sorted { skill, is_hard }) = sorted {
            tracing::info!(?skill, is_hard, model = chosen.model.id, "chosen to answer");
        }
        Ok(chosen)
    }

    /// Who fits the last message best and, if there was something to find out about
    /// it, what that was.
    async fn decide(
        &self,
        asked: &Asked<'_>,
        run: Option<Uuid>,
        failed: &[Instead],
    ) -> Result<(Chosen, Option<Sorted>), ModelError> {
        if !asked.conversation.is_automatic() {
            return Ok((Chosen::simply(self.named(asked).await?), None));
        }
        let is_for_thinking = asked.conversation.skill() == Some(Skill::Thinking);
        let mut installed = self.installed(asked.settings).await?;
        installed.retain(|model| failed.iter().all(|one| one.model != model.id));
        let answers = || asked.thread.iter().rev().filter(|message| run.is_some() && message.run_id == run);
        let began = answers().find_map(|message| message.model.as_deref());
        if let Some(at) = installed.iter().position(|model| Some(model.id.as_str()) == began) {
            let is_hard = (is_for_thinking && asked.has_time()) || answers().any(thought);
            return Ok((Chosen { is_hard, ..Chosen::simply(installed.swap_remove(at)) }, None));
        }
        // With only one there is nothing to choose.
        if installed.len() < 2 {
            let model = installed.pop().ok_or(ModelError::NoneInstalled)?;
            let is_hard = is_for_thinking && asked.has_time();
            return Ok((Chosen { instead_of: failed.first().cloned(), is_hard, ..Chosen::simply(model) }, None));
        }
        let last = asked.last(&installed).cloned();
        let ongoing = last.as_ref().and_then(|last| routing::ongoing(last, &asked.settings.roles));
        let sorted = match asked.conversation.skill() {
            Some(skill) => {
                let is_hard = skill == Skill::Thinking && asked.has_time();
                Sorted { skill, is_hard }
            }
            None => self.sort(asked, ongoing, &installed).await,
        };
        let chosen = self.pick(asked, sorted.skill, last.as_ref(), installed, failed).await?;
        Ok((Chosen { is_hard: sorted.is_hard, ..chosen }, Some(sorted)))
    }

    async fn named(&self, asked: &Asked<'_>) -> Result<Model, ModelError> {
        Ok(asked.settings.apply_to(self.models.find(&asked.conversation.model).await?))
    }

    /// Each one with the window that the user chose for it.
    async fn installed(&self, settings: &Settings) -> Result<Vec<Model>, ModelError> {
        Ok(self.models.installed().await?.into_iter().map(|model| settings.apply_to(model)).collect())
    }

    /// Finds out what the last message asks for.
    async fn sort(&self, asked: &Asked<'_>, ongoing: Option<Skill>, installed: &[Model]) -> Sorted {
        let Some(question) = asked.thread.iter().rev().find(|message| message.is_request()) else {
            return Sorted { skill: Skill::Talk, is_hard: false };
        };
        let shown = routing::shown(&question.content, ongoing);
        // What is asked about a program may be whether it is safe.
        let may_be_security = ongoing.is_none() && asked.settings.roles.security.is_some();
        let plain = shown.filter(|skill| *skill != Skill::Code || !may_be_security);
        let skill = if let Some(skill) = plain {
            skill
        } else {
            let text = asks(question);
            let text = if shown.is_some() { routing::unnamed(&text) } else { text.into() };
            let meaning = self.meaning(&text, asked).await;
            shown.filter(|_| meaning != Skill::Security).unwrap_or(meaning)
        };
        let is_hard = skill == Skill::Thinking && asked.has_time();
        let roles = &asked.settings.roles;
        // Whoever talks can often think as well, and is there already.
        let skill = if skill == Skill::Thinking && (!is_hard || routing::can_whoever_talks_think(roles, installed)) {
            Skill::Talk
        } else {
            skill
        };
        let has_pictures =
            asked.thread.iter().flat_map(|message| &message.content).any(|block| matches!(block, Block::Image { .. }));
        let skill = if skill == Skill::Talk && has_pictures { Skill::Sight } else { skill };
        Sorted { skill, is_hard }
    }

    /// What a message is about, going by what it means. When nobody can tell, it is
    /// taken for talk, which everybody is good at.
    async fn meaning(&self, text: &str, asked: &Asked<'_>) -> Skill {
        if text.trim().is_empty() {
            return Skill::Talk;
        }
        let linger = asked.settings.linger();
        let was_answered = asked.thread.iter().any(|message| message.role == Role::Assistant);
        let compare = async {
            let examples = self.examples.get_or_try_init(|| self.read_examples(linger)).await?;
            let examples = if was_answered { examples } else { &examples[..EXAMPLES.len()] };
            let message = [shorten(text.trim(), LONGEST)];
            let vectors = self.embedder.embed(&message, Side::Query { task: TASK }, linger).await?;
            let after_a_hard_one = asked.goes_after_a_thought();
            Ok::<_, ModelError>(vectors.first().map(|vector| routing::sorted(vector, examples, after_a_hard_one)))
        };
        match timeout(PATIENCE, compare).await {
            Ok(Ok(Some(skill))) => return skill,
            Ok(Ok(None)) => {}
            Ok(Err(error)) => tracing::warn!(%error, "cannot tell what a message is about"),
            Err(_) => tracing::warn!("it takes too long to tell what a message is about"),
        }
        Skill::Talk
    }

    /// What each kind of example means, with the replies at the end.
    async fn read_examples(&self, linger: Duration) -> Result<Vec<(Skill, Vec<Vec<f32>>)>, ModelError> {
        let model = self.embedder.name();
        let mut known = self.kept.known(model, TASK).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "the examples have to be read again");
            HashMap::default()
        });
        let kinds = || EXAMPLES.into_iter().chain([(Skill::Talk, REPLIES)]);
        let all = kinds().flat_map(|(_, texts)| texts);
        let unread: Vec<String> = all.filter(|text| !known.contains_key(**text)).map(|text| (*text).into()).collect();
        for some in unread.chunks(EXAMPLES_AT_ONCE) {
            let vectors = self.embedder.embed(some, Side::Query { task: TASK }, linger).await?;
            let read: Vec<_> = some.iter().cloned().zip(vectors).collect();
            if let Err(error) = self.kept.keep(model, TASK, &read).await {
                tracing::warn!(%error, "the examples will have to be read again");
            }
            known.extend(read);
        }
        let mut with_vectors =
            |(skill, texts): (Skill, &[&str])| (skill, texts.iter().filter_map(|text| known.remove(*text)).collect());
        Ok(kinds().map(&mut with_vectors).collect())
    }

    /// The most fitting one that can work now. Loading a model takes a while, so
    /// whoever answered last goes on for as long as the conversation is about the
    /// same thing.
    async fn pick(
        &self,
        asked: &Asked<'_>,
        skill: Skill,
        last: Option<&Model>,
        installed: Vec<Model>,
        failed: &[Instead],
    ) -> Result<Chosen, ModelError> {
        let roles = &asked.settings.roles;
        let mut instead_of = failed.first().cloned();
        let with = |model: &Model, instead_of| Ok(Chosen { instead_of, ..Chosen::simply(model.clone()) });
        let loaded = self.models.loaded().await.unwrap_or_default();
        let is_ready = |model: &Model| model.is_remote || loaded.iter().any(|one| one.name == model.id);
        if let Some(last) = last.filter(|last| is_ready(last) && routing::suits(last, skill, roles)) {
            return with(last, instead_of);
        }
        let able = routing::candidates(skill, roles, installed);
        let mut computer = None;
        for model in &able {
            let reason = if last != Some(model) && !asked.fits(model) {
                Unfit::Context
            } else if is_ready(model) {
                return with(model, instead_of);
            } else {
                // Looking at the graphics card wakes it up, so it is done only once,
                // and only for a model that is about to go there.
                if computer.is_none() {
                    computer = Some(self.resources.look().await);
                }
                if computer.as_ref().is_none_or(|computer| computer.has_room_for(model.size_bytes)) {
                    return with(model, instead_of);
                }
                Unfit::Memory
            };
            instead_of.get_or_insert(Instead { model: model.id.clone(), reason });
        }
        // Nobody is in good shape for it. A slow answer is better than none, and
        // what is not read can still be summarized.
        let smallest = able.into_iter().min_by_key(|model| (!asked.fits(model), model.size_bytes));
        let model = smallest.ok_or(ModelError::NoneInstalled)?;
        instead_of.take_if(|instead| instead.model == model.id);
        with(&model, instead_of)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use jiff::Timestamp;

    use super::*;
    use crate::{
        domain::{
            computer::{Card, Computer, Memory},
            conversation::{AUTO, CODER, Mode, THINKING},
            model::LoadedModel,
            notes,
            prompt::ImageSource,
            settings::Roles,
        },
        ports::StoreResult,
    };

    const GB: u64 = 1_000_000_000;

    /// All that the router asks, on a computer with a card of 6 GB.
    struct Around {
        models: Vec<Model>,
        loaded: Mutex<Vec<String>>,
        free: u64,
        /// What the small model was given to read.
        read: Mutex<Vec<String>>,
        is_missing: bool,
        kept: Mutex<HashMap<String, Vec<f32>>>,
    }

    #[async_trait]
    impl Models for Around {
        async fn installed(&self) -> Result<Vec<Model>, ModelError> {
            Ok(self.models.clone())
        }

        async fn find(&self, id: &str) -> Result<Model, ModelError> {
            let found = self.models.iter().find(|model| model.id == id);
            found.cloned().ok_or_else(|| ModelError::Missing(id.to_owned()))
        }

        async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError> {
            Ok(self.loaded.lock().unwrap().iter().map(|name| LoadedModel::named(name)).collect())
        }

        async fn unload(&self, id: &str) -> Result<(), ModelError> {
            unreachable!("{id} was told to leave")
        }
    }

    #[async_trait]
    impl Resources for Around {
        async fn look(&self) -> Computer {
            let memory = Some(Memory { total: 32 * GB, available: self.free });
            Computer { memory, card: Some(Card { total: 6 * GB, ..Card::default() }) }
        }
    }

    #[async_trait]
    impl Embedder for Around {
        fn name(&self) -> &'static str {
            "small"
        }

        async fn embed(&self, texts: &[String], side: Side<'_>, _: Duration) -> Result<Vec<Vec<f32>>, ModelError> {
            assert_eq!(side, Side::Query { task: TASK });
            self.read.lock().unwrap().extend_from_slice(texts);
            if self.is_missing {
                return Err(ModelError::Missing("small".into()));
            }
            let is = |text: &String, skill: Skill, word: &str| {
                let example = EXAMPLES.iter().any(|(kind, texts)| *kind == skill && texts.contains(&text.as_str()));
                f32::from(u8::from(example || text.contains(word)))
            };
            let vector = |text: &String| {
                let (code, security) = (is(text, Skill::Code, "site"), is(text, Skill::Security, "invadiram"));
                let hard = is(text, Skill::Thinking, "enigma");
                // Short as it is, it could be about work almost as well.
                if text.contains("obrigado") {
                    return vec![0.9, 0.0, 0.0, 1.0, 0.0];
                }
                if text.contains("e se") {
                    return vec![0.0, 0.0, 1.0, 0.0, 1.0];
                }
                let reply = f32::from(u8::from(REPLIES.contains(&text.as_str())));
                vec![code, security, 1.0 - code - security - reply - hard, reply, hard]
            };
            Ok(texts.iter().map(vector).collect())
        }
    }

    #[async_trait]
    impl Examples for Around {
        async fn known(&self, _: &str, _: &str) -> StoreResult<HashMap<String, Vec<f32>>> {
            Ok(self.kept.lock().unwrap().clone())
        }

        async fn keep(&self, _: &str, _: &str, read: &[(String, Vec<f32>)]) -> StoreResult<()> {
            self.kept.lock().unwrap().extend(read.iter().cloned());
            Ok(())
        }
    }

    impl Around {
        fn new() -> Self {
            let model = |id: &str, tenths: u64, window| Model {
                size_bytes: tenths * GB / 10,
                context_window: window,
                default_context_window: window,
                max_context_window: 262_144,
                codes: id != "light" && id != "guard",
                sees: id == "light",
                can_think: id == "light",
                ..Model::named(id)
            };
            let models = vec![
                model("large", 252, 32_768),
                model("medium", 186, 32_768),
                model("guard", 187, 32_768),
                model("light", 65, 16_384),
            ];
            let (loaded, read, kept) = (Mutex::default(), Mutex::default(), Mutex::default());
            Self { models, loaded, free: 20 * GB, read, is_missing: false, kept }
        }

        /// With one more, that does nothing but think.
        fn with_a_thinker() -> Self {
            let mut around = Self::new();
            let large = around.models[0].clone();
            around.models.push(Model { id: "deep".into(), codes: false, thinks: true, ..large });
            around
        }

        fn router(self) -> (Arc<Self>, Router) {
            let around = Arc::new(self);
            (around.clone(), Router::new(around.clone(), around.clone(), around.clone(), around))
        }
    }

    struct Talk {
        conversation: Conversation,
        thread: Vec<Message>,
        settings: Settings,
    }

    impl Talk {
        fn new() -> Self {
            let conversation = Conversation {
                id: Uuid::nil(),
                title: String::new(),
                titled_by_user: false,
                model: AUTO.into(),
                workspace: String::new(),
                mode: Mode::Ask,
                effort: Effort::Medium,
                allowed_commands: Vec::new(),
                active_leaf_id: None,
                compaction: None,
                preview_token: Uuid::nil(),
                pinned: false,
                created_at: Timestamp::UNIX_EPOCH,
                updated_at: Timestamp::UNIX_EPOCH,
                run_id: None,
            };
            let some = |id: &str| Some(id.to_owned());
            let roles = Roles {
                code: some("large"),
                thinking: None,
                talk: some("light"),
                sight: some("light"),
                security: some("guard"),
            };
            Self { conversation, thread: Vec::new(), settings: Settings { roles, ..Settings::default() } }
        }

        fn message(role: Role, block: Block) -> Message {
            Message {
                id: Uuid::nil(),
                parent_id: None,
                run_id: None,
                role,
                content: vec![block],
                raw: None,
                notes: None,
                pasted: Vec::new(),
                model: None,
                stop_reason: None,
                stop_details: None,
                input_tokens: None,
                cached_tokens: None,
                output_tokens: None,
                duration_ms: None,
                created_at: Timestamp::UNIX_EPOCH,
            }
        }

        fn say(mut self, text: &str) -> Self {
            self.thread.push(Self::message(Role::User, Block::Text { text: text.into() }));
            self
        }

        fn show_a_picture(mut self) -> Self {
            let source = ImageSource::File { file_id: Uuid::nil() };
            self.thread.push(Self::message(Role::User, Block::Image { source }));
            self
        }

        /// An answer, after which the conversation takes so many tokens.
        fn answered(mut self, model: &str, tokens: u32) -> Self {
            let answer = Self::message(Role::Assistant, Block::Text { text: "Done.".into() });
            self.thread.push(Message { model: Some(model.into()), input_tokens: Some(tokens), ..answer });
            self
        }

        fn with(mut self, model: &str) -> Self {
            self.conversation.model = model.into();
            self
        }

        async fn ask(&self, router: &Router, failed: &[(&str, Unfit)]) -> Chosen {
            let Self { conversation, thread, settings } = self;
            let failed: Vec<_> =
                failed.iter().map(|(model, reason)| Instead { model: (*model).into(), reason: *reason }).collect();
            router.choose(&Asked { conversation, thread, settings }, RUN, &failed).await.unwrap()
        }

        async fn choose(&self, router: &Router, failed: &[(&str, Unfit)]) -> (String, Option<(String, Unfit)>) {
            let chosen = self.ask(router, failed).await;
            (chosen.model.id, chosen.instead_of.map(|instead| (instead.model, instead.reason)))
        }

        /// Who answers, and whether it thinks first.
        async fn thinks(&self, router: &Router) -> (String, bool) {
            let chosen = self.ask(router, &[]).await;
            (chosen.model.id, chosen.is_hard)
        }
    }

    const RUN: Uuid = Uuid::from_u128(7);

    #[tokio::test]
    async fn each_message_goes_to_whoever_does_it_best() {
        let (around, router) = Around::new().router();
        for (talk, expected) in [
            (Talk::new().say("Oi, tudo bem?"), "light"),
            (Talk::new().say("Faz um site para a padaria"), "large"),
            (Talk::new().say("Invadiram a minha conta, e agora? invadiram mesmo"), "guard"),
            (Talk::new().show_a_picture().say("O que é isto?"), "light"),
            (Talk::new().answered("light", 900).say("Agora faz um site disso"), "large"),
            (Talk::new().answered("light", 900).say("Certo, obrigado"), "light"),
            (Talk::new().say("Certo, obrigado"), "large"),
            (Talk::new().say("Arruma o invadiram.py"), "large"),
            (Talk::new().say("Será que invadiram pelo login.php?"), "guard"),
        ] {
            assert_eq!(talk.choose(&router, &[]).await, (expected.into(), None));
        }
        let read = around.read.lock().unwrap().len();
        let examples = EXAMPLES.iter().map(|(_, texts)| texts.len()).sum::<usize>() + REPLIES.len();
        assert_eq!(read, examples + 9, "each example only once");
        let mut plain = Talk::new().say("arruma o main.py");
        plain.settings.roles.security = None;
        assert_eq!(plain.choose(&router, &[]).await.0, "large");
        assert_eq!(around.read.lock().unwrap().len(), read, "nobody else could want that one");

        // After a restart, only the message is left to read.
        let again = Around { kept: Mutex::new(around.kept.lock().unwrap().clone()), ..Around::new() };
        let (around, router) = again.router();
        assert_eq!(Talk::new().say("Faz um site").choose(&router, &[]).await.0, "large");
        assert_eq!(around.read.lock().unwrap().as_slice(), ["Faz um site"]);
    }

    #[tokio::test]
    async fn whoever_began_goes_on() {
        let (around, router) = Around::new().router();
        let work = Talk::new().say("arruma o main.py").answered("medium", 2000).say("valeu!");
        assert_eq!(work.choose(&router, &[]).await.0, "large");
        around.loaded.lock().unwrap().push("medium".into());
        assert_eq!(work.choose(&router, &[]).await.0, "medium", "it is there, and the other would have to load");
        let safe = Talk::new().say("o que é malware?").answered("guard", 2000).say("e como evito?");
        assert_eq!(safe.choose(&router, &[]).await.0, "guard");
        let mut half = Talk::new().say("arruma o main.py").answered("light", 2000);
        half.thread[1].run_id = Some(RUN);
        assert_eq!(half.choose(&router, &[]).await.0, "light", "an answer has only one author");
        assert!(around.read.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn without_room_for_one_another_answers_and_says_why() {
        let code = Talk::new().say("arruma o main.py");
        let short = Some(("large".to_owned(), Unfit::Memory));
        for (free, expected, instead_of) in [(16, "large", None), (10, "medium", short.clone()), (1, "light", short)] {
            let (_, router) = Around { free: free * GB, ..Around::new() }.router();
            assert_eq!(code.choose(&router, &[]).await, (expected.into(), instead_of), "with {free} GB");
        }
        // It seemed to fit, and did not.
        let (_, router) = Around::new().router();
        let after = code.choose(&router, &[("large", Unfit::Memory), ("medium", Unfit::Unavailable)]).await;
        assert_eq!(after, ("guard".into(), Some(("large".into(), Unfit::Memory))));
    }

    #[tokio::test]
    async fn a_long_conversation_goes_to_somebody_who_can_read_it() {
        let (_, router) = Around::new().router();
        let long = Talk::new().say("oi").answered("medium", 15_000).say("e o tempo hoje?");
        let long = Talk { settings: Settings::default(), ..long };
        assert_eq!(long.choose(&router, &[]).await.0, "large", "whoever programs goes on");
        let talk = Talk::new().say("oi").answered("someone who is gone", 15_000).say("e o tempo hoje?");
        assert_eq!(talk.choose(&router, &[]).await, ("guard".into(), Some(("light".into(), Unfit::Context))));
        let fits = Talk::new().say("oi").answered("someone who is gone", 5000).say("e o tempo hoje?");
        assert_eq!(fits.choose(&router, &[]).await, ("light".into(), None));
    }

    #[tokio::test]
    async fn when_nobody_can_tell_it_is_talk() {
        let (_, router) = Around { is_missing: true, ..Around::new() }.router();
        assert_eq!(Talk::new().say("Faz um site").choose(&router, &[]).await, ("light".into(), None));
        let (around, router) = Around { models: vec![Model::named("only")], ..Around::new() }.router();
        assert_eq!(Talk::new().say("Faz um site").choose(&router, &[]).await, ("only".into(), None));
        assert!(around.read.lock().unwrap().is_empty(), "there was nothing to choose");
    }

    #[tokio::test]
    async fn a_hard_question_gets_a_thought_and_nobody_else_has_to_come() {
        let (_, router) = Around::with_a_thinker().router();
        let riddle = || Talk::new().say("Resolve este enigma");
        assert_eq!(riddle().thinks(&router).await, ("light".into(), true));
        assert_eq!(Talk::new().say("Oi, tudo bem?").thinks(&router).await, ("light".into(), false));
        let seen = Talk::new().show_a_picture().say("Resolve o enigma da foto");
        assert_eq!(seen.thinks(&router).await, ("light".into(), true));

        let mut quick = riddle();
        quick.conversation.effort = Effort::Low;
        assert_eq!(quick.thinks(&router).await, ("light".into(), false));
        let mut spoken = riddle();
        spoken.thread[0].notes = notes::Notes { voice: notes::voice(&[], true), ..Default::default() }.write();
        assert_eq!(spoken.thinks(&router).await, ("light".into(), false));

        let mut chosen = riddle();
        chosen.settings.roles.thinking = Some("deep".into());
        assert_eq!(chosen.thinks(&router).await, ("deep".into(), true), "the user wants that one for it");
        let mut plain = riddle();
        plain.settings.roles.talk = Some("medium".into());
        assert_eq!(plain.thinks(&router).await, ("deep".into(), true), "whoever talks cannot");
    }

    #[tokio::test]
    async fn a_thought_is_followed_by_another_while_it_is_about_the_same() {
        let (_, router) = Around::new().router();
        let what_if = |mut talk: Talk, thought: bool| {
            if thought {
                let thinking = Block::Thinking { thinking: "Hm.".into(), duration_ms: None };
                talk.thread.last_mut().unwrap().content.insert(0, thinking);
            }
            talk
        };
        for thought in [false, true] {
            let answered = what_if(Talk::new().say("Resolve este enigma").answered("light", 900), thought);
            assert_eq!(answered.say("e se fossem cinco?").thinks(&router).await, ("light".into(), thought));
            let mut half = what_if(Talk::new().say("Resolve este enigma").answered("light", 900), thought);
            half.thread[1].run_id = Some(RUN);
            assert_eq!(half.thinks(&router).await, ("light".into(), thought), "as it began");
        }
    }

    #[tokio::test]
    async fn the_user_may_say_which_kind_of_work_it_is() {
        let (around, router) = Around::with_a_thinker().router();
        let hello = |model| Talk::new().say("Oi, tudo bem?").with(model);
        assert_eq!(hello(THINKING).thinks(&router).await, ("deep".into(), true));
        assert_eq!(hello(CODER).thinks(&router).await, ("large".into(), false));
        assert_eq!(Talk::new().say("Invadiram a minha conta").with(CODER).choose(&router, &[]).await.0, "large");
        let mut half = hello(THINKING).answered("deep", 900);
        half.thread[1].run_id = Some(RUN);
        assert_eq!(half.thinks(&router).await, ("deep".into(), true));
        let Talk { conversation, thread, settings } = &Talk::new().with(CODER);
        assert_eq!(router.find(&Asked { conversation, thread, settings }).await.unwrap().id, "large");
        assert!(around.read.lock().unwrap().is_empty(), "there was nothing to find out");

        // Whoever takes the place of the one that thinks does it as well.
        let (_, router) = Around { free: GB, ..Around::with_a_thinker() }.router();
        let chosen = hello(THINKING).ask(&router, &[]).await;
        let instead_of = Some(Instead { model: "deep".into(), reason: Unfit::Memory });
        assert_eq!((&*chosen.model.id, chosen.is_hard, chosen.instead_of), ("light", true, instead_of));
        let (_, router) = Around { models: vec![Model::named("only")], ..Around::new() }.router();
        assert_eq!(hello(CODER).thinks(&router).await, ("only".into(), false));
    }

    #[tokio::test]
    async fn a_choice_of_the_user_is_kept() {
        let (_, router) = Around { free: 0, ..Around::new() }.router();
        let mut talk = Talk::new().say("oi");
        talk.conversation.model = "large".into();
        assert_eq!(talk.choose(&router, &[("large", Unfit::Memory)]).await, ("large".into(), None));
        let Talk { conversation, thread, settings } = &talk;
        assert_eq!(router.find(&Asked { conversation, thread, settings }).await.unwrap().id, "large");
    }

    #[tokio::test]
    async fn whoever_is_about_to_be_asked_is_known_before_the_end_of_the_message() {
        let (around, router) = Around::new().router();
        let expect = async |talk: &Talk| {
            let Talk { conversation, thread, settings } = talk;
            router.expect(&Asked { conversation, thread, settings }).await.unwrap().id
        };
        for short in ["Faz um", "siteを作っ"] {
            assert_eq!(expect(&Talk::new().say(short)).await, "light", "it could be about anything");
        }
        assert_eq!(expect(&Talk::new().say("oi").answered("guard", 900).say("")).await, "guard");
        assert_eq!(expect(&Talk::new().say("Faz").with(CODER)).await, "large", "there is nothing to find out");
        assert_eq!(expect(&Talk::new().say("Faz").with("medium")).await, "medium");
        assert!(around.read.lock().unwrap().is_empty());
        assert_eq!(expect(&Talk::new().say("Faz um site")).await, "large");
        assert_eq!(expect(&Talk::new().say("siteを作って")).await, "large");
        assert_eq!(expect(&Talk::new().show_a_picture()).await, "light");

        let read = around.read.lock().unwrap().len();
        for (model, more) in [(AUTO, 1), (CODER, 0), ("medium", 0)] {
            let Talk { conversation, thread, settings } = &Talk::new().say("").with(model);
            let before = around.read.lock().unwrap().len();
            router.get_ready(&Asked { conversation, thread, settings }).await;
            assert_eq!(around.read.lock().unwrap().len(), before + more, "{model}");
        }
        assert_eq!(around.read.lock().unwrap().len(), read + 1, "the examples were there");
    }

    #[tokio::test]
    async fn chores_are_for_whoever_is_there() {
        let (_, router) = Around::new().router();
        for (talk, expected) in [(Talk::new(), "light"), (Talk::new().say("oi").answered("guard", 100), "guard")] {
            let Talk { conversation, thread, settings } = &talk;
            assert_eq!(router.find(&Asked { conversation, thread, settings }).await.unwrap().id, expected);
        }
    }
}
