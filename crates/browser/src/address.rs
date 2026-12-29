//! Addresses as a model gets to see them: short, and once for each page.

use url::Url;

use crate::text::{Words, words};

/// What newsletters, shops, and social networks add to follow people around.
static TRACKERS: Words = Words::new(|| {
    words(
        "_ga _gl cmpid dclid fbclid gad_source gbraid gclid gclsrc igsh igshid mc_cid mc_eid mkt_tok msclkid ocid ref_src
         ref_url spm srsltid ttclid twclid wbraid yclid",
    )
});

/// Leaves out what tracks people, and the place inside of the page, which makes
/// no difference to who reads all of it.
pub fn clean(mut url: Url) -> Url {
    url.set_fragment(None);
    if let Some(query) = url.query() {
        let kept: Vec<_> = query.split('&').filter(|pair| !pair.is_empty() && !is_tracker(pair)).collect();
        let kept = kept.join("&");
        url.set_query((!kept.is_empty()).then_some(&kept));
    }
    url
}

fn is_tracker(pair: &str) -> bool {
    let name = pair.split('=').next().unwrap_or_default().to_ascii_lowercase();
    name.starts_with("utm_") || TRACKERS.contains(&name.as_str())
}

/// With the letters of any language as they are, and not three times as long as
/// `%C3%A3`. It leads to the same place.
pub fn readable(url: &Url) -> String {
    let mut text = String::new();
    let mut rest = url.as_str();
    while let Some(at) = rest.find('%') {
        text.push_str(&rest[..at]);
        // A letter outside of ASCII takes from two to four bytes.
        let letter = (2..=4).find_map(|bytes| Some((letter(rest.get(at..at + bytes * 3)?)?, bytes * 3)));
        let (written, length) = letter.unwrap_or(('%', 1));
        text.push(written);
        rest = &rest[at + length..];
    }
    text + rest
}

fn letter(escaped: &str) -> Option<char> {
    let bytes: Option<Vec<u8>> =
        escaped.split('%').skip(1).map(|hex| u8::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 2)).collect();
    let text = String::from_utf8(bytes?).ok()?;
    let mut letters = text.chars();
    letters.next().filter(|letter| letter.is_alphanumeric() && !letter.is_ascii() && letters.next().is_none())
}

/// GitHub shows a file with a script, and keeps it as it is somewhere else.
pub fn of_the_file(url: &Url) -> Option<Url> {
    let path = url.path().strip_prefix('/').filter(|_| url.host_str() == Some("github.com"))?;
    let (owner, rest) = path.split_once('/')?;
    let (repository, rest) = rest.split_once('/')?;
    let file = rest.strip_prefix("blob/")?;
    format!("https://raw.githubusercontent.com/{owner}/{repository}/{file}").parse().ok()
}

/// The same for the addresses that nearly always lead to the same page.
pub fn key(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let port = url.port().map_or_default(|port| format!(":{port}"));
    let query = url.query().map_or_default(|query| format!("?{query}"));
    format!("{}{port}{}{query}", host.strip_prefix("www.").unwrap_or(host), url.path().trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_tracks_people_is_left_out() {
        for (given, expected) in [
            ("https://a.example/x?utm_source=n&id=7&fbclid=1#top", "https://a.example/x?id=7"),
            ("https://a.example/x?UTM_Medium=mail&gclid=1", "https://a.example/x"),
            (
                "https://a.example/busca?q=a%C3%A7%C3%A3o+r%C3%A1pida&p=2",
                "https://a.example/busca?q=a%C3%A7%C3%A3o+r%C3%A1pida&p=2",
            ),
            ("https://a.example/x?reference=1", "https://a.example/x?reference=1"),
        ] {
            assert_eq!(clean(given.parse().unwrap()).as_str(), expected);
        }
    }

    #[test]
    fn letters_are_written_as_they_are() {
        for (given, expected) in [
            (
                "https://pt.wikipedia.org/wiki/Quarteto_Fant%C3%A1stico",
                "https://pt.wikipedia.org/wiki/Quarteto_Fantástico",
            ),
            ("https://ja.wikipedia.org/wiki/%E3%83%89", "https://ja.wikipedia.org/wiki/ド"),
            ("https://a.example/100%25%20a%2Fb?x=%28", "https://a.example/100%25%20a%2Fb?x=%28"),
            ("https://a.example/%C3%/%C3%A1%zz%E2%80%8B%", "https://a.example/%C3%/á%zz%E2%80%8B%"),
        ] {
            let url: Url = given.parse().unwrap();
            assert_eq!(readable(&url), expected);
            assert_eq!(readable(&url).parse::<Url>().unwrap(), url);
        }
    }

    #[test]
    fn a_file_on_github_is_read_as_it_is() {
        for (given, expected) in [
            ("https://github.com/a/b/blob/main/src/x.rs", Some("https://raw.githubusercontent.com/a/b/main/src/x.rs")),
            ("https://github.com/a/b", None),
            ("https://github.com/a/b/issues/1", None),
            ("https://a.example/a/b/blob/main/x.rs", None),
        ] {
            assert_eq!(of_the_file(&given.parse().unwrap()).as_ref().map(Url::as_str), expected);
        }
    }

    #[test]
    fn one_page_has_one_key() {
        let same = ["https://www.a.example/x/", "http://a.example/x", "https://a.example/x#part"];
        for given in same {
            assert_eq!(key(&given.parse().unwrap()), "a.example/x", "{given}");
        }
        for other in
            ["https://a.example/X", "https://a.example/x?p=2", "https://a.example:8443/x", "https://b.example/x"]
        {
            assert_ne!(key(&other.parse().unwrap()), "a.example/x", "{other}");
        }
    }
}
