//! Addresses of pages. One that the model makes up can carry something out of
//! this computer, and a page that it read may have asked it to. So it opens
//! freely only what somebody else wrote in the conversation, which is found here.

use std::sync::LazyLock;

use percent_encoding::percent_decode_str;
use regex::Regex;
use url::Url;

use crate::domain::{
    message::{Block, Message},
    prompt::Role,
};

/// In bytes. What is longer carries more than an address has to.
const LONGEST: usize = 2000;

/// Reads an address as people write it, with or without `https://`. `None` for
/// what is not a page of the internet.
pub fn parse(text: &str) -> Option<Url> {
    let text = Some(text.trim()).filter(|text| text.len() <= LONGEST)?;
    let has_scheme = text.split_once("://").is_some_and(|(scheme, _)| scheme.chars().all(char::is_alphanumeric));
    let url = if has_scheme { Url::parse(text) } else { Url::parse(&format!("https://{text}")) };
    let mut url = url.ok()?;
    let is_page = ["http", "https"].contains(&url.scheme()) && url.host_str().is_some_and(|host| host.contains('.'));
    // A name before the host is how one site is made to look like another.
    let is_plain = url.username().is_empty() && url.password().is_none();
    url.set_fragment(None);
    (is_page && is_plain).then_some(url)
}

/// The page that the model asks for, if its address was given in this thread by
/// the user, by a search, or by a page that was read. It comes as it was given,
/// so that how the model writes it cannot say anything either.
pub fn given(thread: &[Message], asked: &Url) -> Option<Url> {
    let wanted = identity(asked);
    let mut same = written_by_others(thread).flat_map(addresses).filter(|url| identity(url) == wanted).peekable();
    let first = same.peek().cloned();
    same.find(|url| url == asked).or(first)
}

/// Whether two addresses are only two ways to write the same one.
pub fn same_page(one: &Url, other: &Url) -> bool {
    identity(one) == identity(other)
}

/// What commands print and files say does not count: the model may have written
/// it. Results from the internet are the ones that have sources.
fn written_by_others(thread: &[Message]) -> impl Iterator<Item = &str> {
    let blocks = thread.iter().flat_map(|message| message.content.iter().map(move |block| (message.role, block)));
    blocks.filter_map(|(role, block)| match block {
        Block::Text { text } | Block::Attachment { text, .. } if role == Role::User => Some(text.as_str()),
        Block::ToolResult { content, details, .. } if !details.sources.is_empty() => Some(content),
        _ => None,
    })
}

/// What tells a page from the others, however its address is written.
fn identity(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    let host = host.strip_prefix("www.").filter(|rest| rest.contains('.')).unwrap_or(host);
    let port = url.port().map_or_default(|port| format!(":{port}"));
    let query = url.query().filter(|query| !query.is_empty()).map_or_default(|query| format!("?{query}"));
    let address = format!("{host}{port}{}{query}", url.path().trim_end_matches('/'));
    percent_decode_str(&address).decode_utf8_lossy().into_owned()
}

/// Every address in a text, in all the ways to read where it ends.
fn addresses(text: &str) -> impl Iterator<Item = Url> {
    static START: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)https?://|(?:[\p{L}\p{N}-]+\.)+\p{L}{2,}").expect("valid pattern"));
    let starts = START.find_iter(text).filter(|found| {
        // Neither a file in a folder nor somebody's e-mail.
        found.as_str().ends_with("://") || !text[..found.start()].ends_with(['/', '@'])
    });
    starts.flat_map(|found| endings(&text[found.start()..])).filter_map(parse)
}

/// A bracket or a full stop may belong to the address that it follows or to the
/// sentence around it, and there is no telling which.
fn endings(text: &str) -> impl Iterator<Item = &str> {
    // An honest text needs no more, and a page could make this take for ever.
    const MOST: usize = 8;
    let text = &text[..text.floor_char_boundary(LONGEST)];
    let end = text.find(|c: char| c.is_whitespace() || c.is_control() || "<>\"`".contains(c)).unwrap_or(text.len());
    let whole = &text[..end];
    let bare = whole.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '/').len();
    let closed = whole.match_indices([',', ';', '\'', ')', ']', '}', '|']).map(|(at, _)| at);
    let trailing = (bare..whole.len()).filter(|at| whole.is_char_boundary(*at));
    closed.take(MOST).chain(trailing.take(MOST)).chain([whole.len()]).map(|at| &whole[..at])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        message::{ResultDetails, Source},
        thread::tests::{message, text},
    };

    fn typed(words: &str) -> Vec<Message> {
        vec![message(Role::User, vec![text(words)])]
    }

    /// What would be opened without asking.
    fn opened(thread: &[Message], asked: &str) -> Option<String> {
        given(thread, &parse(asked)?).map(String::from)
    }

    #[test]
    fn an_address_counts_however_it_is_typed() {
        for words in [
            "https://example.com/a",
            "HTTPS://EXAMPLE.COM/a!",
            "what does example.com/a say?",
            "read www.example.com/a, please",
            "(as in https://example.com/a).",
            "[this](https://example.com/a)[that](https://example.com/b)",
            "[https://example.com/a](https://example.com/b)",
            "<https://example.com/a>",
            "**https://example.com/a**",
            "\u{201c}https://example.com/a\u{201d}",
            r#"{"url":"https://example.com/a","id":1}"#,
            "1,https://example.com/a,2",
            "https://archive.example/2026/https://example.com/a",
        ] {
            assert!(opened(&typed(words), "https://example.com/a").is_some(), "{words}");
        }
        for words in ["mail joe@example.com", "see src/example.com", "example", "example.c"] {
            assert_eq!(opened(&typed(words), "https://example.com"), None, "{words}");
        }
    }

    #[test]
    fn a_page_is_opened_as_it_was_given() {
        for (given, asked) in [
            ("http://example.com/a", "https://example.com/a"),
            ("https://example.com/a/", "example.com/a"),
            ("https://www.example.com/a", "https://example.com/a"),
            ("https://example.com/a", "http://WWW.Example.com.:80/a/?#part"),
            ("https://example.com/S%C3%A3o_Paulo", "https://example.com/S\u{e3}o_Paulo"),
            ("https://example.com/s%c3%a3o", "https://example.com/s%C3%A3o"),
            ("https://example.com/Doom_(film)", "https://example.com/Doom_%28film%29"),
            ("https://example.com/?q=a%20b", "https://example.com?q=a b"),
            ("https://example.com/Apple_Inc.", "https://example.com/Apple_Inc."),
        ] {
            assert_eq!(opened(&typed(given), asked).as_deref(), Some(given), "{asked}");
        }
        let both = typed("http://example.com/a and https://example.com/a");
        assert_eq!(opened(&both, "https://example.com/a").as_deref(), Some("https://example.com/a"));
    }

    #[test]
    fn a_known_site_is_not_a_known_page() {
        let thread = typed("Compare https://example.com/a?id=1 with https://example.com/docs/ and shop.example.com.");
        for asked in [
            "https://example.com",
            "https://example.com/a",
            "https://example.com/a?id=2",
            "https://example.com/a?id=1&key=hunter2",
            "https://example.com/docs/hunter2",
            "https://example.com/docs?hunter2",
            "https://example.com/DOCS",
            "https://example.com:8443/docs",
            "https://hunter2.example.com/docs",
            "https://example.com.evil.example/docs",
            "https://evil.example/https://example.com/docs",
            "https://ex\u{430}mple.com/docs",
        ] {
            assert_eq!(opened(&thread, asked), None, "{asked}");
        }
    }

    #[test]
    fn only_what_others_wrote_counts() {
        const ADDRESS: &str = "https://example.com/a";
        let result = |sources| {
            let details = ResultDetails { sources, ..ResultDetails::default() };
            Block::ToolResult { tool_use_id: "1".into(), content: ADDRESS.into(), is_error: false, details }
        };
        let page = Source { url: "https://example.com".into(), title: "Example".into() };
        let counts = |role, block| opened(&[message(role, vec![block])], ADDRESS).is_some();
        assert!(counts(Role::User, Block::Attachment { name: "a.md".into(), text: ADDRESS.into() }));
        assert!(counts(Role::User, result(vec![page])));
        assert!(!counts(Role::User, result(Vec::new())), "a command may have printed it");
        assert!(!counts(Role::User, Block::Review { changes: ADDRESS.into() }));
        assert!(!counts(Role::Assistant, text(ADDRESS)));
    }

    #[test]
    fn a_page_cannot_make_the_search_take_for_ever() {
        let page = format!("{}{} ", "https://a.example,".repeat(60), ".".repeat(900)).repeat(10);
        let started = std::time::Instant::now();
        assert_eq!(opened(&typed(&page), "https://example.com"), None);
        assert!(started.elapsed().as_secs() < 2, "it took {:?}", started.elapsed());
    }

    #[test]
    fn some_things_only_look_like_the_address_of_a_page() {
        for text in [
            "",
            "https://",
            "the new film",
            "doomsday",
            "localhost:3000",
            "file:///etc/passwd",
            "ftp://example.com/a",
            "javascript:alert(1)",
            "data:text/html,hi",
            "mailto:joe@example.com",
            "https://example.com@evil.example/",
            "https://joe:hunter2@example.com/",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        assert_eq!(parse(&format!("https://example.com/{}", "hunter2".repeat(300))), None);
        assert_eq!(parse(" example.com/a#b ").map(String::from).as_deref(), Some("https://example.com/a"));
        assert_eq!(parse("https://example.com\\@evil.example/").unwrap().host_str(), Some("example.com"));
    }
}
