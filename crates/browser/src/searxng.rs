//! `SearXNG`, which asks several engines at the same time and needs no key.

use std::time::Duration;

use anyhow::Context as _;
use astor_protocol::web::Found;
use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;
use url::Url;

use crate::{
    error::{Failure, Kind},
    search::Engine,
};

/// More than what its settings give to the slowest engine.
const PATIENCE: Duration = Duration::from_secs(10);
const MAX_QUERY: usize = 400;
/// Without this, a small model fills the silence with something that it makes up.
const DO_NOT_GUESS: &str = "Tell the user that the web cannot be searched right now, and do not guess the answer.";

pub struct Searxng {
    client: Client,
    url: Url,
}

#[derive(Deserialize)]
struct Answer {
    results: Vec<Hit>,
    /// The name of each engine that failed, and why.
    #[serde(default)]
    unresponsive_engines: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct Hit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default, rename = "publishedDate")]
    published: Option<String>,
    #[serde(default)]
    score: f64,
}

impl Searxng {
    pub fn new(address: &str) -> anyhow::Result<Self> {
        let url = Url::parse(address)?.join("search").context("it is not the address of a server")?;
        // It is another container, so a proxy to the internet would not find it.
        Ok(Self { client: Client::builder().no_proxy().timeout(PATIENCE).build()?, url })
    }
}

#[async_trait]
impl Engine for Searxng {
    async fn search(&self, query: &str, language: Option<&str>) -> Result<Vec<Found>, Failure> {
        let query = plain(query);
        let language = language.filter(|language| is_language(language)).unwrap_or("all");
        let request =
            self.client.get(self.url.clone()).query(&[("q", &*query), ("format", "json"), ("language", language)]);
        let answer: Answer =
            async { request.send().await?.error_for_status()?.json().await }.await.map_err(|error| explain(&error))?;

        if answer.results.is_empty() && !answer.unresponsive_engines.is_empty() {
            let who: Vec<_> = answer.unresponsive_engines.iter().map(|(name, why)| format!("{name}: {why}")).collect();
            tracing::warn!("no engine answered: {}", who.join(", "));
            let words = format!("No search engine is answering ({}). {DO_NOT_GUESS}", who.join(", "));
            return Err(Failure::new(Kind::NoEngine, words));
        }
        let mut hits = answer.results;
        // They come grouped by the kind of engine, and the score is across all of them.
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        let found = |hit: Hit| Found {
            title: hit.title,
            url: hit.url,
            excerpt: hit.content.unwrap_or_default(),
            published: hit.published,
        };
        Ok(hits.into_iter().map(found).collect())
    }
}

/// `SearXNG` takes words such as `!name` and `:pt` for orders to itself, and one
/// of them sends whoever asks to another site.
fn plain(query: &str) -> String {
    let words =
        query.split_whitespace().map(|word| word.trim_start_matches(['!', ':', '<'])).filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join(" ").chars().take(MAX_QUERY).collect()
}

/// As in `pt` and `pt-BR`. With anything else, it refuses to search.
fn is_language(tag: &str) -> bool {
    let (language, region) = tag.split_once('-').unwrap_or((tag, "XX"));
    let letters = |text: &str| text.len() == 2 && text.bytes().all(|byte| byte.is_ascii_alphabetic());
    letters(language) && letters(region)
}

fn explain(error: &reqwest::Error) -> Failure {
    tracing::warn!("SearXNG failed: {error:#}");
    if error.is_timeout() {
        return Failure::new(Kind::TooSlow, format!("The search took too long. Try again, or: {DO_NOT_GUESS}"));
    }
    Failure::new(Kind::NoEngine, format!("The search engine of this computer is not working. {DO_NOT_GUESS}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_gives_no_orders() {
        for (query, expected) in [
            ("css !important", "css important"),
            ("!!g secret", "g secret"),
            (":pt <3 cats", "pt 3 cats"),
            ("  c++ std::vec  a:b ", "c++ std::vec a:b"),
            ("site:g1.globo.com \"chuva forte\" -futebol", "site:g1.globo.com \"chuva forte\" -futebol"),
        ] {
            assert_eq!(plain(query), expected);
        }
        assert_eq!(plain(&"é".repeat(1000)).chars().count(), MAX_QUERY);
    }

    #[test]
    fn only_known_forms_of_a_language_are_sent() {
        for (tag, expected) in
            [("pt", true), ("pt-BR", true), ("por", false), ("pt_BR", false), ("", false), ("zh-Hans", false)]
        {
            assert_eq!(is_language(tag), expected, "{tag}");
        }
    }
}
