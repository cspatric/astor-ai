use std::collections::HashMap;

use astor_protocol::web::Found;
use async_trait::async_trait;
use url::Url;

use crate::{
    address,
    error::Failure,
    text::{day, line, shorten},
};

const MAX_TITLE: usize = 160;
/// Enough to choose what to read, which is what results are for.
const MAX_EXCERPT: usize = 320;

/// Somebody who knows where things are on the web.
#[async_trait]
pub trait Engine: Send + Sync + 'static {
    /// What there is about something, the most relevant first. Nothing at all is
    /// an answer too, so it is only for when everybody has answered.
    async fn search(&self, query: &str, language: Option<&str>) -> Result<Vec<Found>, Failure>;
}

/// Leaves each page once, with an address that can be opened and few words.
pub fn tidy(found: Vec<Found>, limit: usize) -> Vec<Found> {
    let mut places = HashMap::new();
    let mut kept: Vec<Found> = Vec::new();
    for one in found {
        let Some(url) = page(&one.url) else { continue };
        let excerpt = line(&one.excerpt);
        let excerpt = shorten(&excerpt, MAX_EXCERPT).into_owned();
        let published = one.published.as_deref().and_then(day).map(|day| day.to_string());
        let place = *places.entry(address::key(&url)).or_insert(kept.len());
        if let Some(same) = kept.get_mut(place) {
            same.published = same.published.take().or(published);
            if same.excerpt.is_empty() {
                same.excerpt = excerpt;
            }
            continue;
        }
        let title = shorten(&line(&one.title), MAX_TITLE).into_owned();
        let title = if title.is_empty() { url.host_str().unwrap_or_default().to_owned() } else { title };
        kept.push(Found { title, url: url.into(), excerpt, published });
    }
    kept.truncate(limit);
    kept
}

fn page(address: &str) -> Option<Url> {
    let url: Url = address.parse().ok()?;
    let is_page = ["http", "https"].contains(&url.scheme()) && url.host_str().is_some_and(|host| host.contains('.'));
    is_page.then(|| address::clean(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(url: &str, excerpt: &str, published: Option<&str>) -> Found {
        Found { title: "T".into(), url: url.into(), excerpt: excerpt.into(), published: published.map(Into::into) }
    }

    #[test]
    fn the_same_page_is_listed_once_with_all_that_is_known() {
        let results = tidy(
            vec![
                found("https://www.a.example/x/?utm_source=s", "", None),
                found("https://b.example/", "B.", None),
                found("http://a.example/x", "About  x.", Some("2026-12-17T10:00:00")),
            ],
            10,
        );
        assert_eq!(
            results,
            [
                found("https://www.a.example/x/", "About x.", Some("2026-12-17")),
                found("https://b.example/", "B.", None),
            ]
        );
    }

    #[test]
    fn what_cannot_be_opened_is_left_out() {
        for address in ["", "/url?q=x", "http:///url?q=x", "ftp://a.example/", "javascript:alert(1)", "http://router/"]
        {
            assert_eq!(tidy(vec![found(address, "", None)], 10), [], "{address}");
        }
    }

    #[test]
    fn there_are_as_many_as_asked_for_and_with_few_words() {
        let many =
            (0..30).map(|n| found(&format!("https://a.example/{n}"), &"Uma frase. ".repeat(100), None)).collect();
        let results = tidy(many, 5);
        assert_eq!(results.len(), 5);
        assert!(results[0].excerpt.chars().count() <= MAX_EXCERPT && results[0].excerpt.ends_with("frase."));
    }

    #[test]
    fn a_result_without_a_title_has_the_name_of_its_site() {
        let nameless = Found { title: " \u{200b} ".into(), ..found("https://a.example/x", "", Some("soon")) };
        let results = tidy(vec![nameless], 5);
        assert_eq!((results[0].title.as_str(), &results[0].published), ("a.example", &None));
    }
}
