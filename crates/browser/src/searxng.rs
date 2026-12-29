//! `SearXNG`, which asks several engines at the same time and needs no key.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use astor_protocol::web::Found;
use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, de::DeserializeOwned};
use tokio::sync::OnceCell;
use url::Url;

use crate::{
    error::{Failure, Kind},
    recent::Recent,
    roster::{Beat, Roster},
    search::Engine,
};

/// More than what its settings give to the slowest engine.
const PATIENCE: Duration = Duration::from_secs(10);
const MAX_QUERY: usize = 400;

/// How many engines are asked at once. Two find nearly as much as five, and leave
/// three for the next search.
const AT_ONCE: usize = 2;
/// With fewer results than these, others are asked too.
const ENOUGH: usize = 4;
/// When this many have answered, what they did not find is not there.
const PLENTY: usize = 3;
/// How many times it asks, at most: the first ones, and then others.
const ROUNDS: usize = 3;

/// Small models search for the same thing again, and so do people who ask twice.
const LASTS: Duration = Duration::from_mins(10);
const ROOM: usize = 2 << 20;

/// Without this, a small model fills the silence with something that it makes up.
const DO_NOT_GUESS: &str = "Tell the user that the web cannot be searched right now, and do not guess the answer.";

pub struct Searxng {
    client: Client,
    url: Url,
    roster: OnceCell<Roster>,
    recent: Recent<Vec<Found>>,
}

/// What it has in its settings.
#[derive(Deserialize)]
struct Config {
    engines: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    name: String,
    enabled: bool,
    #[serde(default)]
    categories: Vec<String>,
}

#[derive(Default, Deserialize)]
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
        let url = Url::parse(address)?.join("/").context("it is not the address of a server")?;
        // It is another container, so a proxy to the internet would not find it.
        let client = Client::builder().no_proxy().timeout(PATIENCE).build()?;
        Ok(Self { client, url, roster: OnceCell::new(), recent: Recent::new(LASTS, ROOM) })
    }

    /// Who there is to ask, which only its settings say.
    async fn roster(&self) -> Result<&Roster, Failure> {
        let read = async || {
            let config: Config = self.get("config", &[]).await?;
            let beat = |categories: &[String]| {
                if categories.iter().any(|category| category == "news") { Beat::News } else { Beat::Web }
            };
            let engines = config.engines.into_iter().filter(|engine| engine.enabled);
            let roster = Roster::new(engines.map(|engine| (engine.name, beat(&engine.categories))));
            if roster.is_empty() { Err(not_working()) } else { Ok(roster) }
        };
        self.roster.get_or_try_init(read).await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T, Failure> {
        let url = self.url.join(path).map_err(|_| not_working())?;
        let request = self.client.get(url).query(query);
        async { request.send().await?.error_for_status()?.json().await }.await.map_err(|error| explain(&error))
    }

    async fn ask(&self, query: &str, language: &str, engines: &[String]) -> Result<Answer, Failure> {
        let engines = engines.join(",");
        self.get("search", &[("q", query), ("format", "json"), ("language", language), ("engines", &engines)]).await
    }
}

#[async_trait]
impl Engine for Searxng {
    async fn search(&self, query: &str, language: Option<&str>) -> Result<Vec<Found>, Failure> {
        let query = plain(query);
        let language = language.filter(|language| is_language(language)).unwrap_or("all");
        let key = format!("{language} {}", query.to_lowercase());
        if let Some(found) = self.recent.get(&key) {
            return Ok(found);
        }
        let roster = self.roster().await?;
        let (mut found, mut asked, mut failed) = (Vec::new(), Vec::new(), HashMap::new());
        let mut news = roster.turn(Beat::News, 1, &[], Instant::now());
        for _ in 0..ROUNDS {
            let web = roster.turn(Beat::Web, AT_ONCE, &asked, Instant::now());
            if web.is_empty() {
                break;
            }
            asked.extend(web.iter().cloned());
            let engines: Vec<_> = web.iter().cloned().chain(news.drain(..)).collect();
            let answer = self.ask(&query, language, &engines).await?;
            let silent: HashMap<_, _> = answer.unresponsive_engines.into_iter().collect();
            roster.note(&engines, &silent, Instant::now());
            failed.extend(silent);
            found.extend(in_order(answer.results));
            let answered = asked.iter().filter(|name| !failed.contains_key(*name)).count();
            if found.len() >= ENOUGH || answered >= PLENTY {
                break;
            }
        }
        if !failed.is_empty() {
            let who: Vec<_> = failed.iter().map(|(name, why)| format!("{name}: {why}")).collect();
            tracing::warn!("some engines did not answer: {}", who.join(", "));
        }
        // One that finds nothing has answered. Without it, there is no telling.
        if found.is_empty() && asked.iter().all(|name| failed.contains_key(name)) {
            let words = format!("No search engine is answering, so do not search again. {DO_NOT_GUESS}");
            return Err(Failure::new(Kind::NoEngine, words));
        }
        if !found.is_empty() {
            let size = found.iter().map(|one| one.title.len() + one.url.len() + one.excerpt.len()).sum();
            self.recent.keep(key, size, found.clone());
        }
        Ok(found)
    }
}

/// They come grouped by the kind of engine, and the score is across all of them.
fn in_order(mut hits: Vec<Hit>) -> impl Iterator<Item = Found> {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.into_iter().map(|hit| Found {
        title: hit.title,
        url: hit.url,
        excerpt: hit.content.unwrap_or_default(),
        published: hit.published,
    })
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
    not_working()
}

fn not_working() -> Failure {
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
