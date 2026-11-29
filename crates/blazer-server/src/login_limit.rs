//! In-memory throttle for failed logins, keyed by client address.
//!
//! The server's only door is a password, and `/api/auth/login` answered as fast
//! as it was asked: a script on the network could walk a dictionary against it
//! with nothing slowing it down. The rule here is deliberately crude — five
//! failures inside five minutes shut that address out until the oldest one ages
//! out — because a limiter that needs tuning is a limiter that gets switched
//! off. It lives in memory on purpose: a restart forgetting the failures is
//! cheaper than a disk write per attempt.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Failures allowed inside [`WINDOW`] before the address is shut out.
pub(crate) const MAX_FAILURES: usize = 5;

/// How long a failure keeps counting.
pub(crate) const WINDOW: Duration = Duration::from_secs(5 * 60);

#[derive(Debug)]
pub(crate) struct LoginLimiter {
    failures: Mutex<HashMap<IpAddr, Vec<Instant>>>,
    max_failures: usize,
    window: Duration,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::with_limits(MAX_FAILURES, WINDOW)
    }
}

impl LoginLimiter {
    pub(crate) fn with_limits(max_failures: usize, window: Duration) -> Self {
        Self {
            failures: Mutex::new(HashMap::new()),
            max_failures,
            window,
        }
    }

    /// How long the address must wait, or `None` when it may try right now.
    pub(crate) fn retry_after(&self, ip: IpAddr) -> Option<Duration> {
        let now = Instant::now();
        let mut all = self.failures.lock().unwrap_or_else(|poison| poison.into_inner());
        let retry = {
            let recent = all.entry(ip).or_default();
            recent.retain(|at| now.saturating_duration_since(*at) < self.window);
            if recent.len() < self.max_failures {
                None
            } else {
                // The oldest failure still inside the window is what decided
                // the lockout, so its expiry is when the door opens.
                recent.iter().min().map(|oldest| {
                    (*oldest + self.window)
                        .saturating_duration_since(now)
                        .max(Duration::from_millis(1))
                })
            }
        };
        // An address that stopped failing leaves nothing behind; the map would
        // otherwise grow one entry per address the internet has ever used.
        if all.get(&ip).is_some_and(|recent| recent.is_empty()) {
            all.remove(&ip);
        }
        retry
    }

    /// Count one wrong password for this address.
    pub(crate) fn record_failure(&self, ip: IpAddr) {
        let now = Instant::now();
        let mut all = self.failures.lock().unwrap_or_else(|poison| poison.into_inner());
        let recent = all.entry(ip).or_default();
        recent.retain(|at| now.saturating_duration_since(*at) < self.window);
        recent.push(now);
    }

    /// The address got in; the failures behind it stop counting.
    pub(crate) fn record_success(&self, ip: IpAddr) {
        let mut all = self.failures.lock().unwrap_or_else(|poison| poison.into_inner());
        all.remove(&ip);
    }
}

/// The address to throttle for a request.
///
/// The socket peer is the honest answer, but the documented deployment is a
/// local reverse proxy (`deploy/server/README.md`), where every attempt would
/// arrive from the proxy and one attacker would lock the front door for
/// everyone. So when the peer is loopback we take the *last* `X-Forwarded-For`
/// hop — the one the proxy itself appended, which the client cannot forge.
/// The same holds for a proxy on a private network: a tunnel or proxy in a
/// sibling Docker container reaches the server through the bridge gateway
/// (aura's cloudflared does), not loopback.
/// A public peer's header is ignored: nothing in front of it is trusted.
pub(crate) fn client_address(peer: SocketAddr, forwarded_for: Option<&str>) -> IpAddr {
    if !is_local_proxy(peer.ip()) {
        return peer.ip();
    }
    forwarded_for
        .and_then(|header| header.rsplit(',').next())
        .and_then(|last| last.trim().parse::<IpAddr>().ok())
        .unwrap_or_else(|| peer.ip())
}

/// Loopback, or a private address (RFC 1918 for IPv4, unique-local for IPv6):
/// where a proxy in front of this server can sit.
fn is_local_proxy(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_private())
                || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn peer(text: &str) -> SocketAddr {
        let ip: IpAddr = text.parse().unwrap();
        SocketAddr::new(ip, 54321)
    }

    #[test]
    fn five_failures_let_the_sixth_attempt_be_turned_away() {
        let limiter = LoginLimiter::default();
        let attacker = ip("203.0.113.7");
        for _ in 0..MAX_FAILURES {
            assert_eq!(
                limiter.retry_after(attacker),
                None,
                "the address may still try while under the limit"
            );
            limiter.record_failure(attacker);
        }
        let wait = limiter
            .retry_after(attacker)
            .expect("the sixth attempt is turned away");
        assert!(
            wait <= WINDOW && wait > Duration::from_secs(4 * 60),
            "it says how long to wait, and the wait is what is left of the window: {wait:?}"
        );
    }

    #[test]
    fn another_address_is_not_locked_out() {
        let limiter = LoginLimiter::default();
        for _ in 0..MAX_FAILURES {
            limiter.record_failure(ip("203.0.113.7"));
        }
        assert_eq!(limiter.retry_after(ip("198.51.100.2")), None);
    }

    #[tokio::test]
    async fn a_success_after_the_window_gets_in() {
        let limiter = LoginLimiter::with_limits(MAX_FAILURES, Duration::from_millis(120));
        let client = ip("203.0.113.7");
        for _ in 0..MAX_FAILURES {
            limiter.record_failure(client);
        }
        assert!(limiter.retry_after(client).is_some());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            limiter.retry_after(client),
            None,
            "once the failures age out the door opens again"
        );
    }

    #[test]
    fn a_success_forgets_the_failures_behind_it() {
        let limiter = LoginLimiter::default();
        let client = ip("203.0.113.7");
        for _ in 0..MAX_FAILURES {
            limiter.record_failure(client);
        }
        limiter.record_success(client);
        assert_eq!(limiter.retry_after(client), None);
    }

    #[test]
    fn a_loopback_peer_is_throttled_by_its_forwarded_client() {
        assert_eq!(
            client_address(peer("127.0.0.1"), Some("198.51.100.2")),
            ip("198.51.100.2")
        );
        // A proxy in front of a proxy appends the last hop.
        assert_eq!(
            client_address(peer("::1"), Some("10.0.0.9, 198.51.100.2")),
            ip("198.51.100.2")
        );
        // No header, or an unparseable one: the peer is all we have.
        assert_eq!(client_address(peer("127.0.0.1"), None), ip("127.0.0.1"));
        assert_eq!(
            client_address(peer("127.0.0.1"), Some("not an address")),
            ip("127.0.0.1")
        );
    }

    #[test]
    fn a_remote_peer_cannot_forge_its_address() {
        assert_eq!(
            client_address(peer("203.0.113.7"), Some("198.51.100.2")),
            ip("203.0.113.7")
        );
    }

    /// The deployment on aura: cloudflared reaches the server through Docker's
    /// bridge, so the peer is a private gateway address, not loopback. If its
    /// header were ignored, every visitor would share one bucket and five
    /// wrong passwords from anyone would lock the owner out.
    #[test]
    fn a_proxy_on_a_private_network_is_trusted_like_loopback() {
        assert_eq!(
            client_address(peer("172.18.0.1"), Some("198.51.100.2")),
            ip("198.51.100.2")
        );
        assert_eq!(
            client_address(peer("192.168.64.1"), Some("203.0.113.9")),
            ip("203.0.113.9")
        );
    }
}
