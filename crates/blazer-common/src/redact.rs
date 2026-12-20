//! Redacting credentials out of URLs before they reach a log.
//!
//! A URL that carries a credential — `?token=…`, `?api_key=…`,
//! `https://user:pass@host/…` — is safe to dial and unsafe to print. The TUI
//! log is a file a person hands to somebody else for diagnosis, so anything
//! credential-shaped in it is a leak. This module is the one place that takes
//! them out.
//!
//! What stays is what is worth reading: the scheme, the host, the path, and
//! the *names* of the query parameters. What goes is every value of a
//! parameter whose name says "credential", the password half of `user:pass@`,
//! and the fragment (nobody's business in a log, and can carry a token too).

/// Query parameter names whose value is always a credential. Matched
/// case-insensitively against the part before `=`.
const SECRET_QUERY_KEYS: &[&str] = &[
    "token",
    "access_token",
    "refresh_token",
    "api_key",
    "apikey",
    "key",
    "auth",
    "authorization",
    "password",
    "passwd",
    "secret",
    "client_secret",
    "client_id",
    "signature",
    "sig",
    "credential",
    "credentials",
    "bearer",
    "session",
    "session_id",
];

/// The marker a redacted value is replaced with.
pub const REDACTED: &str = "[redacted]";

/// A URL with its credentials taken out, safe for a log or an error message.
///
/// Query parameters whose name is not in [`SECRET_QUERY_KEYS`] keep their
/// value whole — `?surface=tui&model=k2` survives untouched. A URL with no
/// credentials comes back exactly as it went in.
pub fn redact_url(url: &str) -> String {
    // A fragment is nobody's business in a log, and can carry a token itself.
    let url = url.split('#').next().unwrap_or(url);
    let (without_query, query) = match url.split_once('?') {
        Some((head, query)) => (head, Some(query)),
        None => (url, None),
    };
    let (scheme, rest) = match without_query.split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, without_query),
    };
    // The authority ends at the first path separator.
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, ""),
    };
    // `user:pass@host` — the password half is a credential; a bare userinfo
    // is a token as often as it is a name, so it goes too.
    let authority = match authority.rsplit_once('@') {
        Some((userinfo, host)) => {
            let masked = match userinfo.split_once(':') {
                Some((user, _password)) => format!("{user}:{REDACTED}"),
                None => REDACTED.to_string(),
            };
            format!("{masked}@{host}")
        }
        None => authority.to_string(),
    };

    let mut out = String::with_capacity(url.len());
    if let Some(scheme) = scheme {
        out.push_str(scheme);
        out.push_str("://");
    }
    out.push_str(&authority);
    out.push_str(path);
    if let Some(query) = query {
        out.push('?');
        for (index, pair) in query.split('&').enumerate() {
            if index > 0 {
                out.push('&');
            }
            if pair.is_empty() {
                continue;
            }
            match pair.split_once('=') {
                Some((name, value)) => {
                    out.push_str(name);
                    out.push('=');
                    if is_secret_key(name) {
                        out.push_str(REDACTED);
                    } else {
                        out.push_str(value);
                    }
                }
                // A bare word in the query — no `=` — is treated as suspect.
                None => {
                    if is_secret_key(pair) {
                        out.push_str(REDACTED);
                    } else {
                        out.push_str(pair);
                    }
                }
            }
        }
    }
    out
}

/// Whether a query parameter name always carries a credential.
fn is_secret_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SECRET_QUERY_KEYS
        .iter()
        .any(|key| lower == *key || lower.ends_with(&format!("_{key}")) || lower.ends_with(&format!("-{key}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The case from the lote: the remote-link URL carries the access token
    /// in the query, and it must not reach the log whole.
    #[test]
    fn a_token_in_the_query_is_redacted_and_the_rest_survives() {
        let url = "wss://blazer.example.com/ws/remote/owner?token=blazer_abc123xyz";
        let out = redact_url(url);
        assert!(!out.contains("blazer_abc123xyz"), "leaked: {out}");
        assert!(
            out.contains("token=[redacted]"),
            "the parameter name stays: {out}"
        );
        assert!(
            out.starts_with("wss://blazer.example.com/ws/remote/owner?"),
            "host and path stay: {out}"
        );
    }

    #[test]
    fn every_secret_query_key_is_redacted() {
        for key in [
            "token",
            "access_token",
            "refresh_token",
            "api_key",
            "apiKey",
            "key",
            "auth",
            "authorization",
            "password",
            "secret",
            "client_secret",
        ] {
            let url = format!("https://h.example.com/p?{key}=s3cret-value&x=1");
            let out = redact_url(&url);
            assert!(
                !out.contains("s3cret-value"),
                "{key} leaked: {out}"
            );
            assert!(out.contains("x=1"), "{key}: the other param stays: {out}");
        }
    }

    #[test]
    fn a_password_in_the_authority_is_redacted() {
        let out = redact_url("https://user:s3cret@host.example.com/path");
        assert!(!out.contains("s3cret"), "leaked: {out}");
        assert!(out.contains("user:[redacted]@host.example.com"), "{out}");
    }

    #[test]
    fn a_bare_userinfo_is_redacted() {
        let out = redact_url("https://tokenvalue@host.example.com/path");
        assert!(!out.contains("tokenvalue"), "leaked: {out}");
        assert!(out.contains("[redacted]@host.example.com"), "{out}");
    }

    #[test]
    fn a_fragment_is_dropped() {
        let out = redact_url("https://h.example.com/p?x=1#token=abc");
        assert!(!out.contains('#'), "fragment stays: {out}");
        assert!(!out.contains("abc"), "fragment token leaked: {out}");
    }

    /// What is not a secret stays byte-for-byte equal.
    #[test]
    fn a_url_with_no_secrets_is_untouched() {
        for url in [
            "https://api.example.com/v1/models",
            "ws://192.168.1.10:8181/ws/chat",
            "https://h.example.com/p?surface=tui&model=k2&stream=true",
            "wss://blazer.example.com/ws/remote/owner",
        ] {
            assert_eq!(redact_url(url), url, "changed: {url}");
        }
    }

    #[test]
    fn a_secret_key_with_a_suffix_is_caught() {
        // `x-api-key` and `auth_token` are credential-shaped too.
        let out = redact_url("https://h.example.com/p?x-api-key=abc&auth_token=def&ok=1");
        assert!(!out.contains("abc"), "leaked: {out}");
        assert!(!out.contains("def"), "leaked: {out}");
        assert!(out.contains("ok=1"), "{out}");
    }

    #[test]
    fn several_secret_params_in_one_url() {
        let out = redact_url(
            "wss://h.example.com/ws?token=aaa&surface=tui&api_key=bbb&model=k2",
        );
        assert!(!out.contains("aaa"), "leaked: {out}");
        assert!(!out.contains("bbb"), "leaked: {out}");
        assert!(out.contains("surface=tui"), "{out}");
        assert!(out.contains("model=k2"), "{out}");
    }
}
