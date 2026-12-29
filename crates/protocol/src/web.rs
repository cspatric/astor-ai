//! What Astor and its browser say to each other. The browser is the only part
//! of Astor that opens addresses chosen by a model.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    pub query: String,
    /// Such as `pt-BR`. Without it, the words of the query decide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResults {
    pub results: Vec<Found>,
    /// What it was looked for with instead, when nobody had written the exact words
    /// of the query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instead: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub title: String,
    pub url: String,
    /// The few lines that a search engine shows of the page.
    pub excerpt: String,
    /// A date such as `2026-12-17`, when it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadRequest {
    pub url: String,
    /// Where to go on from: the `next_offset` of the part before.
    #[serde(default)]
    pub offset: usize,
    pub max_chars: usize,
}

/// One part of a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    /// Where it was in the end, after any redirects.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    /// What a person would read on it, as Markdown.
    pub text: String,
    /// `None` at the end of the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
}
