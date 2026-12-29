//! Which addresses may be opened. A model chooses them, and some page may have
//! talked it into one, so only what is on the public internet is within reach:
//! never this computer, its network, or the other containers.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use async_trait::async_trait;
use reqwest::Url;
use tokio::net::lookup_host;

use crate::error::Failure;

/// Decides what is within reach. The program only has [`Internet`]: tests, which
/// serve their pages on this computer, bring one of their own.
#[async_trait]
pub trait Reach: Send + Sync + 'static {
    /// All the addresses of a name, whether they may be opened or not.
    async fn addresses(&self, name: &str) -> io::Result<Vec<IpAddr>>;
    fn allows(&self, address: IpAddr) -> bool;
    fn allows_port(&self, port: u16) -> bool;
}

/// What anybody can open from anywhere.
pub struct Internet;

#[async_trait]
impl Reach for Internet {
    async fn addresses(&self, name: &str) -> io::Result<Vec<IpAddr>> {
        Ok(lookup_host((name, 0)).await?.map(|address| address.ip()).collect())
    }

    fn allows(&self, address: IpAddr) -> bool {
        is_public(address)
    }

    fn allows_port(&self, port: u16) -> bool {
        PORTS.contains(&port)
    }
}

/// Where sites are. Other ports belong to other services, which could take the
/// text of a request for something else.
const PORTS: [u16; 4] = [80, 443, 8080, 8443];

/// Blocks that never belong to a site, from the registry of special addresses
/// of IANA.
const SPECIAL_V4: [(Ipv4Addr, u32); 15] = [
    (Ipv4Addr::UNSPECIFIED, 8),
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    // Shared by the customers of a provider.
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    // Where clouds keep the credentials of a machine.
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    // Where Docker puts containers.
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    (Ipv4Addr::new(192, 88, 99, 0), 24),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    // Multicast, and then what is reserved, up to the broadcast address.
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

/// The only block of IPv6 given out to the public. The ways of writing an IPv4
/// address inside an IPv6 one are outside of it, or among the exceptions.
const PUBLIC_V6: (Ipv6Addr, u32) = (Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3);
const SPECIAL_V6: [(Ipv6Addr, u32); 4] = [
    // Protocols and tunnels, Teredo among them.
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23),
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32),
    // 6to4.
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
];

fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let within = |(block, bits): (Ipv4Addr, u32)| (address.to_bits() ^ block.to_bits()) >> (32 - bits) == 0;
            !SPECIAL_V4.into_iter().any(within)
        }
        IpAddr::V6(address) => {
            let within = |(block, bits): (Ipv6Addr, u32)| (address.to_bits() ^ block.to_bits()) >> (128 - bits) == 0;
            within(PUBLIC_V6) && !SPECIAL_V6.into_iter().any(within)
        }
    }
}

/// Endings of names that only mean something inside a computer or a network.
const PRIVATE_NAMES: [&str; 12] = [
    ".localhost",
    ".localdomain",
    ".local",
    ".internal",
    ".intranet",
    ".private",
    ".corp",
    ".home",
    ".lan",
    ".home.arpa",
    ".test",
    ".onion",
];

const PRIVATE: &str =
    "This address is on this computer or on a private network, and only public pages can be read here.";

/// Refuses what can be told from the address alone. Where its name leads to is
/// checked later, when it is about to be opened.
pub fn check(url: &Url, reach: &dyn Reach) -> Result<(), Failure> {
    if !["http", "https"].contains(&url.scheme()) {
        return Err(Failure::refused("Only addresses that start with http:// or https:// can be read."));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Failure::refused("An address with a user name or a password cannot be read. Leave them out."));
    }
    // Every spelling of an IPv4 address, such as 0x7f.1, is already a plain one.
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    let number = host.trim_matches(['[', ']']).parse::<IpAddr>();
    let private = match number {
        Ok(address) => !reach.allows(address),
        // The other containers, and most of the devices around, have names without a dot.
        Err(_) => !host.contains('.') || PRIVATE_NAMES.iter().any(|ending| host.ends_with(ending)),
    };
    if private {
        // What an agent starts is beside its tools. Of any other address, nobody
        // is told another way in: a page may be the one that wants to get there.
        let beside_the_tools = number.map_or(host == "localhost", |ip| ip.is_loopback() || ip.is_unspecified());
        return Err(if beside_the_tools {
            Failure::refused(format!("{PRIVATE} To look at a server that you started, use run_command with curl."))
        } else {
            private_address()
        });
    }
    match url.port_or_known_default() {
        Some(port) if !reach.allows_port(port) => {
            Err(Failure::refused(format!("Port {port} cannot be opened: public pages are not there.")))
        }
        _ => Ok(()),
    }
}

pub fn private_address() -> Failure {
    Failure::refused(format!("{PRIVATE} Try another result."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(address: &str) -> Result<(), String> {
        let url: Url = address.parse().map_err(|error| format!("{address} is not an address: {error}"))?;
        check(&url, &Internet).map_err(|failure| failure.to_string())
    }

    #[test]
    fn only_addresses_of_the_public_internet_are_public() {
        for (address, what) in [
            ("0.0.0.0", "this computer"),
            ("0.1.2.3", "this network"),
            ("10.0.0.1", "private"),
            ("10.255.255.255", "private"),
            ("100.64.0.1", "carrier-grade NAT"),
            ("100.127.255.255", "carrier-grade NAT"),
            ("127.0.0.1", "loopback"),
            ("127.0.0.11", "the DNS of Docker"),
            ("127.255.255.255", "loopback"),
            ("169.254.0.1", "link-local"),
            ("169.254.169.254", "the credentials of a cloud"),
            ("172.16.0.1", "private"),
            ("172.17.0.1", "this computer, from a container"),
            ("172.31.255.255", "private"),
            ("192.0.0.1", "protocols"),
            ("192.0.0.170", "NAT64 discovery"),
            ("192.0.2.1", "documentation"),
            ("192.88.99.1", "6to4 relays"),
            ("192.168.0.1", "private"),
            ("192.168.255.255", "private"),
            ("198.18.0.1", "tests of performance"),
            ("198.19.255.255", "tests of performance"),
            ("198.51.100.1", "documentation"),
            ("203.0.113.255", "documentation"),
            ("224.0.0.1", "multicast"),
            ("239.255.255.250", "multicast"),
            ("240.0.0.1", "reserved"),
            ("255.255.255.255", "broadcast"),
            ("::", "this computer"),
            ("::1", "loopback"),
            ("::7f00:1", "IPv4-compatible"),
            ("::808:808", "IPv4-compatible, even of a public one"),
            ("::ffff:127.0.0.1", "IPv4-mapped"),
            ("::ffff:8.8.8.8", "IPv4-mapped, even of a public one"),
            ("::ffff:0:127.0.0.1", "IPv4-translated"),
            ("64:ff9b::7f00:1", "NAT64"),
            ("64:ff9b:1::a00:1", "local NAT64"),
            ("100::1", "discard"),
            ("2001::1", "Teredo"),
            ("2001:0:4136:e378:8000:63bf:3fff:fdd2", "Teredo"),
            ("2001:10::1", "ORCHID"),
            ("2001:20::1", "ORCHID"),
            ("2001:db8::1", "documentation"),
            ("2002:7f00:1::", "6to4 of loopback"),
            ("2002:c0a8:1::1", "6to4 of a private one"),
            ("3fff::1", "documentation"),
            ("4000::1", "not given out"),
            ("5f00::1", "segment routing"),
            ("fc00::1", "unique local"),
            ("fd12:3456:789a::1", "unique local"),
            ("fe80::1", "link-local"),
            ("fec0::1", "site-local"),
            ("ff02::1", "multicast"),
        ] {
            assert!(!is_public(address.parse().unwrap()), "{address}: {what}");
        }
        for address in [
            "1.1.1.1",
            "8.8.8.8",
            "9.255.255.255",
            "11.0.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "128.0.0.1",
            "169.253.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "192.0.1.1",
            "192.167.255.255",
            "198.17.255.255",
            "198.20.0.1",
            "223.255.255.255",
            "2001:200::1",
            "2001:4860:4860::8888",
            "2606:4700:4700::1111",
            "2a00:1450:4001:81b::200e",
        ] {
            assert!(is_public(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn no_spelling_leads_to_a_private_address() {
        for host in [
            "127.0.0.1",
            "127.0.0.1.",
            "127.1",
            "127.0.1",
            "2130706433",
            "0x7f000001",
            "0x7f.1",
            "0X7F.0.0.0x1",
            "0177.0.0.1",
            "017700000001",
            "00000177.1",
            "0",
            "0.0.0.0",
            "%31%32%37.0.0.1",
            "１２７.０.０.１",
            "127。0。0。1",
            "①②⑦.0.0.1",
            "10.1",
            "192.168.257",
            "0xa9fea9fe",
            "[::1]",
            "[0:0:0:0:0:0:0:1]",
            "[::ffff:127.0.0.1]",
            "[::ffff:7f00:1]",
            "[::127.0.0.1]",
            "[64:ff9b::127.0.0.1]",
            "[2002:7f00:1::]",
            "[fd00::1]",
            "[fe80::1]",
            "localhost",
            "LOCALHOST",
            "localhost.",
            "ⓛocalhost",
            "a.localhost",
            "ip6-localhost",
            "localhost.localdomain",
            "printer.local",
            "metadata.google.internal",
            "host.docker.internal",
            "gateway.docker.internal.",
            "kubernetes.docker.internal",
            "router.lan",
            "router.home.arpa",
            "wiki.corp",
            "hidden.onion",
            "db",
            "search",
            "speech",
            "ollama-bridge",
        ] {
            let refusal = checked(&format!("http://{host}/")).unwrap_err();
            assert!(refusal.contains("private network"), "{host}: {refusal}");
        }
    }

    #[test]
    fn only_what_an_agent_started_has_another_way_in() {
        for (host, has_another) in [
            ("localhost", true),
            ("127.0.0.1", true),
            ("0.0.0.0", true),
            ("[::1]", true),
            ("192.168.0.1", false),
            ("169.254.169.254", false),
            ("[::ffff:127.0.0.1]", false),
            ("host.docker.internal", false),
            ("router.lan", false),
            ("db", false),
        ] {
            let refusal = checked(&format!("http://{host}:8080/")).unwrap_err();
            assert_eq!(refusal.contains("curl"), has_another, "{host}: {refusal}");
        }
    }

    #[test]
    fn only_pages_are_opened() {
        for (address, word) in [
            ("file:///etc/passwd", "http://"),
            ("ftp://site.example/", "http://"),
            ("gopher://site.example/", "http://"),
            ("data:text/html,x", "http://"),
            ("javascript:alert(1)", "http://"),
            ("unix:/run/runner/runner.sock", "http://"),
            ("https://user@site.example/", "user name"),
            ("https://user:secret@site.example/", "user name"),
            ("https://:secret@site.example/", "user name"),
            ("https://site.example@127.0.0.1/", "user name"),
            ("http://site.example:22/", "Port 22"),
            ("http://site.example:5432/", "Port 5432"),
            ("http://site.example:11434/", "Port 11434"),
            ("https://1.1.1.1:0/", "Port 0"),
        ] {
            let refusal = checked(address).unwrap_err();
            assert!(refusal.contains(word), "{address}: {refusal}");
        }
        for address in [
            "http://site.example/",
            "https://site.example:443/x?y=z",
            "http://site.example:8080/",
            "https://site.example:8443/",
            "https://notícias.example/",
            "https://1.1.1.1/",
            "https://[2606:4700:4700::1111]/",
            // Names that only look like private ones.
            "https://local.example/",
            "https://localhost.example/",
            "https://internal.example/a.local",
        ] {
            assert_eq!(checked(address), Ok(()), "{address}");
        }
    }
}
