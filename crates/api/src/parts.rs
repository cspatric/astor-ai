//! Puts the application together. The only place that knows what stands behind
//! each port.

use std::sync::Arc;

use anyhow::Context as _;
use astor_core::{
    agent::{AgentRuntime, Studio},
    conversations::ConversationService,
    domain::{
        guardrails::Rulebooks,
        memory::{Lexicon, Sieve},
        tools::ToolRegistry,
    },
    gateway::{ModelGateway, Provider},
    guarded::GuardedModel,
    jobs::{self, Clean, DoRun, Index, Learn, SuggestTitle, Timing, WarmUp, Worker},
    line::{PainterInLine, TurnQueue},
    memory::{Learner, MemoryEngine},
    ports::{Embedder as _, Jobs as _, Judge, Painter, Reranker as _, Resources, Signals, StoreResult, Web},
    recall::Recall,
    router::Router,
    sighted::SightedModel,
};
use astor_store::{PostgresSignals, Store};
use tokio_util::sync::CancellationToken;

use crate::{
    adapters::{
        Anthropic, Browser, Easel, Endpoint, LonePainter, Ollama, OpenAi, QwenEmbedding, QwenGuard, QwenReranker,
        Runner, Seat, Speech, ThisComputer,
    },
    config::{Config, Remote},
    http::App,
    lexicons,
};

pub struct Parts {
    store: Arc<Store>,
    signals: Arc<dyn Signals>,
    gateway: Arc<ModelGateway>,
    /// The same models, behind the guardrails. It is the only way to them.
    model: Arc<SightedModel>,
    judge: Arc<dyn Judge>,
    resources: Arc<dyn Resources>,
    runner: Arc<Runner>,
    tools: Arc<ToolRegistry>,
    lexicons: Arc<[Lexicon]>,
    sieve: Arc<Sieve>,
    rules: Arc<Rulebooks>,
    speech: Option<Speech>,
    recall: Arc<Recall>,
    line: Arc<TurnQueue>,
    web: Option<Arc<dyn Web>>,
    painter: Option<Arc<dyn Painter>>,
    hanging_up: CancellationToken,
}

/// Everything around this process that it works with.
pub struct Outside {
    pub store: Store,
    pub ollama: Endpoint,
    pub others: Vec<Provider>,
    pub judge: QwenGuard,
    pub embedder: QwenEmbedding,
    pub reranker: QwenReranker,
    pub runner: Runner,
    pub speech: Option<Speech>,
    /// What this computer has left for the models.
    pub resources: Arc<dyn Resources>,
    pub browser: Option<Browser>,
    pub easel: Option<Easel>,
    pub lexicons: Vec<Lexicon>,
    pub rules: Rulebooks,
}

/// Whoever else the user has asked for.
pub fn others(anthropic: Option<&Remote>, openai: Option<&Remote>) -> anyhow::Result<Vec<Provider>> {
    let mut others = Vec::new();
    if let Some(remote) = anthropic {
        let models = Arc::new(Anthropic::new(remote)?);
        let is_remote = remote.is_elsewhere();
        others.push(Provider { id: "anthropic", name: "Anthropic", is_remote, model: models.clone(), models });
    }
    if let Some(remote) = openai {
        let models = Arc::new(OpenAi::new(remote)?);
        let is_remote = remote.is_elsewhere();
        others.push(Provider { id: "openai", name: "OpenAI", is_remote, model: models.clone(), models });
    }
    Ok(others)
}

impl Parts {
    /// `name` tells this process apart from the others that share the database.
    pub async fn connect(config: &Config, name: &str) -> anyhow::Result<Self> {
        let lexicons = lexicons::memory(config.lexicon_dir.as_deref())?;
        let rules = lexicons::guardrails(config.lexicon_dir.as_deref())?;
        let store = Store::open(config.database_url.reveal(), name).await.context("cannot use the database")?;
        let ollama = Endpoint::new(&config.ollama_url)?;
        let speech = config.speech_url.as_ref().map(Endpoint::new).transpose()?.map(Speech::new);
        Self::join(Outside {
            store,
            judge: QwenGuard::new(ollama.clone(), config.guard_model.clone()),
            embedder: QwenEmbedding::new(ollama.clone(), config.embedding_model.clone()),
            reranker: QwenReranker::new(ollama.clone(), config.reranking_model.clone()),
            ollama,
            others: others(config.anthropic.as_ref(), config.openai.as_ref())?,
            runner: Runner::new(Endpoint::new(&config.runner_url)?, config.runner_token.reveal().to_owned()),
            resources: Arc::new(ThisComputer { speech: speech.clone() }),
            speech,
            browser: config.browser_url.as_ref().map(Endpoint::new).transpose()?.map(Browser::new),
            easel: config.painter_url.as_ref().map(Endpoint::new).transpose()?.map(Easel::new),
            lexicons,
            rules,
        })
        .await
    }

    pub async fn join(outside: Outside) -> anyhow::Result<Self> {
        let Outside { store, ollama, others, judge, embedder, reranker, runner, speech, .. } = outside;
        let Outside { resources, browser, easel, lexicons, rules, .. } = outside;
        let hanging_up = CancellationToken::new();
        let signals = PostgresSignals::listen(store.pool(), hanging_up.clone()).await?;
        let store = Arc::new(store);
        let seat = speech.clone().map(|speech| Seat { speech, settings: store.clone() });
        let helpers = [judge.name(), embedder.name(), reranker.name()].map(str::to_owned).into();
        let ollama = Arc::new(Ollama::new(ollama, resources.clone(), seat, easel.clone(), helpers));
        // There is one graphics card, so one answer or one picture at a time.
        let line = Arc::new(TurnQueue::new(ollama.clone(), ollama.clone()));
        let painter = easel.map(|easel| {
            let painter = Arc::new(LonePainter { easel, models: ollama.clone(), speech: speech.clone() });
            Arc::new(PainterInLine { painter, line: line.clone() }) as _
        });
        let home = Provider { id: "ollama", name: "Ollama", is_remote: false, model: line.clone(), models: ollama };
        let (gateway, rules) = (Arc::new(ModelGateway::new(home, others)), Arc::new(rules));
        let judge: Arc<dyn Judge> = Arc::new(judge);
        let guarded = GuardedModel {
            model: gateway.clone(),
            judge: judge.clone(),
            rules: rules.clone(),
            settings: store.clone(),
            log: store.clone(),
        };
        let model = Arc::new(SightedModel {
            model: Arc::new(guarded),
            models: gateway.clone(),
            files: store.clone(),
            settings: store.clone(),
        });
        let recall = Recall {
            passages: store.clone(),
            memories: store.clone(),
            messages: store.clone(),
            runs: store.clone(),
            settings: store.clone(),
            embedder: Arc::new(embedder),
            reranker: Arc::new(reranker),
        };
        let mut tools = ToolRegistry::builtin();
        if painter.is_some() {
            tools = tools.with_pictures();
        }
        if browser.is_some() {
            tools = tools.with_web();
        }
        Ok(Self {
            store,
            signals: Arc::new(signals),
            gateway,
            model,
            judge,
            resources,
            runner: Arc::new(runner),
            tools: Arc::new(tools),
            sieve: Arc::new(Sieve::new(&lexicons)),
            lexicons: lexicons.into(),
            rules,
            speech,
            recall: Arc::new(recall),
            line,
            web: browser.map(|browser| Arc::new(browser) as _),
            painter,
            hanging_up,
        })
    }

    pub fn app(&self, closing: CancellationToken) -> App {
        let (memories, settings) = (self.store.clone(), self.store.clone());
        let embedder = self.recall.embedder.clone();
        let memory = Arc::new(MemoryEngine { memories, settings, sieve: self.sieve.clone(), embedder });
        App {
            service: ConversationService::new(&self.store, self.gateway.clone(), self.runner.clone(), memory.clone()),
            memory,
            recall: self.recall.clone(),
            conversations: self.store.clone(),
            messages: self.store.clone(),
            files: self.store.clone(),
            runs: self.store.clone(),
            changes: self.store.clone(),
            memories: self.store.clone(),
            settings: self.store.clone(),
            log: self.store.clone(),
            guardrail_log: self.store.clone(),
            jobs: self.store.clone(),
            health: self.store.clone(),
            signals: self.signals.clone(),
            model: self.model.clone(),
            judge: self.judge.clone(),
            gateway: self.gateway.clone(),
            tools: self.tools.clone(),
            workspace: self.runner.clone(),
            resources: self.resources.clone(),
            speech: self.speech.clone(),
            web: self.web.clone(),
            painter: self.painter.clone(),
            closing,
        }
    }

    /// A worker with a handler for every kind of job.
    pub async fn worker(&self, name: String, timing: Timing) -> StoreResult<Arc<Worker>> {
        let (resources, embedder) = (self.resources.clone(), self.recall.embedder.clone());
        let router = Arc::new(Router::new(self.gateway.clone(), resources, embedder, self.store.clone()));
        let agent = AgentRuntime::new(
            &self.store,
            self.signals.clone(),
            self.model.clone(),
            router.clone(),
            self.runner.clone(),
            self.tools.clone(),
            self.rules.clone(),
        );
        let studio = self.painter.clone().map(|painter| Studio { painter, files: self.store.clone() });
        let agent = agent.with_web(self.web.clone()).with_studio(studio).with_recall(self.recall.clone());
        let agent = Arc::new(agent);
        let learner = Learner {
            conversations: self.store.clone(),
            messages: self.store.clone(),
            memories: self.store.clone(),
            settings: self.store.clone(),
            router,
            model: self.model.clone(),
            sieve: self.sieve.clone(),
            lexicons: self.lexicons.clone(),
        };
        let (runs, log, settings) = (self.store.clone(), self.store.clone(), self.store.clone());
        let worker = Worker::new(name, self.store.clone(), self.signals.clone(), timing)
            .with(DoRun { agent: agent.clone(), runs, log, signals: self.signals.clone(), settings })
            .with(SuggestTitle(agent.clone()))
            .with(Learn(learner))
            .with(WarmUp(agent))
            .with(Index { recall: self.recall.clone(), line: self.line.clone() })
            .with(Clean { cleaning: self.store.clone(), jobs: self.store.clone() });
        // From here on it puts itself back in the queue.
        self.store.enqueue(jobs::clean(std::time::Duration::ZERO)).await?;
        Ok(Arc::new(worker))
    }

    pub async fn close(&self) {
        self.hanging_up.cancel();
        self.store.close().await;
    }
}
