//! A small internet on this computer, for tests: sites that answer what they are
//! told to, and names that lead where they are told to.
#![allow(dead_code, reason = "each test binary uses a different part")]

use std::{
    collections::{HashMap, VecDeque},
    io,
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
    time::Duration,
};

use astor_browser::{Browser, Engine, Limits, Reach, Searxng, router};
use astor_protocol::web::{Page, ReadRequest};
use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{StatusCode, header::CONTENT_TYPE},
    middleware::map_request,
};
use http_body_util::BodyExt as _;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

/// In these tests, this address stands for the whole internet.
pub const PUBLIC: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// And this one for whatever is on a private network.
pub const PRIVATE: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));

/// Where each name leads, every time that somebody asks. The last answer stays.
#[derive(Default)]
pub struct Names(HashMap<&'static str, Mutex<VecDeque<Vec<IpAddr>>>>);

impl Names {
    /// Any name leads to the internet, except for these.
    pub fn with(names: impl IntoIterator<Item = (&'static str, Vec<Vec<IpAddr>>)>) -> Self {
        Self(names.into_iter().map(|(name, answers)| (name, Mutex::new(answers.into()))).collect())
    }
}

#[async_trait]
impl Reach for Names {
    async fn addresses(&self, name: &str) -> io::Result<Vec<IpAddr>> {
        let Some(answers) = self.0.get(name) else { return Ok(vec![PUBLIC]) };
        let mut answers = answers.lock().unwrap();
        let answer = if answers.len() > 1 { answers.pop_front() } else { answers.front().cloned() };
        answer.ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn allows(&self, address: IpAddr) -> bool {
        address == PUBLIC
    }

    fn allows_port(&self, _: u16) -> bool {
        true
    }
}

/// A site that remembers what it was asked for.
pub struct Site {
    pub port: u16,
    asked: Arc<Mutex<Vec<Asked>>>,
}

#[derive(Clone)]
pub struct Asked {
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl Site {
    pub async fn new(routes: Router) -> Self {
        let asked: Arc<Mutex<Vec<Asked>>> = Arc::default();
        let memory = asked.clone();
        let routes = routes.layer(map_request(move |request: Request| {
            let headers = request.headers().iter().map(|(name, value)| (name.to_string(), text(value.as_bytes())));
            let asked = Asked { path: request.uri().to_string(), headers: headers.collect() };
            memory.lock().unwrap().push(asked);
            async { request }
        }));
        let listener = TcpListener::bind((PUBLIC, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async { axum::serve(listener, routes).await.unwrap() });
        Self { port, asked }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://site.example:{}{path}", self.port)
    }

    pub fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }

    /// What was asked for, without the rules of the site.
    pub fn pages(&self) -> Vec<String> {
        self.asked().into_iter().map(|asked| asked.path).filter(|path| path != "/robots.txt").collect()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Something private on the port of a site, where nobody should ever knock.
pub struct Trap(std::net::TcpListener);

impl Trap {
    pub fn beside(site: &Site) -> Self {
        let listener = std::net::TcpListener::bind((PRIVATE, site.port)).unwrap();
        listener.set_nonblocking(true).unwrap();
        Self(listener)
    }

    pub fn is_untouched(&self) -> bool {
        self.0.accept().is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
    }
}

pub struct Service(Router);

impl Service {
    pub fn new(engine: impl Engine, reach: impl Reach, limits: Limits) -> Self {
        Self(router(Arc::new(Browser::new(Arc::new(engine), Arc::new(reach), limits).unwrap())))
    }

    /// One that only reads.
    pub fn reading(names: Names, limits: Limits) -> Self {
        Self::new(Searxng::new("http://127.0.0.1:9").unwrap(), names, limits)
    }

    /// The answer, or the status and the sentence of a failure.
    pub async fn ask<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T, (u16, String)> {
        let body = Body::from(serde_json::to_vec(body).unwrap());
        let request = Request::post(path).header(CONTENT_TYPE, "application/json").body(body).unwrap();
        let response = self.0.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        if status == StatusCode::OK {
            return Ok(serde_json::from_slice(&body).unwrap());
        }
        let failure: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        Err((status.as_u16(), failure["error"].as_str().map_or_else(|| text(&body), str::to_owned)))
    }

    pub async fn read(&self, url: &str) -> Result<Page, (u16, String)> {
        self.part(url, 0, 100_000).await
    }

    pub async fn part(&self, url: &str, offset: usize, max_chars: usize) -> Result<Page, (u16, String)> {
        self.ask("/v1/read", &ReadRequest { url: url.into(), offset, max_chars }).await
    }
}

/// For the tests of what costs too much, which would be slow with the real ones.
pub fn tight() -> Limits {
    Limits { time: Duration::from_secs(1), bytes: 100_000, redirects: 3 }
}
