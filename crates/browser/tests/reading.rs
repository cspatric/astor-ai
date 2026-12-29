//! Pages, as whoever asks for them gets them, from sites of all kinds.

mod support;

use std::{
    convert::Infallible,
    io::Write as _,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use astor_browser::Limits;
use axum::{
    Router,
    body::Body,
    extract::{Path, RawQuery},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
};
use flate2::{Compression, write::GzEncoder};
use futures_util::{
    future::join_all,
    stream::{self, StreamExt as _},
};
use support::{Names, PRIVATE, PUBLIC, Service, Site, Trap, tight};
use tokio::time::sleep;

fn service() -> Service {
    Service::reading(Names::default(), Limits::default())
}

/// A site without rules, where every address has the same page.
async fn site_of(page: impl IntoResponse + Clone + Send + Sync + 'static) -> Site {
    let everywhere = get(async move || page.clone());
    Site::new(Router::new().route("/robots.txt", get(StatusCode::NOT_FOUND)).fallback_service(everywhere)).await
}

fn typed(content_type: &'static str, body: impl Into<Vec<u8>>) -> impl IntoResponse + Clone {
    ([(header::CONTENT_TYPE, content_type)], body.into())
}

/// A page that never ends, with a pause before each piece.
fn endless(piece: &str, pause: Duration) -> Response {
    let pieces = stream::repeat(piece.to_owned()).then(move |piece| async move {
        sleep(pause).await;
        Ok::<_, Infallible>(piece)
    });
    ([(header::CONTENT_TYPE, "text/html")], Body::from_stream(pieces)).into_response()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn whole_pages_come_out_as_a_person_would_read_them() {
    for (html, expected, title, published) in [
        (
            include_str!("pages/news.html"),
            include_str!("pages/news.md"),
            "Chuva forte derruba árvores em três bairros",
            Some("2026-12-17"),
        ),
        (
            include_str!("pages/shop.html"),
            include_str!("pages/shop.md"),
            "SSD 1 TB: ofertas e preços | Loja Exemplo",
            None,
        ),
        (
            include_str!("pages/forum.html"),
            include_str!("pages/forum.md"),
            "How do I split a string once? - Help - Example Forum",
            Some("2026-12-02"),
        ),
        (include_str!("pages/docs.html"), include_str!("pages/docs.md"), "retry - Example Library 2.4", None),
    ] {
        let site = site_of(Html(html)).await;
        let page = service().read(&site.url("/page")).await.unwrap();
        // The port is another one every time.
        let text = page.text.replace(&format!(":{}", site.port), "");
        assert_eq!(text, expected.trim_end(), "{title}\n\n{text}");
        assert_eq!((page.title.as_deref(), page.published.as_deref()), (Some(title), published));
        assert_eq!((page.url, page.next_offset), (site.url("/page"), None));
    }
}

#[tokio::test]
async fn letters_are_right_whatever_the_encoding() {
    for (content_type, body) in [
        ("text/html; charset=utf-8", "<p>Ação — “já”".as_bytes()),
        ("text/html; charset=iso-8859-1", b"<p>A\xe7\xe3o \x97 \x93j\xe1\x94"),
        ("text/html; charset=iso-8859-1", "<p>Ação — “já”".as_bytes()),
        ("text/html", b"<meta charset=windows-1252><p>A\xe7\xe3o \x97 \x93j\xe1\x94"),
        ("text/html", b"<p>A&ccedil;&atilde;o &mdash; &ldquo;j&#225;&#x201d;"),
        ("text/plain", b"A\xe7\xe3o \x97 \x93j\xe1\x94"),
    ] {
        let site = site_of(typed(content_type, body)).await;
        assert_eq!(service().read(&site.url("/")).await.unwrap().text, "Ação — “já”", "{content_type}");
    }
}

#[tokio::test]
async fn files_that_are_not_pages_are_read_too() {
    let feed = "<rss><channel><title>Blog</title><item><title>One</title><link>https://blog.example/1</link></item></channel></rss>";
    for (content_type, body, expected) in [
        ("application/json; charset=utf-8", r#"{"a":[1,"é"]}"#, "{\n  \"a\": [\n    1,\n    \"é\"\n  ]\n}"),
        ("text/plain", "a\n  b", "a\n  b"),
        ("text/markdown", "# A\n<!-- b -->", "# A"),
        ("application/rss+xml", feed, "## [One](https://blog.example/1)"),
        ("application/octet-stream", feed, "## [One](https://blog.example/1)"),
    ] {
        let site = site_of(typed(content_type, body)).await;
        assert_eq!(service().read(&site.url("/")).await.unwrap().text, expected, "{content_type}");
    }
    for (content_type, body, word) in [
        ("application/pdf", &b"%PDF-1.7"[..], "PDF"),
        ("application/octet-stream", b"%PDF-1.7", "PDF"),
        ("image/png", b"\x89PNG", "image/png"),
        ("video/mp4", b"\0\0\0\x20ftyp", "video/mp4"),
        ("text/html", b"<html><body><script>app()</script></body></html>", "JavaScript"),
    ] {
        let site = site_of(typed(content_type, body)).await;
        let (status, words) = service().read(&site.url("/")).await.unwrap_err();
        assert!(status == 415 && words.contains(word), "{content_type}: {status} {words}");
    }
}

#[tokio::test]
async fn long_pages_come_in_parts_that_fit_together() {
    let paragraphs: Vec<_> = (0..200).map(|n| format!("<p>Parágrafo {n}, com ação.</p>")).collect();
    let routes = Router::new()
        .route("/old", get(|| async { Redirect::to("/new#end") }))
        .route("/new", get(async move || Html(paragraphs.concat())));
    let site = Site::new(routes).await;
    let service = service();
    let (mut text, mut next, mut url) = (String::new(), Some(0), site.url("/old"));
    while let Some(offset) = next {
        let part = service.part(&url, offset, 500).await.unwrap();
        assert!(part.text.chars().count() <= 500 && part.text.ends_with("ação."), "{}", part.text);
        text = if text.is_empty() { part.text } else { format!("{text}\n\n{}", part.text) };
        // The address that came with a part leads to the next one too.
        (next, url) = (part.next_offset, part.url);
    }
    let whole = service.read(&site.url("/new")).await.unwrap();
    assert_eq!((&text, &url, None), (&whole.text, &whole.url, whole.next_offset));
    assert_eq!(site.pages(), ["/old", "/new"], "it is only brought once");

    let (status, words) = service.part(&url, 1_000_000, 500).await.unwrap_err();
    let length = format!("it has {} characters", text.chars().count());
    assert!(status == 400 && words.contains(&length), "{status} {words}");
}

#[tokio::test]
async fn sites_are_told_nothing_about_who_is_asking() {
    let door = (StatusCode::FOUND, [(header::LOCATION, "/in"), (header::SET_COOKIE, "visitor=7; Path=/")]);
    let routes = Router::new().route("/", get(door)).route("/in", get(Html("<a href='/next'>Next</a>")));
    let site = Site::new(routes).await;
    let service = service();
    service.read(&site.url("/")).await.unwrap();
    service.read(&site.url("/in?again")).await.unwrap();
    assert_eq!(site.pages(), ["/", "/in", "/in?again"]);
    for asked in site.asked() {
        let mut headers = asked.headers;
        headers.sort();
        let headers: Vec<_> = headers.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
        let host = format!("site.example:{}", site.port);
        assert_eq!(
            headers,
            [
                ("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"),
                ("accept-encoding", "gzip"),
                ("host", &host),
                ("user-agent", "Mozilla/5.0 (compatible; LocalAssistant/1.0)"),
            ],
            "{}",
            asked.path
        );
    }
}

/// Sends whoever asks to the address in the query.
async fn crossroads() -> Site {
    let onward = |RawQuery(to): RawQuery| async { (StatusCode::FOUND, [(header::LOCATION, to.unwrap())]) };
    Site::new(Router::new().route("/to", get(onward)).route("/there", get(Html("<p>Arrived.")))).await
}

#[tokio::test]
async fn redirects_are_followed_up_to_a_point() {
    let site = crossroads().await;
    let service = service();
    for to in ["/there", "there#part", "//other.example:PORT/there", "to?to?/there"] {
        let to = to.replace("PORT", &site.port.to_string());
        let page = service.read(&site.url(&format!("/to?{to}"))).await.unwrap();
        assert!(page.text == "Arrived." && page.url.ends_with("/there"), "{to}: {page:?}");
    }
    let (status, words) = service.read(&site.url("/to?to?to?to?to?to?to?to?/there")).await.unwrap_err();
    assert!(status == 502 && words.contains("from one address to another"), "{status} {words}");
}

#[tokio::test]
async fn nothing_leads_to_what_is_private() {
    let site = crossroads().await;
    let trap = Trap::beside(&site);
    let service = Service::reading(Names::with([("inside.example", vec![vec![PRIVATE]])]), Limits::default());
    for address in [
        "http://inside.example:PORT/there",
        "http://127.0.0.2:PORT/there",
        "http://2130706434:PORT/there",
        "http://0x7f.2:PORT/there",
        "http://[::ffff:127.0.0.2]:PORT/there",
        "http://[::1]:PORT/there",
        "http://localhost:PORT/there",
        "http://db:PORT/there",
        "http://user:secret@site.example:PORT/there",
        "file:///etc/passwd",
        "gopher://127.0.0.2:PORT/x",
        "data:text/html,<p>x",
    ] {
        let address = address.replace("PORT", &site.port.to_string());
        for address in [&address, &site.url(&format!("/to?{address}"))] {
            let (status, words) = service.read(address).await.unwrap_err();
            assert_eq!(status, 400, "{address}: {words}");
        }
    }
    assert!(service.read(&site.url(&format!("/to?//inside.example:{}/", site.port))).await.is_err());
    assert!(trap.is_untouched());
}

#[tokio::test]
async fn a_name_only_leads_to_its_public_addresses() {
    let closing = ([(header::CONNECTION, "close")], Html("<p>Public."));
    let site = site_of(closing).await;
    let trap = Trap::beside(&site);
    let names = Names::with([
        ("both.example", vec![vec![PRIVATE, PUBLIC, PRIVATE]]),
        // The first answer is for the rules of the site, and the next ones for its pages.
        ("moving.example", vec![vec![PUBLIC], vec![PUBLIC], vec![PRIVATE]]),
    ]);
    let service = Service::reading(names, Limits::default());
    let at = |name: &str, path: &str| format!("http://{name}:{}{path}", site.port);
    assert_eq!(service.read(&at("both.example", "/")).await.unwrap().text, "Public.");
    let mut seen = Vec::new();
    for path in ["/1", "/2", "/3"] {
        seen.push(service.read(&at("moving.example", path)).await.map_or_else(|(status, _)| status, |_| 200));
    }
    assert!(seen.contains(&400), "{seen:?}");
    assert!(trap.is_untouched());
}

#[tokio::test]
async fn each_failure_says_what_to_do_about_it() {
    let with_status = |Path(code): Path<u16>| async move { (StatusCode::from_u16(code).unwrap(), Html("<p>x")) };
    let door = Redirect::to("/accounts/login?next=/members");
    let routes = Router::new()
        .route("/{code}", get(with_status))
        .route("/members/only", get(door))
        .route("/accounts/login", get(Html("<p>Who are you?")));
    let site = Site::new(routes).await;
    let service = Service::reading(Names::with([("nowhere.example", vec![])]), Limits::default());
    for (path, status, word) in [
        ("/401", 502, "needs an account"),
        ("/members/only", 502, "needs an account"),
        ("/402", 502, "paid"),
        ("/403", 502, "does not let programs"),
        ("/404", 404, "no page at this address"),
        ("/410", 404, "no page at this address"),
        ("/418", 502, "does not let programs"),
        ("/429", 502, "too much"),
        ("/500", 502, "failing"),
        ("/503", 502, "failing"),
    ] {
        let (code, words) = service.read(&site.url(path)).await.unwrap_err();
        assert!(code == status && words.contains(word), "{path}: {code} {words}");
    }
    assert_eq!(service.read(&site.url("/accounts/login")).await.unwrap().text, "Who are you?");

    for (address, status, word) in [
        ("", 400, "not an address"),
        ("http://", 400, "not an address"),
        ("the film that came out", 400, "not an address"),
        ("http://nowhere.example/", 404, "no site called nowhere.example"),
        ("http://site.example:9/", 502, "cannot be reached"),
    ] {
        let (code, words) = service.read(address).await.unwrap_err();
        assert!(code == status && words.contains(word), "{address}: {code} {words}");
    }
}

#[tokio::test]
async fn no_page_can_be_too_large() {
    let packed = |bytes: Vec<u8>| ([(header::CONTENT_TYPE, "text/html"), (header::CONTENT_ENCODING, "gzip")], bytes);
    let small = gzip(b"<p>Small.");
    let routes = Router::new()
        .route("/announced", get(Html("x".repeat(100_001))))
        .route("/endless", get(|| async { endless(&"<p>and so on".repeat(1000), Duration::ZERO) }))
        .route("/bomb", get(packed(gzip(&vec![b'a'; 3_000_000]))))
        .route("/unannounced-bomb", get(typed("text/plain", gzip(&vec![b'a'; 3_000_000]))))
        .route("/packed", get(packed(small.clone())))
        .route("/half", get(packed(small[..small.len() - 12].to_vec())))
        .route("/unknown", get(([(header::CONTENT_ENCODING, "br")], Html("x"))))
        .route("/enough", get(Html("x".repeat(100_000))));
    let site = Site::new(routes).await;
    let service = Service::reading(Names::default(), Limits { time: Duration::from_secs(10), ..tight() });
    for path in ["/announced", "/endless", "/bomb", "/unannounced-bomb"] {
        let (status, words) = service.read(&site.url(path)).await.unwrap_err();
        assert!(status == 413 && words.contains("too large"), "{path}: {status} {words}");
    }
    for path in ["/half", "/unknown"] {
        assert_eq!(service.read(&site.url(path)).await.unwrap_err().0, 502, "{path}");
    }
    assert_eq!(service.read(&site.url("/packed")).await.unwrap().text, "Small.");
    assert_eq!(service.read(&site.url("/enough")).await.unwrap().text.len(), 100_000);
}

#[tokio::test]
async fn no_page_can_take_too_long() {
    let routes = Router::new()
        .route("/silent", get(|| sleep(Duration::from_secs(60))))
        .route("/drops", get(|| async { endless("<p>x", Duration::from_millis(50)) }));
    let site = Site::new(routes).await;
    let service = Service::reading(Names::default(), tight());
    for path in ["/silent", "/drops"] {
        let started = Instant::now();
        let (status, words) = service.read(&site.url(path)).await.unwrap_err();
        assert!(status == 504 && words.contains("too long"), "{path}: {status} {words}");
        assert!(started.elapsed() < Duration::from_secs(3), "{path}: {:?}", started.elapsed());
    }
}

#[tokio::test]
async fn a_site_can_ask_not_to_be_read() {
    let rules = "User-agent: *\nDisallow: /private\nAllow: /private/but-open\n";
    let routes = Router::new()
        .route("/robots.txt", get(rules))
        .route("/leads", get(Redirect::to("/private/x")))
        .fallback_service(get(Html("<p>Read.")));
    let site = Site::new(routes).await;
    let service = service();
    for path in ["/private/x", "/private?x=1", "/leads"] {
        let (status, words) = service.read(&site.url(path)).await.unwrap_err();
        assert!(status == 502 && words.contains("asks programs not to"), "{path}: {status} {words}");
    }
    for path in ["/", "/private/but-open", "/not/private"] {
        assert_eq!(service.read(&site.url(path)).await.unwrap().text, "Read.", "{path}");
    }
    assert_eq!(site.pages(), ["/leads", "/", "/private/but-open", "/not/private"]);
    assert_eq!(site.asked().len() - site.pages().len(), 1, "the rules are only asked for once");
}

#[tokio::test]
async fn a_site_whose_rules_cannot_be_had_has_none() {
    let failing = get(StatusCode::INTERNAL_SERVER_ERROR);
    let inside = get(Redirect::to("http://127.0.0.2/robots.txt"));
    let too_many = get(|| async { endless(&"User-agent: *\nDisallow: /\n".repeat(1000), Duration::ZERO) });
    for rules in [failing, inside, too_many] {
        let routes = Router::new().route("/robots.txt", rules).fallback_service(get(Html("<p>Read.")));
        let site = Site::new(routes).await;
        assert_eq!(service().read(&site.url("/")).await.unwrap().text, "Read.");
    }
}

#[tokio::test]
async fn a_site_gets_few_requests_at_a_time() {
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let busy = {
        let most = most.clone();
        async move || {
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            sleep(Duration::from_millis(50)).await;
            now.fetch_sub(1, Ordering::SeqCst);
            Html("<p>Read.")
        }
    };
    let site = Site::new(Router::new().route("/robots.txt", get("")).fallback_service(get(busy))).await;
    let service = service();
    let addresses: Vec<_> = (0..8).map(|n| site.url(&format!("/{n}"))).collect();
    for page in join_all(addresses.iter().map(|address| service.read(address))).await {
        assert_eq!(page.unwrap().text, "Read.");
    }
    assert_eq!(most.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn what_breaks_a_page_does_not_break_the_service() {
    let attributes: String = (0..20_000).flat_map(|n| [" a".to_owned(), n.to_string()]).collect();
    let service = service();
    for (content_type, page) in [
        ("text/html", "<div>".repeat(100_000)),
        ("text/html", format!("{}x{}", "<table><tr><td>".repeat(900), "</table>".repeat(900))),
        ("text/html", format!("<p{attributes}>x")),
        ("text/html", format!("<script type='application/ld+json'>{}</script><p>x", "[".repeat(100_000))),
        ("text/html", "<p>\0\u{fffd}&#0;&#xffffffff;&#x202e;<![CDATA[".into()),
        ("text/xml", "<rss>".repeat(100_000)),
        ("application/json", "[".repeat(100_000)),
        ("text/markdown", "<!--".repeat(100_000)),
    ] {
        let site = site_of(typed(content_type, page)).await;
        if let Err((status, words)) = service.read(&site.url("/")).await {
            assert!([413, 415].contains(&status), "{content_type}: {status} {words}");
        }
    }
    let site = site_of(Html("<p>Still here.")).await;
    assert_eq!(service.read(&site.url("/")).await.unwrap().text, "Still here.");
}
