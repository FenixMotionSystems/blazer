//! Reaching the internet, and only the internet, with an address a model chose.
//!
//! A page or a mail can talk an agent into opening an address of this network:
//! the router, a NAS, the cloud metadata service. Checking the name first and
//! connecting afterwards does not stop it, because the connection looks the
//! name up again and the second answer can be another one. So the rule lives
//! where the connection is made: what is checked is the address that is dialled.
//!
//! [`is_public`] says what IS allowed. A list of what is forbidden is always one
//! range short (it was, for the shared range Tailscale lives in).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

/// Whether this address belongs to the public internet.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

/// Everything outside IANA's special-purpose registry.
fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(
        (a, b, c),
        (0 | 10 | 127 | 224..=255, _, _)
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
    )
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let last_v4 = || Ipv4Addr::from(((s[6] as u32) << 16) | s[7] as u32);
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    // NAT64: the IPv4 address it reaches is the last 32 bits.
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return is_public_v4(last_v4());
    }
    // Only 2000::/3 is handed out to the internet. Inside it: 2001::/23 is
    // protocol use (Teredo among it), 2002::/16 carries an IPv4 address
    // inside, 2001:db8::/32 and 3fff::/20 are for documentation.
    (0x2000..=0x3fff).contains(&s[0])
        && !(s[0] == 0x2001 && s[1] < 0x0200)
        && !(s[0] == 0x2001 && s[1] == 0x0db8)
        && s[0] != 0x2002
        && !(s[0] == 0x3fff && s[1] < 0x1000)
}

/// Why a destination was refused, in words for whoever asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotPublic {
    pub host: String,
}

impl std::fmt::Display for NotPublic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "SSRF blocked: '{}' is not an address of the public internet \
             (private, loopback, link-local or reserved)",
            self.host
        )
    }
}

impl std::error::Error for NotPublic {}

/// Look `host` up and keep its public addresses. The caller has to connect to
/// one of THESE; looking the name up again undoes the check.
pub async fn resolve_public(host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    let public: Vec<SocketAddr> = found.into_iter().filter(|a| is_public(a.ip())).collect();
    if public.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            NotPublic { host: host.into() },
        ));
    }
    Ok(public)
}

/// Refuse a URL whose host is written as an address and is not public. A host
/// written as a name is judged when it is looked up, by [`PublicResolver`].
pub fn check_literal(url: &reqwest::Url) -> Result<(), NotPublic> {
    let host = url.host_str().unwrap_or_default();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<IpAddr>() {
        Ok(ip) if !is_public(ip) => Err(NotPublic { host: host.into() }),
        _ => Ok(()),
    }
}

/// The lookup of a client that may only reach the internet: the connection is
/// made to the addresses this returns and to no others.
#[derive(Debug, Clone, Copy, Default)]
pub struct PublicResolver;

impl reqwest::dns::Resolve for PublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found = resolve_public(name.as_str(), 0).await?;
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// A client for addresses a model or a web page chose. Every hop of a redirect
/// goes through the same rule.
///
/// No proxy from the environment: a proxy looks the name up itself, out of
/// reach of the rule.
pub fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(PublicResolver))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            match check_literal(attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(refused) => attempt.error(refused),
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn what_is_not_the_internet_is_refused() {
        for ip in [
            "0.0.0.0", "10.1.2.3", "100.64.0.1", "100.100.1.1", "100.127.255.255",
            "127.0.0.1", "169.254.169.254", "172.16.0.1", "172.31.255.255", "192.0.0.1",
            "192.0.2.1", "192.88.99.1", "192.168.1.1", "198.18.0.1", "198.19.255.255",
            "198.51.100.1", "203.0.113.1", "224.0.0.1", "240.0.0.1", "255.255.255.255",
            "::", "::1", "::ffff:10.0.0.1", "::ffff:100.64.0.1", "::127.0.0.1", "64:ff9b::a00:1",
            "64:ff9b:1::1", "100::1", "2001::1", "2001:db8::1", "2002:7f00:1::", "3fff::1",
            "fc00::1", "fd00::1", "fe80::1", "ff02::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn the_internet_is_allowed() {
        for ip in [
            "1.1.1.1", "8.8.8.8", "93.184.216.34", "100.63.255.255", "100.128.0.1", "172.15.0.1",
            "172.32.0.1", "192.0.1.1", "192.169.0.1", "198.17.0.1", "198.20.0.1", "223.255.255.255",
            "::ffff:8.8.8.8", "64:ff9b::808:808", "2001:4860:4860::8888", "2606:4700:4700::1111",
            "2a00:1450:4003::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn an_address_in_disguise_is_still_that_address() {
        for url in [
            "http://127.0.0.1/", "http://2130706433/", "http://0x7f.1/", "http://0177.0.0.1/",
            "http://[::1]/", "http://[::ffff:192.168.1.1]/",
        ] {
            assert!(check_literal(&reqwest::Url::parse(url).unwrap()).is_err(), "{url}");
        }
        assert!(check_literal(&reqwest::Url::parse("https://example.com/").unwrap()).is_ok());
    }

    /// The point of the module: the name passes no earlier check, it is refused
    /// at the moment of connecting, and nothing reaches the other side.
    #[tokio::test]
    async fn a_name_that_leads_home_is_refused_when_connecting() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = client_builder().build().unwrap();
        let error = client
            .get(format!("http://localhost:{port}/"))
            .send()
            .await
            .expect_err("localhost is not the internet");
        assert!(format!("{error:?}").contains("NotPublic"), "{error:?}");
        let reached =
            tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept()).await;
        assert!(reached.is_err(), "no connection was even opened");
    }

    /// The first hop is let in by hand; the redirect it answers is not.
    #[tokio::test]
    async fn a_redirect_home_is_refused() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0; 1024]).await;
            let _ = stream
                .write_all(b"HTTP/1.1 302 Found\r\nlocation: http://192.168.1.1/\r\ncontent-length: 0\r\n\r\n")
                .await;
        });
        let client = client_builder().resolve("public.test", address).build().unwrap();
        let error = client
            .get(format!("http://public.test:{}/", address.port()))
            .send()
            .await
            .expect_err("it leads to a router");
        assert!(format!("{error:?}").contains("NotPublic"), "{error:?}");
    }
}
