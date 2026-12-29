//! Searches, with a scripted server in the place of `SearXNG`.

mod support;

use std::sync::{Arc, Mutex};

use astor_browser::{Limits, Searxng};
use astor_protocol::web::{Found, SearchRequest, SearchResults};
use axum::{
    Json, Router,
    extract::Query,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use support::{Names, Service};
use tokio::net::TcpListener;

type Question = Vec<(String, String)>;
type Script = Arc<dyn Fn(&[&str]) -> Response + Send + Sync>;

/// Answers as it is told to, by the names of the engines that are asked, and
/// remembers the questions.
struct Engines {
    service: Service,
    questions: Arc<Mutex<Vec<Question>>>,
}

fn value<'a>(question: &'a Question, name: &str) -> &'a str {
    question.iter().find(|(key, _)| key == name).map_or("", |(_, value)| value)
}

impl Engines {
    /// There are five for the web and one for the news.
    async fn new(script: impl Fn(&[&str]) -> Response + Send + Sync + 'static) -> Self {
        let questions: Arc<Mutex<Vec<Question>>> = Arc::default();
        let (memory, script): (_, Script) = (questions.clone(), Arc::new(script));
        let ask = async move |Query(question): Query<Question>| {
            let answer = script(&value(&question, "engines").split(',').collect::<Vec<_>>());
            memory.lock().unwrap().push(question);
            answer
        };
        let web = ["one", "two", "three", "four", "five"].map(|name| (name, "general", true));
        let listed = web.into_iter().chain([("today", "news", true), ("off", "general", false)]);
        let engines =
            listed.map(|(name, kind, on)| json!({ "name": name, "enabled": on, "categories": [kind, "web"] }));
        let config = json!({ "engines": engines.collect::<Vec<_>>(), "version": "x" });
        let routes = Router::new().route("/search", get(ask)).route("/config", get(async || Json(config)));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine = Searxng::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async { axum::serve(listener, routes).await.unwrap() });
        Self { service: Service::new(engine, Names::default(), Limits::default()), questions }
    }

    async fn answering(answer: impl IntoResponse + Clone + Send + Sync + 'static) -> Self {
        Self::new(move |_| answer.clone().into_response()).await
    }

    async fn search(&self, query: &str, language: Option<&str>) -> Result<Vec<Found>, (u16, String)> {
        self.look_up(query, language).await.map(|found| found.results)
    }

    async fn look_up(&self, query: &str, language: Option<&str>) -> Result<SearchResults, (u16, String)> {
        let request = SearchRequest { query: query.into(), language: language.map(str::to_owned), limit: 5 };
        self.service.ask("/v1/search", &request).await
    }

    /// The engines of each question so far.
    fn asked(&self) -> Vec<String> {
        self.questions.lock().unwrap().iter().map(|question| value(question, "engines").to_owned()).collect()
    }
}

/// Some pages about anything, and who did not answer.
fn pages(count: usize, unresponsive: &[&str]) -> Response {
    let pages: Vec<_> = (0..count).map(|n| json!({ "url": format!("https://a.example/{n}"), "title": "A" })).collect();
    let unresponsive: Vec<_> = unresponsive.iter().map(|name| json!([name, "CAPTCHA"])).collect();
    results(&json!(pages), &json!(unresponsive)).into_response()
}

fn results(results: &Value, unresponsive: &Value) -> Json<Value> {
    Json(json!({
        "query": "q", "number_of_results": 0, "results": results, "answers": [], "corrections": [], "infoboxes": [],
        "suggestions": [], "unresponsive_engines": unresponsive
    }))
}

#[tokio::test]
async fn results_come_once_and_the_best_first() {
    let engines = Engines::answering(results(
        &json!([
            { "url": "https://a.example/film?utm_source=x", "title": "The film", "content": "It came\n out. ", "score": 2.0,
              "engine": "one", "engines": ["one"], "publishedDate": null, "category": "general" },
            { "url": "https://b.example/", "title": "Reviews", "content": null, "score": 0.5 },
            { "url": "http://localhost/", "title": "Not on the web", "score": 9.0 },
            { "url": "https://c.example/news", "title": "Premiere", "content": "It is today.", "score": 7.5,
              "publishedDate": "2026-12-17T09:00:00" },
            { "url": "https://www.a.example/film/", "title": "The film (again)", "content": "", "score": 1.0,
              "publishedDate": "2026-12-18T00:00:00" }
        ]),
        &json!([["slow", "timeout"]]),
    ))
    .await;
    let found = |title: &str, url: &str, excerpt: &str, published: Option<&str>| Found {
        title: title.into(),
        url: url.into(),
        excerpt: excerpt.into(),
        published: published.map(str::to_owned),
    };
    assert_eq!(
        engines.search("film", None).await.unwrap(),
        [
            found("Premiere", "https://c.example/news", "It is today.", Some("2026-12-17")),
            found("The film", "https://a.example/film", "It came out.", Some("2026-12-18")),
            found("Reviews", "https://b.example/", "", None),
        ]
    );
}

#[tokio::test]
async fn the_question_goes_in_the_words_of_whoever_asked() {
    let engines = Engines::answering(results(&json!([]), &json!([]))).await;
    for (query, language, sent, tag) in [
        ("estreias de dezembro & preço", Some("pt-BR"), "estreias de dezembro & preço", "pt-BR"),
        ("!!g c++ :fr \"a b\"", None, "g c++ fr \"a b\"", "all"),
        ("x", Some("brazilian"), "x", "all"),
    ] {
        assert_eq!(engines.search(query, language).await, Ok(vec![]), "finding nothing is an answer too");
        let question = engines.questions.lock().unwrap()[0].clone();
        assert_eq!((value(&question, "q"), value(&question, "language")), (sent, tag));
        engines.questions.lock().unwrap().clear();
    }
    let (status, words) = engines.search(" \n", None).await.unwrap_err();
    assert!(status == 400 && words.contains("what to search for"), "{status} {words}");
    assert!(engines.questions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn each_search_goes_to_the_engines_that_have_waited_the_longest() {
    let engines = Engines::new(|_| pages(9, &[])).await;
    for query in ["a", "b", "c", "d"] {
        assert_eq!(engines.search(query, None).await.unwrap().len(), 5);
    }
    assert_eq!(engines.asked(), ["one,two,today", "three,four,today", "five,one,today", "two,three,today"]);
    for query in ["b", "B", " b "] {
        assert_eq!(engines.search(query, None).await.unwrap().len(), 5);
    }
    assert_eq!(engines.asked().len(), 4, "what was found lately is not looked for again");
}

#[tokio::test]
async fn others_take_the_place_of_those_that_do_not_answer() {
    let engines = Engines::new(|asked| match asked {
        ["one", ..] => pages(0, &["one", "two", "today"]),
        ["three", "four"] => pages(2, &["four"]),
        _ => pages(9, &[]),
    })
    .await;
    assert_eq!(engines.search("a", None).await.unwrap().len(), 5);
    assert_eq!(engines.asked(), ["one,two,today", "three,four", "five"], "until there are enough results");
    assert_eq!(engines.search("b", None).await.unwrap().len(), 5);
    assert_eq!(engines.asked()[3..], ["three,five"], "the others are resting");
}

#[tokio::test]
async fn exact_words_that_nobody_wrote_are_looked_for_as_words() {
    let engines = Engines::new(|_| pages(0, &["today"])).await;
    assert_eq!(engines.look_up("\"a b\" c", None).await, Ok(SearchResults::default()), "finding nothing is an answer");
    let queries: Vec<_> = engines.questions.lock().unwrap().iter().map(|q| value(q, "q").to_owned()).collect();
    assert_eq!(queries, ["\"a b\" c", "\"a b\" c", "a b c", "a b c"]);

    let calls = Mutex::new(0);
    let engines = Engines::new(move |_| {
        let mut calls = calls.lock().unwrap();
        *calls += 1;
        pages(if *calls > 2 { 9 } else { 0 }, &[])
    });
    let found = engines.await.look_up("\"a b\" c", None).await.unwrap();
    assert_eq!((found.results.len(), found.instead.as_deref()), (5, Some("a b c")));
}

#[tokio::test]
async fn engines_that_fail_are_not_taken_for_silence() {
    let engines = Engines::new(|asked| pages(0, asked)).await;
    let (status, words) = engines.search("film", None).await.unwrap_err();
    assert!(status == 503 && words.contains("do not search again") && words.contains("do not guess"), "{words}");
    assert_eq!(engines.asked(), ["one,two,today", "three,four", "five"]);
    assert_eq!(engines.search("films", None).await.unwrap_err().0, 503);
    assert_eq!(engines.asked().len(), 3, "a moment later, nobody is asked at all");

    for (status, body) in [(403, "Forbidden"), (200, "<p>Under maintenance."), (200, r#"{"error":"no"}"#)] {
        let broken = Engines::answering((StatusCode::from_u16(status).unwrap(), body)).await;
        let (status, words) = broken.search("film", None).await.unwrap_err();
        assert!(status == 503 && words.contains("not working"), "{body}: {status} {words}");
    }
}

#[tokio::test]
async fn without_a_search_engine_it_says_so() {
    let service = Service::reading(Names::default(), Limits::default());
    let request = SearchRequest { query: "film".into(), language: None, limit: 5 };
    let (status, words) = service.ask::<SearchResults>("/v1/search", &request).await.unwrap_err();
    assert!(status == 503 && words.contains("not working") && words.contains("do not guess"), "{status} {words}");
}
