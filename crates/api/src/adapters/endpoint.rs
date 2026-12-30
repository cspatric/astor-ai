use std::{fmt, net::IpAddr, path::PathBuf, str::FromStr, time::Duration};

use anyhow::Context as _;
use reqwest::{Client, Method, RequestBuilder, Url};

use crate::config::Secret;

/// Where a service is. Sockets let containers talk without sharing a network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Http(String),
    Unix(PathBuf),
}

impl FromStr for Address {
    type Err = &'static str;

    fn from_str(address: &str) -> Result<Self, Self::Err> {
        let valid = match address.strip_prefix("unix:") {
            Some(path) => path.starts_with('/').then(|| Self::Unix(path.into())),
            None => Url::parse(address)
                .is_ok_and(|url| ["http", "https"].contains(&url.scheme()) && url.has_host())
                .then(|| Self::Http(address.trim_end_matches('/').to_owned())),
        };
        valid.ok_or("expected http://host:port, https://host, or unix:/path")
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(url) => f.write_str(url),
            Self::Unix(path) => write!(f, "unix:{}", path.display()),
        }
    }
}

impl Address {
    /// Whether what goes there stays here. The last of these names is how
    /// containers call the computer that they run on.
    pub fn is_on_this_computer(&self) -> bool {
        let Self::Http(url) = self else { return true };
        let url = Url::parse(url).ok();
        let host = url.as_ref().and_then(Url::host_str).unwrap_or_default().trim_matches(['[', ']']);
        ["localhost", "host.docker.internal"].contains(&host)
            || host.parse::<IpAddr>().is_ok_and(|address| address.is_loopback())
    }
}

/// An HTTP service.
#[derive(Clone)]
pub struct Endpoint {
    client: Client,
    base: String,
    key: Option<Secret>,
}

impl Endpoint {
    pub fn new(address: &Address) -> anyhow::Result<Self> {
        let builder = Client::builder().no_proxy().connect_timeout(Duration::from_secs(5));
        let (builder, base) = match address {
            Address::Http(url) => (builder, url.as_str()),
            Address::Unix(path) => (builder.unix_socket(path.as_path()), "http://localhost"),
        };
        Ok(Self { client: builder.build().context("cannot start an HTTP client")?, base: base.to_owned(), key: None })
    }

    #[must_use]
    pub fn with_key(self, key: Option<Secret>) -> Self {
        Self { key, ..self }
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let request = self.client.request(method, format!("{}{path}", self.base));
        match &self.key {
            Some(key) => request.bearer_auth(key.reveal()),
            None => request,
        }
    }

    pub fn get(&self, path: &str) -> RequestBuilder {
        self.request(Method::GET, path)
    }

    pub fn post(&self, path: &str) -> RequestBuilder {
        self.request(Method::POST, path)
    }

    pub fn delete(&self, path: &str) -> RequestBuilder {
        self.request(Method::DELETE, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_checked_before_it_is_needed() {
        let at = |address: &str| address.parse::<Address>().ok();
        assert_eq!(at("http://127.0.0.1:11434/"), Some(Address::Http("http://127.0.0.1:11434".to_owned())));
        assert_eq!(at("unix:/run/astor/runner.sock"), Some(Address::Unix("/run/astor/runner.sock".into())));
        assert_eq!(at("https://host"), Some(Address::Http("https://host".to_owned())));
        for wrong in ["127.0.0.1:11434", "localhost:11434", "http://", "ftp://host", "unix:runner.sock", "/run/a"] {
            assert_eq!(at(wrong), None, "{wrong}");
        }
    }
}
