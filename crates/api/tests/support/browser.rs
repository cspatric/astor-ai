//! A browser that finds what it was told to, and remembers what it was asked.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Browser {
    /// `None` for an answer that never comes.
    replies: Mutex<VecDeque<Option<(StatusCode, Value)>>>,
    asked: Mutex<Vec<(String, Value)>>,
}

type Shared = State<Arc<Browser>>;

impl Browser {
    pub async fn open() -> (Arc<Self>, String) {
        let browser = Arc::new(Self::default());
        let router = Router::new()
            .route("/health", get(async || "ok"))
            .route("/v1/search", post(answer))
            .route("/v1/read", post(answer))
            .with_state(browser.clone());
        (browser, super::serve(router).await)
    }

    fn will(&self, reply: Option<(StatusCode, Value)>) {
        self.replies.lock().unwrap().push_back(reply);
    }

    /// Finds these pages, each with a title, an address, and an excerpt.
    pub fn will_find(&self, pages: &[(&str, &str, &str)]) {
        let results =
            pages.iter().map(|(title, url, excerpt)| json!({ "title": title, "url": url, "excerpt": excerpt }));
        self.will(Some((StatusCode::OK, json!({ "results": results.collect::<Vec<_>>() }))));
    }

    /// Shows this part of the page at an address, and where the next one is.
    pub fn will_show(&self, url: &str, text: &str, next_offset: Option<usize>) {
        self.will(Some((
            StatusCode::OK,
            json!({ "url": url, "title": "Doom", "text": text, "next_offset": next_offset }),
        )));
    }

    pub fn will_refuse(&self, status: StatusCode, reason: &str) {
        self.will(Some((status, json!({ "error": reason }))));
    }

    pub fn will_hang(&self) {
        self.will(None);
    }

    /// The path and the body of each request.
    pub fn asked(&self) -> Vec<(String, Value)> {
        self.asked.lock().unwrap().clone()
    }

    /// The addresses that it opened.
    pub fn opened(&self) -> Vec<String> {
        self.asked().iter().filter_map(|(_, body)| body["url"].as_str().map(str::to_owned)).collect()
    }
}

async fn answer(State(browser): Shared, request: Request) -> (StatusCode, Json<Value>) {
    let path = request.uri().path().to_owned();
    let body = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
    browser.asked.lock().unwrap().push((path, serde_json::from_slice(&body).unwrap()));
    let reply = browser.replies.lock().unwrap().pop_front().expect("nothing left to show");
    match reply {
        Some((status, body)) => (status, Json(body)),
        None => std::future::pending().await,
    }
}
