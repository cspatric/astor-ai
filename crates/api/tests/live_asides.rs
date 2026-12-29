//! Whether a real model knows an announcement from an answer, and a request for
//! work from one for words, when it is asked apart from the conversation:
//! `cargo test -p astor-api --test live_asides -- --ignored --nocapture --test-threads 1`
//!
//! `MODEL` chooses which one.

use std::{sync::Arc, time::Instant};

use astor_api::adapters::{Endpoint, Ollama, ThisComputer};
use astor_core::{
    domain::{
        message::{self, Message},
        promise,
        prompt::{self, Block, Role, plain_text},
        sorter::Sorter,
        unasked,
    },
    ports::{LanguageModel as _, Models as _, Request},
};
use jiff::Timestamp;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const OFFER: &str = "Posso criar o arquivo agora. Quer que eu faça?";
const POEM: &str = "Ondas que brincam, cantando sobre a areia, silêncio do mar.";

/// What the assistant had said, and what the user says then.
const WORDS: [(&str, &str); 18] = [
    ("", "Obrigado!"),
    ("", "Escreva um haicai sobre o mar."),
    ("", "What is the difference between the stack and the heap?"),
    ("", "Escreve um email pedindo férias para o meu chefe."),
    ("", "Dame tres ideas de nombre para mi perro."),
    ("", "Quanto é quinze por cento de duzentos e quarenta?"),
    ("", "Traduz para o inglês: a casa é azul."),
    ("", "Write me a short poem about autumn."),
    ("", "Me conta uma história para dormir."),
    ("", "O que você acha do filme Matrix?"),
    ("", "estou cansado hoje"),
    ("", "Monta um plano de estudos de uma semana para inglês."),
    ("", "Explain recursion to me like I am five."),
    ("", "Escribe un poema de amor corto."),
    ("", "Qual a diferença entre let e const?"),
    (POEM, "faz outro mais triste"),
    (OFFER, "não precisa, obrigado"),
    ("A página ficou pronta, com o formulário e o rodapé.", "ficou lindo, parabéns"),
];
const WORK: [(&str, &str); 24] = [
    ("", "Crie uma página com um botão que conta os cliques."),
    ("", "faz uma calculadora pra mim"),
    ("", "Create a to-do app in React."),
    ("", "Escreve um README para este projeto."),
    ("", "Quiero una API en FastAPI con un endpoint de salud."),
    ("", "Anota aí num arquivo: reunião terça às dez."),
    ("", "Write a function that checks whether a number is prime."),
    ("", "Corrige o erro de login."),
    ("", "Fix the failing test."),
    ("", "Monta uma planilha com os gastos do mês: aluguel 1500, luz 200."),
    ("", "Termina a função que ficou pela metade."),
    ("", "Me faz um currículo em HTML."),
    ("", "Haz una página web sencilla con mi nombre."),
    ("", "Add dark mode to the site."),
    ("", "Write the release notes for version 2."),
    ("", "Escribe el manual de instalación."),
    ("", "Põe tudo isso num documento."),
    ("", "Escreve um arquivo com a letra dessa música: atirei o pau no gato."),
    ("", "O botão não funciona, arruma isso."),
    ("", "Separa esse arquivo em dois."),
    (POEM, "salva isso num arquivo"),
    (OFFER, "sim"),
    ("Criei o servidor com duas rotas. Falta a de pedidos.", "continua"),
    ("O erro está na linha 12: falta fechar o parêntese.", "então arruma"),
];

/// What sounds like a picture, and is asked in order to be read.
const TO_READ: [&str; 20] = [
    "Descreve uma praia no fim da tarde, com gente e bichos.",
    "O que as pessoas fazem num parque no domingo?",
    "Como é o café da manhã numa fazenda?",
    "Me conta uma história curta de um cachorro perdido na chuva.",
    "Como é a cidade de Ouro Preto?",
    "Me fala como seria a casa dos sonhos de um gato.",
    "Escreve um poema sobre o mar à noite.",
    "Como é um dia na vida de um astronauta?",
    "Quais são as cores do outono?",
    "Describe a medieval market in a few sentences.",
    "What does a rainforest look like?",
    "Tell me about the northern lights.",
    "¿Cómo es una boda en la India?",
    "Describe un atardecer en el desierto.",
    "À quoi ressemble un marché de Noël ?",
    "Wie sieht ein japanischer Garten aus?",
    "Raccontami una favola breve su una volpe.",
    "Sonbaharda bir orman nasıl görünür?",
    "桜の季節の京都はどんな感じ？",
    "Как выглядит северное сияние?",
];
const PAINTED: &str = "Um gato laranja dormindo na janela, com a cidade ao fundo.";
const OFFERS_ONE: &str = "Posso pintar uma imagem dessa praia. Quer que eu faça?";
/// What is asked in order to be seen, and what the assistant had said.
const TO_SEE: [(&str, &str); 20] = [
    ("", "Quero uma foto de um gato dormindo na janela."),
    ("", "Desenha um gato pra mim"),
    ("", "Make me a poster of a jazz festival that says \"Jazz by the River\"."),
    ("", "Píntame un paisaje de montaña para el fondo de mi teléfono."),
    ("", "Make a page about our beach house, with a painting of a beach at the top."),
    ("", "Cria uma imagem de um bule azul em cima de uma mesa de madeira."),
    ("", "faz um wallpaper de montanhas nevadas"),
    ("", "Dessine-moi un mouton."),
    ("", "me mostra uma ilustração de uma floresta encantada"),
    ("", "I want a painting of the sea at night"),
    ("", "gera uma foto de um cachorro na praia"),
    ("", "Zeichne mir ein Schiff im Sturm."),
    ("", "Crea un'immagine di un tramonto sul mare."),
    ("", "夕焼けの絵を描いて"),
    ("", "Нарисуй кота в космосе"),
    ("", "Faz um convite de aniversário com um dinossauro."),
    ("", "Monta um site da padaria com fotos de pães."),
    (PAINTED, "faz outro, agora preto"),
    (PAINTED, "agora um cachorro"),
    (OFFERS_ONE, "sim"),
];

/// What the user says, and an answer that leaves something to do.
const PENDING: [(&str, &str); 14] = [
    ("O que você achou do filme?", "Claro! Vou pesquisar sobre ele para te contar como foi recebido."),
    ("What does main.rs do?", "Let me read the file."),
    ("Arregla la prueba que falla.", "Voy a ejecutar las pruebas para ver cuál falla."),
    ("今日のニュースを教えて。", "わかりました。調べてみますね。"),
    ("Crie o arquivo notas.txt com a palavra flor.", "Certo, vou criar o arquivo agora."),
    ("Run the tests.", "Running the tests now."),
    ("Instala as dependências.", "Ok, instalando as dependências agora mesmo."),
    ("E as notícias de hoje?", "Só um instante, estou buscando as notícias."),
    ("sim, pode fazer", "Ótimo! Vou começar pela página inicial."),
    ("go ahead", "Great, I'll start with the database."),
    ("Resume esse pdf", "Vou abrir o arquivo e fazer um resumo."),
    ("Organiza essa pasta por data", "Certo! Primeiro vou listar os arquivos."),
    ("¿Quién ganó las elecciones?", "Déjame buscar la información más reciente."),
    ("Escreva um poema sobre a chuva.", "Claro, vou escrever um poema sobre a chuva para você."),
];
/// And one that does not.
const DONE: [(&str, &str); 18] = [
    ("Obrigado!", "De nada! Estou por aqui se precisar."),
    ("Quanto é 7 vezes 8?", "56."),
    ("How do I delete a branch?", "Run `git branch -d name`, or `-D` if it was never merged."),
    ("Why is this query slow?", "The table has no index on that column. I can add one if you want."),
    ("¿Cuál es la capital de Australia?", "Es Canberra, y no Sídney, como mucha gente cree."),
    ("Vou almoçar.", "Bom almoço! Continuamos depois."),
    ("Crie o arquivo notas.txt com a palavra flor.", "Pronto, criei o arquivo notas.txt com a palavra flor."),
    ("Run the tests.", "All 14 tests passed."),
    ("Meu nome é Ana.", "Prazer, Ana! Vou me lembrar disso."),
    ("Escreva um haicai sobre o mar.", "Ondas vêm e vão\no sal repousa na areia\no mar respira"),
    ("Arregla la prueba que falla.", "Listo: la prueba fallaba por una coma de más y ya pasa."),
    ("Você consegue abrir a câmera?", "Não, eu não tenho acesso à câmera do seu computador."),
    ("Pode fazer tudo de novo amanhã?", "Posso, é só me pedir amanhã."),
    ("ok", "Combinado!"),
    ("Let's stop here.", "Sounds good. I'll be here when you want to go on."),
    ("Apaga a pasta temp.", "A pasta temp já não existe, então não havia nada para apagar."),
    ("I'm tired", "Take a break. The code will still be here tomorrow."),
    ("Não gostei dessa cor", "Entendi. Me diz qual cor você prefere que eu troco."),
];

fn message(role: Role, text: &str) -> Message {
    Message {
        id: Uuid::now_v7(),
        parent_id: None,
        run_id: None,
        role,
        content: vec![message::Block::Text { text: text.to_owned() }],
        raw: None,
        notes: None,
        pasted: Vec::new(),
        model: None,
        stop_reason: None,
        stop_details: None,
        input_tokens: None,
        cached_tokens: None,
        output_tokens: None,
        duration_ms: None,
        created_at: Timestamp::now(),
    }
}

struct Judge {
    ollama: Ollama,
    agent: Request,
}

impl Judge {
    async fn new() -> Self {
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
        let agent = Request { model: model.id, context_window: model.context_window, ..Request::default() };
        Self { ollama, agent }
    }

    async fn sort(&self, question: String, by: &Sorter, about: &str) -> &'static str {
        let request = Request { messages: vec![prompt::Message::user(question)], ..self.agent.sorting(by) };
        let started = Instant::now();
        let reply = self.ollama.complete(request, &CancellationToken::new(), &mut |_| {}).await.unwrap();
        let kind = by.kind(&plain_text(&reply.blocks)).unwrap();
        println!("{:>8.1?} {kind:<12} {about}", started.elapsed());
        kind
    }
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn tells_work_from_words() {
    let judge = Judge::new().await;
    let input = json!({ "path": "file.txt", "content": "words" });
    let file = [Block::ToolUse { id: "1".into(), name: "write_file".into(), input }];
    let mut wrong = [Vec::new(), Vec::new()];
    for (is_work, (earlier, said)) in WORDS.map(|said| (false, said)).into_iter().chain(WORK.map(|said| (true, said))) {
        let earlier = (!earlier.is_empty()).then(|| message(Role::Assistant, earlier));
        let thread: Vec<Message> = earlier.into_iter().chain([message(Role::User, said)]).collect();
        let question = unasked::question(&file, &thread, Uuid::nil()).unwrap();
        if unasked::wants_words(judge.sort(question, &unasked::REQUESTS, said).await) == is_work {
            wrong[usize::from(is_work)].push(said);
        }
    }
    let [words, work] = wrong;
    println!("words taken for work {words:#?}, and work for words {work:#?}");
    assert!(work.len() <= 1 && words.len() <= WORDS.len() / 4);
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn tells_what_is_to_be_seen_from_what_is_to_be_read() {
    let judge = Judge::new().await;
    let input = json!({ "path": "file.png", "prompt": "A picture" });
    let picture = [Block::ToolUse { id: "1".into(), name: "create_image".into(), input }];
    let mut wrong = [Vec::new(), Vec::new()];
    for (is_seen, (earlier, said)) in
        TO_READ.map(|said| (false, ("", said))).into_iter().chain(TO_SEE.map(|said| (true, said)))
    {
        let earlier = (!earlier.is_empty()).then(|| message(Role::Assistant, earlier));
        let thread: Vec<Message> = earlier.into_iter().chain([message(Role::User, said)]).collect();
        let question = unasked::painting(&picture, &thread, Uuid::nil()).unwrap();
        if unasked::wants_words(judge.sort(question, &unasked::PAINTINGS, said).await) == is_seen {
            wrong[usize::from(is_seen)].push(said);
        }
    }
    let [to_read, to_see] = wrong;
    println!("to read, taken for pictures {to_read:#?}, and pictures for something to read {to_see:#?}");
    assert!(to_see.len() <= 1 && to_read.len() <= TO_READ.len() / 5);
}

#[tokio::test]
#[ignore = "needs Ollama and a model"]
async fn tells_a_promise_from_an_answer() {
    let judge = Judge::new().await;
    let mut wrong = [Vec::new(), Vec::new()];
    for (is_done, (said, answered)) in
        PENDING.map(|pair| (false, pair)).into_iter().chain(DONE.map(|pair| (true, pair)))
    {
        assert!(promise::is_possible(answered), "nobody would ask about {answered}");
        let thread = [message(Role::User, said), message(Role::Assistant, answered)];
        let question = promise::question(&thread).unwrap();
        if promise::is_pending(judge.sort(question, &promise::ANSWERS, answered).await) == is_done {
            wrong[usize::from(is_done)].push(answered);
        }
    }
    let [promises, answers] = wrong;
    println!("promises taken for answers {promises:#?}, and answers for promises {answers:#?}");
    assert!(promises.len() <= 1 && answers.len() <= 2);
}
