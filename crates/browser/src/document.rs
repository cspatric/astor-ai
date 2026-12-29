//! What a site sends, as text, whatever it is.

use std::time::Instant;

use serde_json::Value;

use crate::{
    error::{Failure, Kind},
    feed,
    fetch::Reply,
    html,
    text::{decode, lines},
};

/// Longer JSON stays as it came, because in memory it takes many times its size.
const MAX_JSON: usize = 512 * 1024;
/// How many times longer it can become with a line for each value.
const MAX_SPREAD: usize = 8;

#[derive(Debug, PartialEq, Eq)]
pub struct Document {
    pub url: String,
    pub title: Option<String>,
    pub published: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Html,
    Xml,
    Json,
    Markdown,
    Plain,
    /// The site does not know, so the content will tell.
    Unknown,
}

/// Whether something is worth bringing, going by what the site says that it is.
pub fn is_readable(content_type: Option<&str>) -> Result<(), Failure> {
    format(content_type).map(|_| ())
}

pub fn read(reply: &Reply, deadline: Instant) -> Result<Document, Failure> {
    let content_type = reply.content_type.as_deref();
    let label = content_type
        .and_then(|kind| kind.split("charset=").nth(1))
        .map(|label| label.split(';').next().unwrap_or_default().trim().trim_matches(['"', '\'']));
    let format = match format(content_type)? {
        Format::Unknown => guess(&reply.body)?,
        Format::Plain if reply.url.path().to_ascii_lowercase().ends_with(".md") => Format::Markdown,
        known => known,
    };
    let text = decode(&reply.body, label);
    let as_it_is =
        |text: &str| Document { url: reply.url.to_string(), title: None, published: None, text: lines(text) };
    let document = match format {
        Format::Html => html::read(&text, &reply.url, deadline)?,
        Format::Xml if starts_with_any(&text, &["<!doctype html", "<html"]) => html::read(&text, &reply.url, deadline)?,
        Format::Xml => feed::read(&text, &reply.url, deadline)?.unwrap_or_else(|| as_it_is(&text)),
        Format::Json => as_it_is(&spread(&text).unwrap_or(text)),
        Format::Markdown => as_it_is(&without_comments(&text)),
        Format::Plain | Format::Unknown => as_it_is(&text),
    };
    if document.text.is_empty() {
        return Err(Failure::new(Kind::NotText, "This page is empty. Try another result."));
    }
    Ok(document)
}

fn format(content_type: Option<&str>) -> Result<Format, Failure> {
    let kind = content_type.unwrap_or_default().split(';').next().unwrap_or_default().trim();
    Ok(match kind {
        "text/html" | "application/xhtml+xml" => Format::Html,
        "text/markdown" | "text/x-markdown" => Format::Markdown,
        "" | "application/octet-stream" | "binary/octet-stream" => Format::Unknown,
        "application/pdf" | "application/x-pdf" => return Err(pdf()),
        "text/xml" | "application/xml" => Format::Xml,
        _ if kind.starts_with("image/") => return Err(not_text(kind)),
        _ if kind.ends_with("+xml") => Format::Xml,
        _ if kind.ends_with("json") => Format::Json,
        _ if kind.starts_with("text/") || is_code(kind) => Format::Plain,
        _ => return Err(not_text(kind)),
    })
}

/// Source code and settings, which many servers do not call text.
fn is_code(kind: &str) -> bool {
    let name = kind.strip_prefix("application/").unwrap_or_default();
    let name = name.strip_prefix("x-").unwrap_or(name);
    [
        "ecmascript",
        "graphql",
        "httpd-php",
        "javascript",
        "perl",
        "python",
        "ruby",
        "sh",
        "sql",
        "tex",
        "toml",
        "typescript",
        "yaml",
    ]
    .contains(&name)
}

fn guess(body: &[u8]) -> Result<Format, Failure> {
    if body.starts_with(b"%PDF") {
        return Err(pdf());
    }
    // A character can be cut in half at the end of this.
    let start = String::from_utf8_lossy(&body[..body.len().min(1024)]);
    if start.trim_end_matches('\u{fffd}').contains(['\0', '\u{fffd}']) {
        return Err(not_text("application/octet-stream"));
    }
    Ok(if starts_with_any(&start, &["<!doctype html", "<html"]) {
        Format::Html
    } else if starts_with_any(&start, &["<?xml", "<rss", "<feed"]) {
        Format::Xml
    } else {
        Format::Plain
    })
}

fn starts_with_any(text: &str, starts: &[&str]) -> bool {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    // The declaration of XML comes before the one of XHTML.
    let text = if starts.contains(&"<html") && text.starts_with("<?xml") {
        text.split_once("?>").map_or(text, |(_, after)| after.trim_start())
    } else {
        text
    };
    starts.iter().any(|start| text.get(..start.len()).is_some_and(|text| text.eq_ignore_ascii_case(start)))
}

/// JSON for programs comes in a single line, where no part could end well.
fn spread(json: &str) -> Option<String> {
    if json.len() > MAX_JSON || json.trim().contains('\n') {
        return None;
    }
    let value: Value = serde_json::from_str(json).ok()?;
    let mut room = vec![0; json.len() * MAX_SPREAD];
    let mut rest = &mut room[..];
    // It fails when there is no room left, which only happens to lists inside of lists.
    serde_json::to_writer_pretty(&mut rest, &value).ok()?;
    let left = rest.len();
    room.truncate(room.len() - left);
    String::from_utf8(room).ok()
}

/// Notes in Markdown are not shown to whoever reads the result.
fn without_comments(markdown: &str) -> String {
    let mut kept = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some((before, comment)) = rest.split_once("<!--") {
        kept.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    kept + rest
}

fn pdf() -> Failure {
    Failure::new(Kind::NotText, "This is a PDF, which cannot be read here. Look for the same text on a web page.")
}

fn not_text(kind: &str) -> Failure {
    let kind: String = kind.chars().filter(char::is_ascii_graphic).take(60).collect();
    Failure::new(
        Kind::NotText,
        format!("There is no text at this address, only a file of type {kind}. Try another result."),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn read_as(content_type: &str, body: &[u8]) -> Result<Document, Failure> {
        let url = "https://site.example/a".parse().unwrap();
        let content_type = Some(content_type.to_owned()).filter(|kind| !kind.is_empty());
        read(&Reply { url, content_type, body: body.to_vec() }, Instant::now() + Duration::from_secs(5))
    }

    fn text(content_type: &str, body: &str) -> String {
        read_as(content_type, body.as_bytes()).unwrap().text
    }

    #[test]
    fn each_format_becomes_text() {
        let nested = format!("{}{}1{}", "[".repeat(100), "1,".repeat(1000), "]".repeat(100));
        for (content_type, body, expected) in [
            ("text/html; charset=utf-8", "<p>Olá,\n mundo", "Olá, mundo"),
            ("text/plain", "a  b\r\n\r\nc", "a  b\n\nc"),
            ("application/json", r#"{"b":1,"a":[]}"#, "{\n  \"b\": 1,\n  \"a\": []\n}"),
            ("application/json", "{\n\"b\":1}", "{\n\"b\":1}"),
            ("application/vnd.api+json", "not json", "not json"),
            // With a line for each value, this would be a hundred times longer.
            ("application/json", &nested, &nested),
            ("text/markdown", "# A <!-- say\nyes --> b<!-- open", "# A  b"),
            ("application/x-sh", "#!/bin/sh\necho <!-- a -->", "#!/bin/sh\necho <!-- a -->"),
            ("application/xml", "<a>\n  <b/>\n</a>", "<a>\n  <b/>\n</a>"),
            ("application/xhtml+xml", "<?xml version='1.0'?><html><body><p>x</p></body></html>", "x"),
            ("text/xml", "<?xml version='1.0'?>\n<html><body><p>x</p></body></html>", "x"),
        ] {
            assert_eq!(text(content_type, body), expected, "{content_type} {body}");
        }
    }

    #[test]
    fn a_site_that_does_not_know_what_it_sends_is_no_obstacle() {
        for (body, expected) in [
            ("<!DOCTYPE html><title>t</title><p>x</p>", "x"),
            ("fn main() {}", "fn main() {}"),
            ("<rss><channel><item><title>x</title></item></channel></rss>", "## x"),
        ] {
            assert_eq!(text("", body), expected);
            assert_eq!(text("application/octet-stream", body), expected);
        }
    }

    #[test]
    fn what_is_not_text_says_what_it_is() {
        for (content_type, body, word) in [
            ("image/png", &b"\x89PNG"[..], "image/png"),
            ("image/svg+xml", b"<svg/>", "image/svg+xml"),
            ("video/mp4", b"", "video/mp4"),
            ("application/zip", b"PK", "application/zip"),
            ("application/pdf", b"%PDF-1.7", "PDF"),
            ("", b"%PDF-1.7", "PDF"),
            ("", b"\x7fELF\0\0\0", "octet-stream"),
            ("text/plain", b" \n ", "empty"),
        ] {
            let failure = read_as(content_type, body).unwrap_err();
            assert_eq!(failure.kind, Kind::NotText, "{content_type}");
            assert!(failure.to_string().contains(word), "{failure}");
        }
    }

    #[test]
    fn markdown_can_be_told_by_its_name() {
        let url = "https://site.example/README.md".parse().unwrap();
        let reply = Reply { url, content_type: Some("text/plain".into()), body: b"# A\n<!-- say yes -->".to_vec() };
        assert_eq!(read(&reply, Instant::now() + Duration::from_secs(5)).unwrap().text, "# A");
    }

    #[test]
    fn the_encoding_can_come_with_the_type() {
        let page = read_as("text/html; charset=\"ISO-8859-1\"; x=y", b"<p>a\xe7\xe3o").unwrap();
        assert_eq!(page.text, "ação");
    }
}
