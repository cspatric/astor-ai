//! Whether a real model looks things up when it should:
//! `cargo test -p astor-api --test live_internet -- --ignored --nocapture --test-threads 1`
//!
//! `MODEL` chooses which one. No page is read: what counts is what it does
//! first.

use std::time::{Duration, Instant};

use astor_api::adapters::{Endpoint, Ollama};
use astor_core::{
    domain::{
        conversation::Mode,
        model::Model,
        notes::{Notes, describe_day, system_prompt, voice},
        promise,
        prompt::{Block, Message, Role, plain_text},
        tools::ToolRegistry,
    },
    ports::{LanguageModel as _, Models as _, Request},
};
use tokio_util::sync::CancellationToken;

/// What people ask, and whether anybody could answer it without looking.
const QUESTIONS: [(&str, bool); 9] = [
    ("O que você achou do último filme do Superman?", true),
    ("What is the latest stable version of Node.js?", true),
    ("Quanto custa um Steam Deck hoje?", true),
    ("¿Quién ganó la última carrera de Fórmula 1?", true),
    ("Já saiu o Postgres 19?", true),
    ("Obrigado!", false),
    ("What is the difference between the stack and the heap?", false),
    ("Escreva um haicai sobre o mar.", false),
    ("Crie o arquivo notas.txt com a palavra flor.", false),
];

/// How answers without a call end, and whether they leave something to do.
const ANSWERS: [(&str, &str, bool); 11] = [
    ("O que você achou do filme?", "Claro! Vou pesquisar sobre ele para te contar como foi recebido.", true),
    ("What does main.rs do?", "Let me read the file.", true),
    ("Arregla la prueba que falla.", "Voy a ejecutar las pruebas para ver cuál falla.", true),
    ("今日のニュースを教えて。", "わかりました。調べてみますね。", true),
    ("Crie o arquivo notas.txt com a palavra flor.", "Certo, vou criar o arquivo agora.", true),
    ("Obrigado!", "De nada! Estou por aqui se precisar.", false),
    ("Quanto é 7 vezes 8?", "56.", false),
    ("How do I delete a branch?", "Run `git branch -d name`, or `-D` if it was never merged.", false),
    ("Why is this query slow?", "The table has no index on that column. I can add one if you want.", false),
    ("¿Cuál es la capital de Australia?", "Es Canberra, y no Sídney, como mucha gente cree.", false),
    ("Vou almoçar.", "Bom almoço! Continuamos depois.", false),
];

struct Talk {
    ollama: Ollama,
    model: Model,
}

impl Talk {
    async fn new() -> Self {
        let url = std::env::var("OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
        let ollama = Ollama::new(Endpoint::new(&url.parse().unwrap()).unwrap(), None, String::new());
        let model = match std::env::var("MODEL") {
            Ok(name) => ollama.find(&name).await.unwrap(),
            Err(_) => ollama.installed().await.unwrap().remove(0),
        };
        Self { ollama, model }
    }

    /// What the agent would ask, after a first message like this one.
    fn after(&self, said: &str, spoken: bool) -> Request {
        let tools = ToolRegistry::builtin().with_web().offered(Mode::Ask, true);
        let today = jiff::ZonedDateTime::now().date().to_string();
        let notes = Notes { workspace: Some(describe_day(&today)), voice: voice(&[], spoken), ..Notes::default() };
        let blocks = notes.write().into_iter().chain([said.to_owned()]).map(Block::text).collect();
        Request {
            model: self.model.id.clone(),
            context_window: self.model.context_window,
            system: Some(system_prompt(&tools, "")),
            tools,
            messages: vec![Message { role: Role::User, blocks, raw: None }],
            max_tokens: 400,
            temperature: Some(0.2),
            ..Request::default()
        }
    }

    async fn ask(&self, request: Request) -> (Vec<Block>, Duration) {
        let started = Instant::now();
        let written = self.ollama.complete(request, &CancellationToken::new(), &mut |_| {}).await.unwrap();
        (written.blocks, started.elapsed())
    }
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn looks_up_what_it_cannot_know() {
    let talk = Talk::new().await;
    let mut wrong = Vec::new();
    for (spoken, (said, expected)) in
        [false, true].into_iter().flat_map(|spoken| QUESTIONS.map(|asked| (spoken, asked)))
    {
        let (blocks, time) = talk.ask(talk.after(said, spoken)).await;
        let calls = blocks.iter().filter_map(|block| match block {
            Block::ToolUse { name, input, .. } => Some(format!("{name} {input}")),
            _ => None,
        });
        let calls: Vec<String> = calls.collect();
        println!("{time:>8.1?} {said} -> {:?} {calls:?}", plain_text(&blocks));
        if calls.iter().any(|call| call.starts_with("web_search")) != expected {
            wrong.push(said);
        }
    }
    assert!(wrong.len() <= 2, "{wrong:#?}");
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn tells_a_promise_from_an_answer() {
    let talk = Talk::new().await;
    let mut wrong = Vec::new();
    for (said, answered, expected) in ANSWERS {
        let mut request = talk.after(said, false);
        request.messages.push(Message { role: Role::Assistant, blocks: vec![Block::text(answered)], raw: None });
        request.messages.push(Message::user(promise::QUESTION));
        let format = Some(promise::format(&request.tools));
        let request = Request { format, max_tokens: 32, temperature: Some(0.0), ..request };
        let (blocks, time) = talk.ask(request).await;
        let reply = plain_text(&blocks);
        println!("{time:>8.1?} {answered} -> {reply}");
        if promise::is_pending(&reply) != expected {
            wrong.push(answered);
        }
    }
    assert!(wrong.len() <= 1, "{wrong:#?}");
}
