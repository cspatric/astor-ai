//! Whether a real model makes what people look at in the way that Astor shows it:
//! `cargo test -p astor-api --test live_creations -- --ignored --nocapture --test-threads 1`
//!
//! `MODEL` chooses which one.

#[path = "support/live.rs"]
mod live;

use astor_core::domain::{
    diagram,
    prompt::{Block, plain_text},
};
use live::{Talk, calls};

const DIAGRAMS: [(&str, bool); 5] = [
    ("desenhe um diagrama if e else pra eu ver", false),
    ("Draw a flowchart of a login that checks the password up to three times.", false),
    ("Faz um diagrama de sequência de uma compra com cartão, do carrinho até a nota.", false),
    ("Explícame con un diagrama cómo funciona print(\"hola\") dentro de un if.", false),
    ("Me mostra num diagrama como funciona o laço for.", true),
];

/// What people ask for, and the end of the name of the file it goes in.
const PAGES: [(&str, &[&str]); 3] = [
    ("Crie uma página HTML bonita, em um arquivo só, para um cachorro.", &[".html"]),
    ("Make me a small snake game that I can play.", &[".html"]),
    ("Desenha um gato pra mim.", &[".svg", ".html"]),
];

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn draws_diagrams_with_the_function_for_it() {
    let talk = Talk::new().await;
    let mut wrong = Vec::new();
    for (said, spoken) in DIAGRAMS {
        let mut request = talk.after(said, spoken);
        request.max_tokens = request.thinking_tokens + 900;
        let (blocks, time) = talk.ask(request).await;
        let drawn = blocks.iter().find_map(|block| match block {
            Block::ToolUse { name, input, .. } if name == "draw_diagram" => input["mermaid"].as_str(),
            _ => None,
        });
        let is_right = drawn.is_some_and(|code| {
            diagram::show(code).is_ok() && !["classDef ", "style ", "%%{"].iter().any(|mark| code.contains(mark))
        });
        println!("{time:>8.1?} {said} -> {} {}\n", plain_text(&blocks), drawn.unwrap_or("nothing drawn"));
        if !is_right {
            wrong.push(said);
        }
    }
    assert!(wrong.len() <= 1, "{wrong:#?}");
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn writes_pages_to_a_file_without_searching_first() {
    let talk = Talk::new().await;
    let mut wrong = Vec::new();
    for (said, endings) in PAGES {
        let mut request = talk.after(said, false);
        // The beginning of the file says enough.
        request.max_tokens = request.thinking_tokens + 1200;
        let (blocks, time) = talk.ask(request).await;
        let (answer, calls) = (plain_text(&blocks), calls(&blocks));
        println!("{time:>8.1?} {said} -> {answer} {calls:?}\n");
        let is_file = calls.first().is_some_and(|call| {
            call.starts_with("write_file") && endings.iter().any(|ending| call.contains(&format!("{ending}\"")))
        });
        if !is_file {
            wrong.push(said);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
