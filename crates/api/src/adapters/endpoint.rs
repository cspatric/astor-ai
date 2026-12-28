use std::{path::PathBuf, str::FromStr, time::Duration};

use anyhow::Context as _;
use reqwest::{Client, Method, RequestBuilder, Url};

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
                .is_ok_and(|url| url.scheme() == "http" && url.has_host())
                .then(|| Self::Http(address.trim_end_matches('/').to_owned())),
        };
        valid.ok_or("expected http://host:port or unix:/path")
    }
}

/// An HTTP service.
#[derive(Clone)]
pub struct Endpoint {
    client: Client,
    base: String,
}

impl Endpoint {
    pub fn new(address: &Address) -> anyhow::Result<Self> {
        let builder = Client::builder().no_proxy().connect_timeout(Duration::from_secs(5));
        let (builder, base) = match address {
            Address::Http(url) => (builder, url.as_str()),
            Address::Unix(path) => (builder.unix_socket(path.as_path()), "http://localhost"),
        };
        Ok(Self { client: builder.build().context("cannot start an HTTP client")?, base: base.to_owned() })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client.request(method, format!("{}{path}", self.base))
    }

    pub fn get(&self, path: &str) -> RequestBuilder {
        self.request(Method::GET, path)
    }

    pub fn post(&self, path: &str) -> RequestBuilder {
        self.request(Method::POST, path)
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
        for wrong in ["127.0.0.1:11434", "localhost:11434", "http://", "https://host", "unix:runner.sock", "/run/a"] {
            assert_eq!(at(wrong), None, "{wrong}");
        }
    }
}
