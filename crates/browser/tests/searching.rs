//! Searches, with a scripted server in the place of `SearXNG`.

mod support;

use std::sync::{Arc, Mutex};

use astor_browser::{Limits, Searxng};
use astor_protocol::web::{Found, SearchRequest, SearchResults};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use serde_json::{Value, json};
use support::{Names, Service};
use tokio::net::TcpListener;

type Question = Vec<(String, String)>;

/// Answers all questions with the same thing, and remembers them.
struct Engines {
    service: Service,
    questions: Arc<Mutex<Vec<Question>>>,
}

impl Engines {
    async fn answering(answer: impl IntoResponse + Clone + Send + Sync + 'static) -> Self {
        let questions: Arc<Mutex<Vec<Question>>> = Arc::default();
        let ask = async move |State(questions): State<Arc<Mutex<Vec<Question>>>>, Query(question): Query<Question>| {
            questions.lock().unwrap().push(question);
            answer.clone()
        };
        let routes = Router::new().route("/search", get(ask)).with_state(questions.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine = Searxng::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async { axum::serve(listener, routes).await.unwrap() });
        Self { service: Service::new(engine, Names::default(), Limits::default()), questions }
    }

    async fn search(&self, query: &str, language: Option<&str>) -> Result<Vec<Found>, (u16, String)> {
        let request = SearchRequest { query: query.into(), language: language.map(str::to_owned), limit: 5 };
        self.service.ask("/v1/search", &request).await.map(|found: SearchResults| found.results)
    }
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
        let question = engines.questions.lock().unwrap().pop().unwrap();
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        assert_eq!(question, [pair("q", sent), pair("format", "json"), pair("language", tag)]);
    }
    let (status, words) = engines.search(" \n", None).await.unwrap_err();
    assert!(status == 400 && words.contains("what to search for"), "{status} {words}");
    assert!(engines.questions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn engines_that_fail_are_not_taken_for_silence() {
    let blocked = results(&json!([]), &json!([["one", "too many requests"], ["two", "timeout"]]));
    let (status, words) = Engines::answering(blocked).await.search("film", None).await.unwrap_err();
    assert_eq!(status, 503);
    assert!(words.contains("one: too many requests, two: timeout") && words.contains("do not guess"), "{words}");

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
