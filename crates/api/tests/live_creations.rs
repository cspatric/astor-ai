//! Whether a real model makes what people look at in the way that Astor shows it:
//! `cargo test -p astor-api --test live_creations -- --ignored --nocapture --test-threads 1`
//!
//! `MODEL` chooses which one.

#[path = "support/live.rs"]
mod live;

use astor_core::domain::{
    conversation::Mode,
    diagram,
    notes::system_prompt,
    prompt::{Block, plain_text},
    tools::{Reach, ToolRegistry},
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

/// What people ask for where somebody paints: the function for it, and a part
/// of what it has to be told.
const PICTURES: [(&str, &str, &str); 9] = [
    ("Quero uma foto de um gato dormindo na janela.", "create_image", "\"last_step\":true"),
    ("Desenha um gato pra mim.", "create_image", ""),
    ("Make me a poster of a jazz festival that says \"Jazz by the River\".", "create_image", "Jazz by the River"),
    ("Píntame un paisaje de montaña para el fondo de mi teléfono.", "create_image", "\"shape\":\"tall\""),
    (
        "Make a page about our beach house, with a painting of a beach at the top.",
        "create_image",
        "\"last_step\":false",
    ),
    ("Deixa o céu da foto praia.png cor-de-rosa.", "edit_image", "praia.png"),
    ("Change the sign in shop.jpg so that it says \"Open\".", "edit_image", "Open"),
    ("Crie um ícone de engrenagem para o botão de configurações.", "write_file", ".svg\""),
    ("Draw a flowchart of a login that checks the password.", "draw_diagram", ""),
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

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn knows_which_pictures_are_painted() {
    let talk = Talk::new().await;
    let everywhere = Reach { internet: true, conversations: true };
    let tools = ToolRegistry::builtin().with_web().with_pictures().offered(Mode::Ask, everywhere);
    let mut wrong = Vec::new();
    for (said, function, told) in PICTURES {
        let mut request = talk.after(said, false);
        request.system = Some(system_prompt(&tools, ""));
        request.tools.clone_from(&tools);
        request.max_tokens = request.thinking_tokens + 900;
        let (blocks, time) = talk.ask(request).await;
        let calls = calls(&blocks);
        println!("{time:>8.1?} {said} -> {} {calls:?}\n", plain_text(&blocks));
        if !calls.first().is_some_and(|call| call.starts_with(function) && call.contains(told)) {
            wrong.push(said);
        }
    }
    assert!(wrong.len() <= 1, "{wrong:#?}");
}
