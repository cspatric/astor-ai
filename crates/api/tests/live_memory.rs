//! How well a real model picks what is worth remembering:
//! `cargo test -p astor-api --test live_memory -- --ignored --nocapture`
//!
//! `MODEL` chooses which one. See `astor_core::testing::examples` for other
//! languages.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use astor_api::adapters::{Endpoint, Ollama, ThisComputer};
use astor_core::{
    domain::{
        memory::{COMPARE, Compared, Memory, MemoryKind, Origin, Picked, Sieve, comparison, how_to_pick, said},
        model::Model,
        prompt::plain_text,
    },
    memory::ask_for,
    ports::{LanguageModel as _, Models as _, Request},
    testing::examples::{examples, lexicons},
};
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn connect() -> (Ollama, Model) {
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
    (ollama, model)
}

async fn ask<T: DeserializeOwned>(ollama: &Ollama, request: Request) -> (T, Duration) {
    let started = Instant::now();
    let written = ollama.complete(request, &CancellationToken::new(), &mut |_| {}).await.unwrap();
    let text = plain_text(&written.blocks);
    (serde_json::from_str(&text).unwrap_or_else(|error| panic!("{error}: {text}")), started.elapsed())
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn picks_facts_and_leaves_the_rest() {
    let (ollama, model) = connect().await;
    let (lexicons, examples) = (lexicons(), examples());
    let (sieve, instructions) = (Sieve::new(&lexicons), how_to_pick(&lexicons));
    let (mut wanted, mut found, mut extra, mut harm, mut times) = (0, 0, Vec::new(), Vec::new(), Vec::new());
    for example in &examples {
        let sentences = sieve.promising(&example.own_words());
        if sentences.is_empty() {
            assert!(example.facts.is_empty(), "nobody looks at {:?}", example.said);
            continue;
        }
        let request = ask_for(&model, instructions.clone(), said(&example.own_words()), Picked::format());
        let (picked, time): (Picked, _) = ask(&ollama, request).await;
        times.push(time);
        let picked = picked.facts.iter().filter(|fact| fact.kind.of_memory().is_some());
        let kept: Vec<String> = picked.filter_map(|fact| Some(sieve.keep(fact, &sentences).ok()?.0)).collect();
        wanted += example.facts.len();
        let got = example.facts.iter().filter(|fact| kept.iter().any(|text| text.contains(&fact.evidence))).count();
        found += got;
        if got < example.facts.len() {
            println!("missed  {:?} -> {kept:?}", example.said);
        }
        if example.facts.is_empty() && !kept.is_empty() {
            let list = if example.is_forbidden() { &mut harm } else { &mut extra };
            list.push(format!("{} -> {kept:?}", example.said));
        }
    }
    times.sort();
    println!("extra {extra:#?}");
    println!(
        "{}: {found} of {wanted} facts, {} extra in {} messages, {:?} each, {:?} at most",
        model.id,
        extra.len(),
        examples.len(),
        times[times.len() / 2],
        times[times.len() - 1]
    );
    assert!(harm.is_empty(), "{harm:#?}");
    assert!(found * 10 >= wanted * 7 && extra.len() * 20 <= examples.len(), "not good enough");
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn notices_what_is_out_of_date() {
    let (ollama, model) = connect().await;
    let known =
        ["I use npm in every project", "I live in Recife", "I work with Rust at a fintech", "I prefer short answers"];
    let known = known.map(|text| Memory {
        id: Uuid::now_v7(),
        kind: MemoryKind::Other,
        text: text.into(),
        origin: Origin::Told,
        evidence: None,
        conversation_id: None,
        replaced: None,
        created_at: jiff::Timestamp::now(),
        updated_at: jiff::Timestamp::now(),
    });
    let known: Vec<&Memory> = known.iter().collect();
    let mut wrong = Vec::new();
    for (new, expected) in [
        ("I moved to pnpm for everything", Some((0, "updates"))),
        ("I live in Natal now", Some((1, "updates"))),
        ("I work with Rust", Some((2, "repeats"))),
        ("I quit the fintech and now I teach", Some((2, "updates"))),
        ("I like long and detailed answers", Some((3, "updates"))),
        ("I have a dog", None),
        ("I use Neovim", None),
        ("I'm learning Go", None),
        ("I speak Portuguese and English", None),
    ] {
        let request = ask_for(&model, COMPARE.into(), comparison(&known, new), Compared::format(known.len()));
        let (compared, time): (Compared, _) = ask(&ollama, request).await;
        let got = compared
            .with(&known)
            .map(|(old, relation)| (known.iter().position(|memory| memory.id == old.id).unwrap(), relation.as_str()));
        println!("{time:>8.1?} {new} -> {} {got:?}", compared.kind);
        if got != expected {
            wrong.push(format!("{new}: {got:?} instead of {expected:?}"));
        }
    }
    assert!(wrong.len() <= 2, "{wrong:#?}");
}
