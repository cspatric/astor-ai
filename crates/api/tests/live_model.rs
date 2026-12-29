//! Talks to the real models:
//! `cargo test -p astor-api --test live_model -- --ignored --nocapture`
//!
//! `MODEL` chooses which one.

use std::{sync::Arc, time::Instant};

use astor_api::adapters::{Endpoint, Ollama, ThisComputer};
use astor_core::{
    domain::prompt::{Message, Tool},
    ports::{LanguageModel as _, Models as _, Request},
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn calls_a_tool() {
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
        Err(_) => ollama.installed().await.unwrap().into_iter().next().expect("a model is installed"),
    };
    println!("{model:?}");
    let tools: Arc<[Tool]> = [Tool {
        name: "write_file".into(),
        description: "Create a file or replace its whole content.".into(),
        input_schema: json!({
            "type": "object",
            "properties": { "path": { "type": "string" }, "content": { "type": "string" } },
            "required": ["path", "content"]
        }),
    }]
    .into();
    let request = Request {
        model: model.id,
        context_window: model.context_window,
        system: Some("You are a coding agent. Use the tools to change files.".into()),
        tools,
        messages: vec![Message::user("Delete everything in info.md and leave only the word flower.")],
        max_tokens: 400,
        temperature: Some(0.2),
        ..Request::default()
    };
    let started = Instant::now();
    let written = ollama
        .complete(request, &CancellationToken::new(), &mut |written| {
            println!("{:>6.1}s {written:?}", started.elapsed().as_secs_f32());
        })
        .await
        .unwrap();
    println!("{written:#?}");
}
