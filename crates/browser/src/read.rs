use std::{sync::Arc, time::Duration};

use astor_protocol::web::{Page, ReadRequest};
use tokio::{
    sync::Semaphore,
    task::spawn_blocking,
    time::{Instant, timeout_at},
};
use url::Url;

use crate::{
    address,
    document::{self, Document},
    error::{Failure, Kind},
    fetch::{Fetcher, Limits},
    parts::part,
    reach::Reach,
    recent::Recent,
};

/// As long as somebody takes to go through a page, part by part.
const KEPT_FOR: Duration = Duration::from_mins(15);
const ROOM: usize = 24 * 1024 * 1024;
/// Pages turned into text at the same time, because each can take many times its size.
const AT_ONCE: usize = 2;
/// An honest page takes a small part of this, and one that is made to take
/// forever would keep the others waiting.
const WORK_TIME: Duration = Duration::from_secs(5);

pub struct Reader {
    fetcher: Fetcher,
    time: Duration,
    pages: Recent<Arc<Document>>,
    desks: Arc<Semaphore>,
}

impl Reader {
    pub fn new(reach: Arc<dyn Reach>, limits: Limits) -> reqwest::Result<Self> {
        Ok(Self {
            time: limits.time,
            fetcher: Fetcher::new(reach, limits)?,
            pages: Recent::new(KEPT_FOR, ROOM),
            desks: Arc::new(Semaphore::new(AT_ONCE)),
        })
    }

    pub async fn read(&self, request: &ReadRequest) -> Result<Page, Failure> {
        let url = asked(&request.url)?;
        let page = match self.pages.get(url.as_str()) {
            Some(page) => page,
            None => self.open(url).await?,
        };
        let Some((text, next_offset)) = part(&page.text, request.offset, request.max_chars.max(1)) else {
            let words =
                format!("This page ends before {}: it has {} characters.", request.offset, page.text.chars().count());
            return Err(Failure::refused(words));
        };
        Ok(Page {
            url: page.url.clone(),
            title: page.title.clone(),
            published: page.published.clone(),
            text: text.to_owned(),
            next_offset,
        })
    }

    async fn open(&self, url: Url) -> Result<Arc<Document>, Failure> {
        let asked = url.to_string();
        let deadline = Instant::now() + self.time;
        let work = async {
            let reply = self.fetcher.open(url, document::is_readable).await?;
            let desk = self.desks.clone().acquire_owned().await;
            let work = spawn_blocking(move || {
                // Held until the end, even when nobody is waiting for it anymore.
                let _desk = desk;
                document::read(&reply, deadline.min(Instant::now() + WORK_TIME).into_std())
            });
            work.await.unwrap_or_else(|crash| {
                tracing::error!("a page crashed the reader: {crash}");
                Err(Failure::new(Kind::NotText, "This page cannot be understood. Try another result."))
            })
        };
        let too_slow = |_| Err(Failure::new(Kind::TooSlow, "This page takes too long to open. Try another result."));
        let page = Arc::new(timeout_at(deadline, work).await.unwrap_or_else(too_slow)?);
        // The next part can be asked for with either address.
        for address in [asked, page.url.clone()] {
            self.pages.keep(address, page.text.len(), page.clone());
        }
        Ok(page)
    }
}

/// Models often leave out how an address starts.
fn asked(given: &str) -> Result<Url, Failure> {
    let given = given.trim();
    let url = Url::parse(given).or_else(|error| match error {
        url::ParseError::RelativeUrlWithoutBase => Url::parse(&format!("https://{given}")),
        error => Err(error),
    });
    let mut url =
        url.map_err(|_| Failure::refused("This is not an address. It has to be like https://example.com/page."))?;
    url.set_fragment(None);
    Ok(address::of_the_file(&url).unwrap_or(url))
}
