//! Provider retry with Retry-After header support + exponential backoff.
//!
//! Used to wrap LLM provider calls so that transient errors (HTTP 429, 5xx,
//! connection drops, timeouts) are retried with proper backoff rather than
//! immediately propagated to the user.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;

/// Maximum delay we will ever wait between retries, regardless of what the
/// server's Retry-After header says or how high the exponential backoff has
/// climbed. Prevents 60-minute "please come back later" waits.
const ABSOLUTE_MAX_DELAY: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct RetryConfig {
    /// Total attempts including the first try. `max_attempts = 5` means
    /// 1 original + 4 retries.
    pub max_attempts: u32,
    pub initial_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            initial_delay: Duration::from_secs(1),
            max_delay: ABSOLUTE_MAX_DELAY,
        }
    }
}

/// Parse `Retry-After-Ms` (preferred, integer milliseconds) or `Retry-After`
/// (integer seconds OR HTTP date) headers into a `Duration`.
///
/// Returns `None` if no parseable header is present. Result is always capped
/// to 30s to avoid silly long sleeps from misconfigured servers.
pub fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    // Prefer the millisecond variant (used by Anthropic and others).
    if let Some(value) = headers.get("retry-after-ms") {
        if let Ok(s) = value.to_str() {
            if let Ok(ms) = s.trim().parse::<u64>() {
                return Some(cap_to_max(Duration::from_millis(ms)));
            }
        }
    }

    if let Some(value) = headers.get("retry-after") {
        if let Ok(s) = value.to_str() {
            let trimmed = s.trim();

            // First try integer seconds.
            if let Ok(secs) = trimmed.parse::<u64>() {
                return Some(cap_to_max(Duration::from_secs(secs)));
            }

            // Otherwise try HTTP date (RFC 7231).
            if let Ok(when) = httpdate_parse(trimmed) {
                if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
                    if when > now {
                        return Some(cap_to_max(when - now));
                    } else {
                        // Date is in the past — retry immediately.
                        return Some(Duration::from_millis(0));
                    }
                }
            }
        }
    }

    None
}

fn cap_to_max(d: Duration) -> Duration {
    if d > ABSOLUTE_MAX_DELAY {
        ABSOLUTE_MAX_DELAY
    } else {
        d
    }
}

/// Lightweight RFC 7231 IMF-fixdate parser, returning seconds-since-epoch.
/// Only supports the canonical form `Sun, 06 Nov 1994 08:49:37 GMT`.
/// Returns `Err(())` for anything we cannot parse.
fn httpdate_parse(s: &str) -> Result<Duration, ()> {
    // Expected format: "Day, DD Mon YYYY HH:MM:SS GMT"
    // e.g. "Sun, 06 Nov 1994 08:49:37 GMT"
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() != 6 {
        return Err(());
    }
    let day: u32 = parts[1].parse().map_err(|_| ())?;
    let month = match parts[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return Err(()),
    };
    let year: i32 = parts[3].parse().map_err(|_| ())?;
    let time_parts: Vec<&str> = parts[4].split(':').collect();
    if time_parts.len() != 3 {
        return Err(());
    }
    let hour: u32 = time_parts[0].parse().map_err(|_| ())?;
    let min: u32 = time_parts[1].parse().map_err(|_| ())?;
    let sec: u32 = time_parts[2].parse().map_err(|_| ())?;

    // Convert to seconds since epoch using a basic civil-time formula.
    let secs = civil_to_epoch(year, month, day, hour, min, sec);
    Ok(Duration::from_secs(secs))
}

/// Howard Hinnant's civil-from-days algorithm; returns Unix epoch seconds.
fn civil_to_epoch(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> u64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as i64 * 146097 + doe as i64 - 719468;
    (days * 86400 + hh as i64 * 3600 + mm as i64 * 60 + ss as i64).max(0) as u64
}

/// Exponential backoff for a given attempt (0-indexed) with ±10% jitter.
///
/// Computed deterministically-but-noisily from system clock nanoseconds, so we
/// don't need a `rand` crate dependency.
pub fn backoff_delay(attempt: u32, config: &RetryConfig) -> Duration {
    let base_ms = config.initial_delay.as_millis() as u64;
    // 2^attempt, saturating; avoid overflow on absurd attempt counts.
    let multiplier: u64 = 1u64.checked_shl(attempt).unwrap_or(u64::MAX);
    let raw_ms = base_ms.saturating_mul(multiplier);
    let cap_ms = config.max_delay.as_millis() as u64;
    let capped_ms = raw_ms.min(cap_ms);

    // ±10% jitter from system-clock nanos. Range: [0.90, 1.10).
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    // Map nanos (0..1_000_000_000) into [-100..+100) basis points of jitter.
    let jitter_bp: i64 = ((nanos % 200) as i64) - 100; // -100..+99
    let jittered_ms = ((capped_ms as i64) * (1000 + jitter_bp) / 1000).max(0) as u64;

    // Re-cap after jitter so we never exceed max_delay.
    let final_ms = jittered_ms.min(cap_ms);
    Duration::from_millis(final_ms)
}

/// Whether a `reqwest::Error` represents a transient connection-layer failure
/// (no HTTP response yet) that should be retried.
pub fn is_transient_connection_error(err: &reqwest::Error) -> bool {
    err.is_connect() || err.is_timeout() || err.is_request()
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    fn hm(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                reqwest::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    #[test]
    fn parse_retry_after_ms_header() {
        let h = hm(&[("retry-after-ms", "500")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_millis(500)));
    }

    #[test]
    fn parse_retry_after_seconds() {
        let h = hm(&[("retry-after", "2")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_secs(2)));
    }

    #[test]
    fn parse_retry_after_caps_at_30s() {
        let h = hm(&[("retry-after", "1000")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_secs(30)));
    }

    #[test]
    fn parse_retry_after_ms_caps_at_30s() {
        let h = hm(&[("retry-after-ms", "120000")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_secs(30)));
    }

    #[test]
    fn parse_retry_after_ms_preferred_over_seconds() {
        let h = hm(&[("retry-after-ms", "250"), ("retry-after", "60")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_millis(250)));
    }

    #[test]
    fn parse_retry_after_returns_none_when_missing() {
        let h = HeaderMap::new();
        assert_eq!(parse_retry_after(&h), None);
    }

    #[test]
    fn parse_retry_after_returns_none_when_unparseable() {
        let h = hm(&[("retry-after", "soon-ish")]);
        assert_eq!(parse_retry_after(&h), None);
    }

    #[test]
    fn parse_retry_after_http_date_past_returns_zero() {
        let h = hm(&[("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_millis(0)));
    }

    #[test]
    fn backoff_delay_grows_exponentially() {
        let cfg = RetryConfig {
            max_attempts: 5,
            initial_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(300), // high cap so growth is visible
        };
        // Average out jitter by sampling each attempt several times.
        let mut prev_avg: u128 = 0;
        for attempt in 0..4 {
            let mut total: u128 = 0;
            for _ in 0..20 {
                total += backoff_delay(attempt, &cfg).as_millis();
            }
            let avg = total / 20;
            assert!(
                avg >= prev_avg,
                "attempt {attempt}: avg {avg}ms should be >= prev {prev_avg}ms"
            );
            prev_avg = avg;
        }
    }

    #[test]
    fn backoff_delay_caps_at_max() {
        let cfg = RetryConfig {
            max_attempts: 10,
            initial_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
        };
        // attempt=20 would be 2^20 seconds raw; must clamp to max_delay
        // (post-jitter may shave a tiny bit, but it cannot exceed it).
        for _ in 0..50 {
            let d = backoff_delay(20, &cfg);
            assert!(
                d <= cfg.max_delay,
                "delay {:?} exceeded cap {:?}",
                d,
                cfg.max_delay
            );
        }
    }

    #[test]
    fn backoff_delay_has_jitter() {
        let cfg = RetryConfig::default();
        // Sample 30 times; at least two values should differ (jitter present).
        let mut samples = Vec::new();
        for _ in 0..30 {
            samples.push(backoff_delay(2, &cfg).as_millis());
            // Sleep a tiny bit so system-clock nanos differ between samples.
            std::thread::sleep(Duration::from_millis(1));
        }
        let unique: std::collections::HashSet<_> = samples.iter().collect();
        assert!(
            unique.len() > 1,
            "expected jitter to produce varying delays"
        );
    }
}
