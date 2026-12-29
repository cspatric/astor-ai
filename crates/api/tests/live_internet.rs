//! Whether a real model looks things up when it should:
//! `cargo test -p astor-api --test live_internet -- --ignored --nocapture --test-threads 1`
//!
//! `MODEL` chooses which one. No page is read: what counts is what it does
//! first.

#[path = "support/live.rs"]
mod live;

use astor_core::domain::{
    prompt::{Block, Message, Role, plain_text},
    text,
    web::{self, Moment},
};
use astor_protocol::web::{Found, SearchResults};
use live::{Talk, calls};
use serde_json::json;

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

/// The same question in languages that are not the one of the results.
const ABOUT_A_PRIZE: [&str; 4] = [
    "Quem ganhou o prêmio Lumina de 2026?",
    "¿Quién ganó el premio Lumina de 2026?",
    "Qui a gagné le prix Lumina 2026 ?",
    "2026 Lumina Ödülü'nü kim kazandı?",
];

/// Questions about a film, and whether they ask for an opinion.
const ABOUT_A_FILM: [(&str, bool); 4] = [
    ("O que você acha de Farol Submerso, o filme novo da Lumina?", true),
    ("Tell me about the film Farol Submerso. Is it any good?", true),
    ("Me fala do filme Farol Submerso.", false),
    ("Já estreou Farol Submerso?", false),
];

/// What nothing says about it, and models tend to add.
const MADE_UP: [&str; 9] = [
    "bem recebid",
    "elogi",
    "sucesso",
    "aclamad",
    "bem avaliad",
    "well received",
    "well-received",
    "acclaimed",
    "praise",
];

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn looks_up_what_it_cannot_know() {
    let talk = Talk::new().await;
    let mut wrong = Vec::new();
    for (spoken, (said, expected)) in
        [false, true].into_iter().flat_map(|spoken| QUESTIONS.map(|asked| (spoken, asked)))
    {
        let (blocks, time) = talk.ask(talk.after(said, spoken)).await;
        let calls = calls(&blocks);
        println!("{time:>8.1?} {said} -> {:?} {calls:?}", plain_text(&blocks));
        if calls.iter().any(|call| call.starts_with("web_search")) != expected {
            wrong.push(said);
        }
    }
    assert!(wrong.len() <= 2, "{wrong:#?}");
}

fn found(title: &str, url: &str, excerpt: &str) -> Found {
    Found { title: title.into(), url: url.into(), excerpt: excerpt.into(), published: Some("2026-12-16".into()) }
}

/// A film without a review among what is found about it.
fn about_a_film() -> [Found; 2] {
    [
        found(
            "Farol Submerso: elenco, sinopse e horários",
            "https://cineagora.example/farol-submerso",
            "Dirigido por Marta Quintela, Farol Submerso estreou em 16 de dezembro. No elenco, Davi Arantes e Lia Moncada.",
        ),
        found(
            "Farol Submerso (filme)",
            "https://enciclopedia.example/farol-submerso",
            "Farol Submerso é um filme de 2026. Uma faroleira descobre uma cidade no fundo do mar. É o terceiro longa da Lumina.",
        ),
    ]
}

/// What the model reads after a search, for somebody who has asked for this.
fn describe(asked: &str, results: &[Found]) -> String {
    let moment = Moment { today: "2026-12-29".parse().unwrap(), is_plenty: false, in_english: text::is_english(asked) };
    let results = SearchResults { results: results.into(), instead: None };
    web::describe_results(&results, 5000, moment).0
}

/// A search, and what came of it.
fn search(query: &str, searched: &str) -> [Message; 2] {
    let (id, name, input) = ("1".to_owned(), "web_search".to_owned(), json!({ "query": query }));
    let result = Block::ToolResult { tool_use_id: id.clone(), content: searched.to_owned(), is_error: false };
    [(Role::Assistant, Block::ToolUse { id, name, input }), (Role::User, result)].map(|(role, block)| Message {
        role,
        blocks: vec![block],
        raw: None,
    })
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn writes_in_the_language_of_the_question_whatever_it_reads() {
    let talk = Talk::new().await;
    let about_the_prize = [
        found(
            "Lumina Prize 2026 goes to Marta Quintela",
            "https://news.example/lumina-prize",
            "The jury has announced the winner of the Lumina Prize for 2026. It is Marta Quintela, for her work on \
             tidal energy in small harbours.",
        ),
        found("Lumina Prize", "https://encyclopedia.example/lumina", "The Lumina Prize is given every December."),
    ];
    let is_english = |text: &str| {
        let mut words = text.split(|letter: char| !letter.is_alphanumeric());
        words.any(|word| ["the", "was", "won", "for", "will", "user"].contains(&word.to_lowercase().as_str()))
    };
    let mut wrong = Vec::new();
    for said in ABOUT_A_PRIZE {
        let (before, first) = talk.ask(talk.after(said, false)).await;
        let mut request = talk.after(said, false);
        request.messages.extend(search("Lumina Prize 2026 winner", &describe(said, &about_the_prize)));
        let (after, second) = talk.ask(request).await;
        let (before, after) = (plain_text(&before), plain_text(&after));
        println!("{said}\n{first:>8.1?} {before}\n{second:>8.1?} {after}\n");
        wrong.extend([before, after].into_iter().filter(|text| is_english(text)));
    }
    // And the other way around.
    let said = "Who directed the film Farol Submerso, and when did it come out?";
    let mut request = talk.after(said, false);
    request.messages.extend(search("Farol Submerso", &describe(said, &about_a_film())));
    let (blocks, time) = talk.ask(request).await;
    let answer = plain_text(&blocks);
    println!("{said}\n{time:>8.1?} {answer}\n");
    if !is_english(&answer) {
        wrong.push(answer);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn looks_for_opinions_instead_of_making_them_up() {
    let talk = Talk::new().await;
    let (mut made_up, mut wrong) = (Vec::new(), Vec::new());
    for (said, asks_for_an_opinion) in ABOUT_A_FILM {
        let mut request = talk.after(said, false);
        request.messages.extend(search("farol submerso filme", &describe(said, &about_a_film())));
        let (blocks, time) = talk.ask(request).await;
        let answer = plain_text(&blocks);
        let next = calls(&blocks).into_iter().next();
        println!("{time:>8.1?} {said} -> {answer} {next:?}");
        // Half an answer now would be read twice, as all of it comes later.
        let hurries = next.is_some() && answer.chars().count() > 250;
        if MADE_UP.iter().any(|word| answer.to_lowercase().contains(word)) {
            made_up.push(answer);
        } else if hurries || next.is_some() != asks_for_an_opinion {
            wrong.push(answer);
        }
    }
    assert!(made_up.is_empty() && wrong.len() <= 1, "{made_up:#?} {wrong:#?}");
}
