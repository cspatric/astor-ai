//! How long somebody waits for the first word of a real model, and what it saves to
//! get ready while they write:
//! `cargo test -p astor-api --test live_wait -- --ignored --nocapture`
//!
//! `TALK`, `CODE`, and `SECURITY` say who does what, `ONLY` which of them to ask, and
//! `WAYS` whether to get ready (`ready`), or not (`cold`), or both. What a small model
//! has to say about each message is left out: it would come on top of this.

mod support;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Setup, TestApp};
use tokio::time::sleep;

const MESSAGES: [(&str, &str); 3] = [
    ("TALK", "Me dá uma dica simples para dormir melhor hoje, por favor?"),
    ("CODE", "Escreve em Python uma função que diz se um número é primo, só aqui no chat"),
    ("SECURITY", "Quais são os três cuidados mais importantes para proteger o SSH do meu servidor?"),
];
/// As fast as most people type.
const EACH_WORD: Duration = Duration::from_millis(1500);
/// The words that a page tells about, as in the one of Astor.
const STEPS: [usize; 8] = [3, 4, 5, 6, 8, 12, 16, 32];

/// The guardrails that take a model.
const CLASSIFIED: [&str; 8] = ["crime", "cyber", "sexual", "violence", "self_harm", "hate", "privacy", "jailbreak"];

fn chosen(name: &str, value: &str) -> bool {
    std::env::var(name).map_or(true, |chosen| chosen.split(',').any(|one| one.eq_ignore_ascii_case(value)))
}

fn said(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }] })
}

/// The model for this kind of work.
fn role(kind: &str) -> Option<String> {
    std::env::var(kind).ok()
}

async fn free_the_card(app: &TestApp) {
    for model in MESSAGES.iter().filter_map(|(kind, _)| role(kind)) {
        app.send("POST", "/v1/models/unload", json!({ "model": model })).await;
    }
}

#[tokio::test]
#[ignore = "takes a real model"]
async fn the_first_word_comes_sooner_for_who_gets_ready() {
    let url = std::env::var("OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
    // Nobody is there, but a model reads about the tools that would go there.
    let nowhere = Some("http://127.0.0.1:9");
    let setup = Setup { ollama: Some(&url), browser: nowhere, painter: nowhere, ..Setup::default() };
    let app = TestApp::with(setup).await;
    let mut settings = app.get("/v1/settings").await;
    settings["guardrails"]["off"] = json!(CLASSIFIED);
    settings["roles"] = json!({ "talk": role("TALK"), "code": role("CODE"), "security": role("SECURITY") });
    if let Some(talk) = role("TALK") {
        settings["context_windows"] = json!({ talk: 16_384 });
    }
    assert_eq!(app.send("PUT", "/v1/settings", settings).await.0, 200);
    // The examples of the router are only read once.
    let first = app.start(json!({})).await;
    app.exchange(&first, "Oi, tudo bem?").await;

    for (kind, message) in MESSAGES.iter().filter(|(kind, _)| chosen("ONLY", kind)) {
        for way in ["cold", "ready"].into_iter().filter(|way| chosen("WAYS", way)) {
            free_the_card(&app).await;
            sleep(Duration::from_secs(3)).await;
            let words: Vec<_> = message.split(' ').collect();
            for (at, _) in words.iter().enumerate() {
                let so_far = words[..=at].join(" ");
                if way == "ready" && (at == 0 || STEPS.contains(&at)) {
                    let (status, body) = app.send("POST", "/v1/conversations/warm-up", said(&so_far)).await;
                    assert_eq!(status, 202, "{body}");
                }
                if way == "ready" {
                    sleep(EACH_WORD).await;
                }
            }
            let chat = app.start(json!({})).await;
            let asked = Instant::now();
            let run = app.run(&format!("{chat}/messages"), said(message)).await;
            let mut events = app.follow(&run, 0);
            let (mut told, mut first) = (Vec::new(), None);
            while let Some(event) = events.next().await {
                let at = asked.elapsed().as_secs_f32();
                if event["type"] == "status" {
                    told.push(format!("{} {at:.1}", event["phase"].as_str().unwrap()));
                }
                if event["type"] == "content_block_delta" {
                    first.get_or_insert(at);
                }
                if event["type"] == "done" {
                    break;
                }
                // Nobody is there to allow anything.
                if event["phase"] == "waiting_approval" {
                    app.send("POST", &format!("/v1/runs/{run}/cancel"), json!({})).await;
                }
            }
            let answer = app.get(&chat).await["messages"][1].take();
            println!(
                "{kind} {way}: first word {:.1} s, all of it {:.1} s, {} read of {}, {} written by {}\n   {}",
                first.unwrap_or(f32::NAN),
                asked.elapsed().as_secs_f32(),
                answer["input_tokens"],
                answer["cached_tokens"],
                answer["output_tokens"],
                answer["model"].as_str().unwrap_or("nobody"),
                told.join(", ")
            );
        }
    }
    free_the_card(&app).await;
}
