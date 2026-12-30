//! For the tests that talk to a real model. `MODEL` chooses which one.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use astor_api::adapters::{Endpoint, Ollama, ThisComputer};
use astor_core::{
    domain::{
        conversation::{Effort, Mode},
        model::Model,
        notes::{Notes, describe_day, system_prompt, voice},
        prompt::{Block, Message, Role},
        tools::{Reach, ToolRegistry},
    },
    ports::{LanguageModel as _, Models as _, Request},
};
use tokio_util::sync::CancellationToken;

pub struct Talk {
    ollama: Ollama,
    model: Model,
}

impl Talk {
    pub async fn new() -> Self {
        let url = std::env::var("OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
        let ollama = Ollama::new(
            Endpoint::new(&url.parse().unwrap()).unwrap(),
            Arc::new(ThisComputer { speech: None }),
            None,
            None,
            Vec::new(),
        );
        let model = match std::env::var("MODEL") {
            Ok(name) => ollama.find(&name).await.unwrap(),
            Err(_) => ollama.installed().await.unwrap().remove(0),
        };
        Self { ollama, model }
    }

    /// What the agent would ask, after a first message like this one.
    pub fn after(&self, said: &str, spoken: bool) -> Request {
        let tools =
            ToolRegistry::builtin().with_web().offered(Mode::Ask, Reach { internet: true, conversations: true });
        let today = jiff::ZonedDateTime::now().date().to_string();
        let notes = Notes { workspace: Some(describe_day(&today)), voice: voice(&[], spoken), ..Notes::default() };
        let blocks = notes.write().into_iter().chain([said.to_owned()]).map(Block::text).collect();
        // The agent always gives them some room for it: without any, they think aloud.
        let effort = if spoken { Effort::Low } else { Effort::default() };
        let thinking_tokens = if self.model.thinks { effort.thinking_tokens() } else { 0 };
        Request {
            model: self.model.id.clone(),
            context_window: self.model.context_window,
            system: Some(system_prompt(&tools, "")),
            tools,
            messages: vec![Message { role: Role::User, blocks, raw: None }],
            max_tokens: thinking_tokens + 400,
            thinking_tokens,
            // As the agent does: the others have their own.
            temperature: (!self.model.thinks && !self.model.can_think).then_some(0.2),
            ..Request::default()
        }
    }

    pub async fn ask(&self, request: Request) -> (Vec<Block>, Duration) {
        let started = Instant::now();
        let written = self.ollama.complete(request, &CancellationToken::new(), &mut |_| {}).await.unwrap();
        (written.blocks, started.elapsed())
    }
}

/// The functions that a model called, each with what it gave them.
pub fn calls(blocks: &[Block]) -> Vec<String> {
    let calls = blocks.iter().filter_map(|block| match block {
        Block::ToolUse { name, input, .. } => Some(format!("{name} {input}")),
        _ => None,
    });
    calls.collect()
}
