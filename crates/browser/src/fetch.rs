//! Opens addresses within limits: of time, of size, and of patience of the sites.

use std::{
    error::Error,
    hash::{BuildHasher as _, BuildHasherDefault, DefaultHasher},
    io::Read as _,
    net::SocketAddr,
    str,
    sync::Arc,
    time::Duration,
};

use flate2::bufread::GzDecoder;
use reqwest::{
    Client, Response, StatusCode, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, HeaderName, LOCATION},
    redirect::Policy,
};
use tokio::{sync::Semaphore, time::timeout};

use crate::{
    error::{Failure, Kind},
    reach::{Reach, check, private_address},
    recent::Recent,
    robots,
};

/// What sites are told about who is asking: a program, and nothing about whose.
const NAME: &str = "Mozilla/5.0 (compatible; LocalAssistant/1.0)";
const READABLE: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

const CONNECT_TIME: Duration = Duration::from_secs(6);
/// A site that keeps its rules to itself for longer than this has none.
const ROBOTS_TIME: Duration = Duration::from_secs(4);
const ROBOTS_LAST: Duration = Duration::from_secs(3600);
const MAX_ROBOTS_BYTES: usize = 500 * 1024;
const ROBOTS_ROOM: usize = 8 * 1024 * 1024;

const AT_ONCE: usize = 8;
const AT_ONCE_PER_SITE: usize = 2;
/// Sites wait in a few lines, each always in the same one, so that nothing has
/// to be remembered about them.
const LINES: usize = 64;

/// What reading one page may cost.
#[derive(Debug, Clone)]
pub struct Limits {
    /// From the question to the answer, whatever happens in between.
    pub time: Duration,
    /// Of what a site sends, once unpacked.
    pub bytes: usize,
    pub redirects: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { time: Duration::from_secs(20), bytes: 8 * 1024 * 1024, redirects: 6 }
    }
}

pub struct Reply {
    /// Where it was in the end, after any redirects.
    pub url: Url,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

pub struct Fetcher {
    client: Client,
    reach: Arc<dyn Reach>,
    limits: Limits,
    robots: Recent<Arc<str>>,
    lines: [Semaphore; LINES],
    everybody: Semaphore,
}

impl Fetcher {
    pub fn new(reach: Arc<dyn Reach>, limits: Limits) -> reqwest::Result<Self> {
        let client = Client::builder()
            .user_agent(NAME)
            .dns_resolver(Arc::new(Gate(reach.clone())))
            // A proxy would do the resolving, and nobody could tell where it leads.
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIME)
            .build()?;
        Ok(Self {
            client,
            reach,
            limits,
            robots: Recent::new(ROBOTS_LAST, ROBOTS_ROOM),
            lines: std::array::from_fn(|_| Semaphore::new(AT_ONCE_PER_SITE)),
            everybody: Semaphore::new(AT_ONCE),
        })
    }

    /// Brings back what is at an address, if `wanted` agrees with its type.
    pub async fn open(&self, url: Url, wanted: impl Fn(Option<&str>) -> Result<(), Failure>) -> Result<Reply, Failure> {
        check(&url, &*self.reach)?;
        // First the line of the site, so that a slow one does not hold the others.
        let _turn = self.line(&url).acquire().await;
        let _place = self.everybody.acquire().await;

        let (url, response) = self.follow(url).await?;
        let content_type = header(&response, CONTENT_TYPE).map(str::to_ascii_lowercase);
        wanted(content_type.as_deref())?;
        if let Some(packing) = header(&response, CONTENT_ENCODING)
            && !["gzip", "x-gzip", "identity"].contains(&packing)
        {
            return Err(Failure::site("The site sends this page packed in an unknown way. Try another result."));
        }
        let limit = self.limits.bytes;
        let body = download(response, limit).await?;
        let body = tokio::task::spawn_blocking(move || unpack(body, limit)).await.map_err(|_| broken())??;
        Ok(Reply { url, content_type, body })
    }

    fn line(&self, url: &Url) -> &Semaphore {
        let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(url.host_str());
        &self.lines[usize::try_from(hash % LINES as u64).unwrap_or_default()]
    }

    /// Goes where redirects lead, and looks at each address as at the first one.
    async fn follow(&self, mut url: Url) -> Result<(Url, Response), Failure> {
        let asked = url.clone();
        for _ in 0..=self.limits.redirects {
            if !robots::allows(&self.robots(&url).await, &url[url::Position::BeforePath..url::Position::AfterQuery]) {
                return Err(Failure::site("This site asks programs not to read this page. Try another result."));
            }
            match self.step(&url).await? {
                Step::Onward(next) => url = next,
                Step::Here(response) => {
                    judge(response.status())?;
                    if asks_to_sign_in(&url) && !asks_to_sign_in(&asked) {
                        return Err(needs_account());
                    }
                    return Ok((url, response));
                }
            }
        }
        Err(Failure::site("This page only leads from one address to another. Try another result."))
    }

    async fn step(&self, url: &Url) -> Result<Step, Failure> {
        check(url, &*self.reach)?;
        let request = self.client.get(url.clone()).header(ACCEPT, READABLE).header(ACCEPT_ENCODING, "gzip");
        let response = request.send().await.map_err(|error| explain(&error, url))?;
        let next = match response.status().as_u16() {
            301 | 302 | 303 | 307 | 308 => header(&response, LOCATION),
            _ => None,
        };
        let Some(next) = next else { return Ok(Step::Here(response)) };
        let mut next = url.join(next).map_err(|_| broken())?;
        next.set_fragment(None);
        Ok(Step::Onward(next))
    }

    /// The rules of a site, or nothing if it does not have any.
    async fn robots(&self, site: &Url) -> Arc<str> {
        let key = site[..url::Position::BeforePath].to_owned();
        if let Some(rules) = self.robots.get(&key) {
            return rules;
        }
        let rules = timeout(ROBOTS_TIME, self.ask_for_robots(site)).await.ok().flatten();
        let rules: Arc<str> = String::from_utf8_lossy(&rules.unwrap_or_default()).into();
        self.robots.keep(key, rules.len(), rules.clone());
        rules
    }

    async fn ask_for_robots(&self, site: &Url) -> Option<Vec<u8>> {
        let mut url = site.join("/robots.txt").ok()?;
        for _ in 0..=self.limits.redirects {
            match self.step(&url).await.ok()? {
                Step::Onward(next) => url = next,
                Step::Here(response) if response.status().is_success() => {
                    let body = download(response, MAX_ROBOTS_BYTES).await.ok()?;
                    return unpack(body, MAX_ROBOTS_BYTES).ok();
                }
                Step::Here(_) => return None,
            }
        }
        None
    }
}

enum Step {
    Here(Response),
    Onward(Url),
}

fn header(response: &Response, name: HeaderName) -> Option<&str> {
    // Some sites write addresses with accents as they are, which `to_str` refuses.
    response.headers().get(name).and_then(|value| str::from_utf8(value.as_bytes()).ok())
}

async fn download(mut response: Response, limit: usize) -> Result<Vec<u8>, Failure> {
    let announced = response.content_length().unwrap_or_default();
    if usize::try_from(announced).is_ok_and(|size| size > limit) {
        return Err(Failure::too_large());
    }
    let mut body = Vec::new();
    while let Some(piece) = response.chunk().await.map_err(|_| broken())? {
        if body.len() + piece.len() > limit {
            return Err(Failure::too_large());
        }
        body.extend_from_slice(&piece);
    }
    Ok(body)
}

/// A few kilobytes can unpack into gigabytes, so it stops right after the limit.
fn unpack(body: Vec<u8>, limit: usize) -> Result<Vec<u8>, Failure> {
    if !body.starts_with(&[0x1f, 0x8b]) {
        return Ok(body);
    }
    let mut unpacked = Vec::new();
    GzDecoder::new(&body[..]).take(limit as u64 + 1).read_to_end(&mut unpacked).map_err(|_| broken())?;
    if unpacked.len() > limit { Err(Failure::too_large()) } else { Ok(unpacked) }
}

fn judge(status: StatusCode) -> Result<(), Failure> {
    Err(match status.as_u16() {
        200..=299 => return Ok(()),
        401 | 407 => needs_account(),
        402 => Failure::site("This page has to be paid for. Try another result."),
        404 | 410 => Failure::new(Kind::NotFound, "There is no page at this address. Check it, or search for another."),
        429 => Failure::site("This site is being asked for too much. Try another result."),
        500..=599 => Failure::site(format!("This site is failing (error {}). Try another result.", status.as_u16())),
        code => {
            Failure::site(format!("This site does not let programs read this page (error {code}). Try another result."))
        }
    })
}

/// Sites send whoever has no account from the page to the door.
fn asks_to_sign_in(url: &Url) -> bool {
    let doors = ["login", "log-in", "signin", "sign-in", "sign_in", "authwall", "entrar"];
    url.path_segments().into_iter().flatten().any(|part| doors.contains(&part.to_ascii_lowercase().as_str()))
}

fn needs_account() -> Failure {
    Failure::site("This page needs an account. Try another result.")
}

fn broken() -> Failure {
    Failure::site("The site did not send the whole page. Try again, or try another result.")
}

fn explain(error: &reqwest::Error, url: &Url) -> Failure {
    let mut cause = error.source();
    while let Some(error) = cause {
        if error.is::<OutOfReach>() {
            return private_address();
        }
        cause = error.source();
    }
    let host = url.host_str().unwrap_or_default();
    if error.is_dns() {
        let words =
            format!("There is no site called {host}, or there is no internet. Check the address, or search for it.");
        Failure::new(Kind::NotFound, words)
    } else if error.is_timeout() {
        Failure::new(Kind::TooSlow, format!("The site {host} does not answer. Try another result."))
    } else {
        Failure::site(format!("The site {host} cannot be reached. Try another result."))
    }
}

/// Finds the addresses of a name and keeps the ones within reach. The client
/// connects to exactly what comes out of here, so a name that leads somewhere
/// else a moment later gains nothing.
struct Gate(Arc<dyn Reach>);

#[derive(Debug, thiserror::Error)]
#[error("the address is out of reach")]
struct OutOfReach;

impl Resolve for Gate {
    fn resolve(&self, name: Name) -> Resolving {
        let reach = self.0.clone();
        Box::pin(async move {
            let found = reach.addresses(name.as_str()).await?;
            // Without a port, it is the one of the address that was asked for.
            let open = found.into_iter().filter(|address| reach.allows(*address)).map(|ip| SocketAddr::new(ip, 0));
            let open: Vec<_> = open.collect();
            if open.is_empty() { Err(OutOfReach.into()) } else { Ok(Box::new(open.into_iter()) as Addrs) }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Write as _, time::Instant};

    use flate2::{Compression, write::GzEncoder};

    use super::*;

    #[test]
    fn a_bomb_is_only_unpacked_up_to_the_limit() {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        let mut one_more_megabyte = || {
            encoder.write_all(&vec![0; 1 << 20]).unwrap();
            encoder.flush().unwrap();
            encoder.get_ref().len()
        };
        let (first, second) = (one_more_megabyte(), one_more_megabyte());
        let (start, again) = encoder.get_ref()[..second].split_at(first);
        // A gigabyte of nothing, in one megabyte.
        let bomb = [start, &again.repeat(1000)].concat();
        assert!(bomb.len() < 2 << 20, "{}", bomb.len());

        let started = Instant::now();
        assert_eq!(unpack(bomb, 1 << 20).unwrap_err().kind, Kind::TooLarge);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    }

    #[test]
    fn what_is_whole_is_unpacked_whole() {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(b"some text").unwrap();
        let packed = encoder.finish().unwrap();
        assert_eq!(unpack(packed.clone(), 9).unwrap(), b"some text");
        assert_eq!(unpack(packed.clone(), 8).unwrap_err().kind, Kind::TooLarge);
        assert_eq!(unpack(packed[..packed.len() - 1].to_vec(), 9).unwrap_err().kind, Kind::Site);
        assert_eq!(unpack(b"as it is".to_vec(), 9).unwrap(), b"as it is");
    }
}
