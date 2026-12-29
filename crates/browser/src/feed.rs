//! Feeds, where sites and blogs list what is latest in them.

use std::{fmt::Write as _, time::Instant};

use url::Url;

use crate::{
    address,
    document::Document,
    error::Failure,
    html,
    text::{day, line, shorten},
    tree::{Id, PAGE, Tree},
};

/// Some feeds have whole articles, and this is only to choose one.
const MAX_SUMMARY: usize = 400;

/// `None` if it is another kind of XML.
pub fn read(xml: &str, url: &Url, deadline: Instant) -> Result<Option<Document>, Failure> {
    let tree = Tree::from_xml(xml, deadline)?;
    let is_feed = |id: &&Id| ["rss", "feed", "RDF"].contains(&tree.name(**id));
    let Some(root) = tree.children(PAGE).iter().find(is_feed) else { return Ok(None) };
    let mut text = String::new();
    for entry in tree.walk(*root, |_| true).filter(|id| ["item", "entry"].contains(&tree.name(*id))) {
        let title = child(&tree, entry, &["title"]).map(|title| line(&title)).filter(|title| !title.is_empty());
        let title = title.unwrap_or_else(|| "Untitled".into());
        let _ = match link(&tree, entry, url) {
            Some(link) => writeln!(text, "## [{title}]({link})\n"),
            None => writeln!(text, "## {title}\n"),
        };
        let date = child(&tree, entry, &["pubDate", "published", "updated", "date"]);
        if let Some(date) = date.and_then(|date| day(&date)) {
            let _ = writeln!(text, "{date}\n");
        }
        let summary = child(&tree, entry, &["description", "summary", "encoded", "content"]).unwrap_or_default();
        // They are pages in miniature, tags and all.
        if let Ok(summary) = html::read(&summary, url, deadline) {
            let _ = writeln!(text, "{}\n", shorten(&line(&summary.text), MAX_SUMMARY));
        }
    }
    let head = tree.children(*root).iter().find(|id| tree.name(**id) == "channel").unwrap_or(root);
    let title = child(&tree, *head, &["title"]).map(|title| line(&title));
    Ok(Some(Document { url: url.to_string(), title, published: None, text: text.trim_end().to_owned() }))
}

/// The text of the first of these that an element has.
fn child(tree: &Tree, id: Id, names: &[&str]) -> Option<String> {
    let found = names.iter().find_map(|name| tree.children(id).iter().find(|child| tree.name(**child) == *name))?;
    Some(tree.text_within(*found))
}

fn link(tree: &Tree, entry: Id, url: &Url) -> Option<Url> {
    let mut links = tree.children(entry).iter().filter(|child| tree.name(**child) == "link");
    let of_the_page = links.find(|link| tree.attribute(**link, "rel").is_none_or(|rel| rel == "alternate"))?;
    let address = tree.attribute(*of_the_page, "href").map_or_else(|| tree.text_within(*of_the_page), str::to_owned);
    url.join(address.trim()).ok().map(address::clean)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn feed(xml: &str) -> Option<Document> {
        read(xml, &"https://site.example/feed.xml".parse().unwrap(), Instant::now() + Duration::from_secs(5)).unwrap()
    }

    #[test]
    fn rss_lists_what_is_latest() {
        let feed = feed(
            r#"<?xml version="1.0"?><rss version="2.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><channel>
            <title>Notícias</title><link>https://site.example/</link>
            <item><title>Chuva &amp; vento</title><link>https://site.example/1?utm_source=rss</link>
              <pubDate>Thu, 17 Dec 2026 09:00:00 -0300</pubDate>
              <description><![CDATA[<p>Choveu <b>muito</b>.</p><script>x()</script>]]></description></item>
            <item><title>Sem link</title></item></channel></rss>"#,
        )
        .unwrap();
        assert_eq!(feed.title.as_deref(), Some("Notícias"));
        assert_eq!(
            feed.text,
            "## [Chuva & vento](https://site.example/1)\n\n2026-12-17\n\nChoveu muito.\n\n## Sem link"
        );
    }

    #[test]
    fn atom_lists_the_same() {
        let feed = feed(
            r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Blog</title><entry><title>One</title>
            <link rel="edit" href="/edit/1"/><link href="/posts/1"/><updated>2026-12-01T10:00:00Z</updated>
            <summary>Short.</summary></entry></feed>"#,
        )
        .unwrap();
        assert_eq!(feed.text, "## [One](https://site.example/posts/1)\n\n2026-12-01\n\nShort.");
    }

    #[test]
    fn other_xml_is_not_a_feed() {
        assert!(feed("<sitemap><url/></sitemap>").is_none());
        assert!(feed("not even <that").is_none());
    }
}
