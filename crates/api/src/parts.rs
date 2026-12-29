//! Puts the application together. The only place that knows what stands behind
//! each port.

use std::sync::Arc;

use anyhow::Context as _;
use astor_core::{
    agent::AgentRuntime,
    conversations::ConversationService,
    domain::{
        guardrails::Rulebooks,
        memory::{Lexicon, Sieve},
        tools::ToolRegistry,
    },
    gateway::{ModelGateway, Provider},
    jobs::{self, Clean, DoRun, Learn, SuggestTitle, Timing, WarmUp, Worker},
    line::TurnQueue,
    memory::{Learner, MemoryEngine},
    ports::{Jobs as _, Signals, StoreResult},
};
use astor_store::{PostgresSignals, Store};
use tokio_util::sync::CancellationToken;

use crate::{
    adapters::{Anthropic, Endpoint, Ollama, OpenAi, Runner, Seat, Speech},
    config::{Config, Remote},
    http::App,
    lexicons,
};

pub struct Parts {
    store: Arc<Store>,
    signals: Arc<dyn Signals>,
    gateway: Arc<ModelGateway>,
    runner: Arc<Runner>,
    tools: Arc<ToolRegistry>,
    lexicons: Arc<[Lexicon]>,
    sieve: Arc<Sieve>,
    rules: Arc<Rulebooks>,
    speech: Option<Speech>,
    hanging_up: CancellationToken,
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
        let speech = config.speech_url.as_ref().map(Endpoint::new).transpose()?.map(Speech::new);
        let ollama = Endpoint::new(&config.ollama_url)?;
        let runner = Runner::new(Endpoint::new(&config.runner_url)?, config.runner_token.reveal().to_owned());
        let others = others(config.anthropic.as_ref(), config.openai.as_ref())?;
        Self::join(store, ollama, others, runner, speech, lexicons, rules).await
    }

    pub async fn join(
        store: Store,
        ollama: Endpoint,
        others: Vec<Provider>,
        runner: Runner,
        speech: Option<Speech>,
        lexicons: Vec<Lexicon>,
        rules: Rulebooks,
    ) -> anyhow::Result<Self> {
        let hanging_up = CancellationToken::new();
        let signals = PostgresSignals::listen(store.pool(), hanging_up.clone()).await?;
        let store = Arc::new(store);
        let seat = speech.clone().map(|speech| Seat { speech, settings: store.clone() });
        let ollama = Arc::new(Ollama::new(ollama, seat));
        let home = Provider {
            id: "ollama",
            name: "Ollama",
            is_remote: false,
            // There is one graphics card, so one answer at a time.
            model: Arc::new(TurnQueue::new(ollama.clone(), ollama.clone())),
            models: ollama,
        };
        Ok(Self {
            store,
            signals: Arc::new(signals),
            gateway: Arc::new(ModelGateway::new(home, others)),
            runner: Arc::new(runner),
            tools: Arc::new(ToolRegistry::builtin()),
            sieve: Arc::new(Sieve::new(&lexicons)),
            lexicons: lexicons.into(),
            rules: Arc::new(rules),
            speech,
            hanging_up,
        })
    }

    pub fn app(&self, closing: CancellationToken) -> App {
        let (memories, settings) = (self.store.clone(), self.store.clone());
        let memory = Arc::new(MemoryEngine { memories, settings, sieve: self.sieve.clone() });
        App {
            service: ConversationService::new(&self.store, self.gateway.clone(), self.runner.clone(), memory.clone()),
            memory,
            conversations: self.store.clone(),
            messages: self.store.clone(),
            runs: self.store.clone(),
            changes: self.store.clone(),
            memories: self.store.clone(),
            settings: self.store.clone(),
            log: self.store.clone(),
            jobs: self.store.clone(),
            health: self.store.clone(),
            signals: self.signals.clone(),
            gateway: self.gateway.clone(),
            tools: self.tools.clone(),
            workspace: self.runner.clone(),
            speech: self.speech.clone(),
            closing,
        }
    }

    /// A worker with a handler for every kind of job.
    pub async fn worker(&self, name: String, timing: Timing) -> StoreResult<Arc<Worker>> {
        let agent = Arc::new(AgentRuntime::new(
            &self.store,
            self.signals.clone(),
            self.gateway.clone(),
            self.gateway.clone(),
            self.runner.clone(),
            self.tools.clone(),
            self.rules.clone(),
        ));
        let learner = Learner {
            conversations: self.store.clone(),
            messages: self.store.clone(),
            memories: self.store.clone(),
            settings: self.store.clone(),
            models: self.gateway.clone(),
            model: self.gateway.clone(),
            sieve: self.sieve.clone(),
            lexicons: self.lexicons.clone(),
        };
        let (runs, log) = (self.store.clone(), self.store.clone());
        let worker = Worker::new(name, self.store.clone(), self.signals.clone(), timing)
            .with(DoRun { agent: agent.clone(), runs, log, signals: self.signals.clone() })
            .with(SuggestTitle(agent.clone()))
            .with(Learn(learner))
            .with(WarmUp(agent))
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
