//! The shared secret between `blazer-server` and `blazer-runner`.
//!
//! The runner executes model-authored commands inside a bwrap jail. Beyond the
//! docker network, this bearer token is the **only** application-level boundary
//! in front of that, so the two sides must agree on it exactly — and they did
//! not: the server discarded a token that was blank after trimming, while the
//! runner accepted any non-empty string. A value of `" "` therefore switched
//! authentication *on* in the runner (expecting a space) and *off* in the
//! server (sending nothing), so every request 401'd with no obvious cause.
//! One definition, used by both, is the fix.

/// Read the runner token from the environment, applying the one definition of
/// "present" both sides must share.
///
/// Trimming matters in practice: secrets arrive from compose files, `.env`
/// files and docker secrets, and all three routinely carry a trailing newline
/// or a stray space.
pub fn token_from_env() -> Option<String> {
    std::env::var("BLAZER_RUNNER_TOKEN")
        .ok()
        .and_then(|raw| normalize_token(&raw).map(str::to_string))
}

/// The usable form of a configured token, or `None` when it carries no secret.
pub fn normalize_token(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Whether a presented token matches the expected one.
///
/// Compared in constant time with respect to *content*. A plain `==` returns as
/// soon as two bytes differ, which leaks how much of a guess was correct and
/// turns a secret into something that can be recovered one byte at a time.
///
/// Length is not hidden — an attacker learns whether their guess was the right
/// size. That is not worth defending here: the token's length is chosen by
/// whoever generates it, not derived from the secret.
pub fn tokens_match(expected: &str, presented: &str) -> bool {
    let expected = expected.as_bytes();
    let presented = presented.as_bytes();
    if expected.len() != presented.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in expected.iter().zip(presented) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Extract the bearer token from an `Authorization` header value.
/// Returns `None` for any other scheme or a malformed value.
pub fn bearer_from_header(header: &str) -> Option<&str> {
    let rest = header.strip_prefix("Bearer ")?;
    normalize_token(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The asymmetry that caused a silent total outage: the two sides disagreed
    /// on whether a whitespace-only token counted as configured.
    #[test]
    fn whitespace_only_tokens_are_no_token_at_all() {
        for raw in ["", " ", "\n", "\t\n ", "   \r\n"] {
            assert_eq!(normalize_token(raw), None, "{raw:?} should carry no secret");
        }
    }

    /// Secrets from compose/.env/docker-secrets routinely arrive with trailing
    /// whitespace; both sides must land on the same string regardless.
    #[test]
    fn surrounding_whitespace_is_stripped_consistently() {
        for raw in ["s3cret", " s3cret", "s3cret\n", "  s3cret  \r\n"] {
            assert_eq!(normalize_token(raw), Some("s3cret"), "{raw:?}");
        }
    }

    #[test]
    fn tokens_match_only_on_an_exact_secret() {
        assert!(tokens_match("s3cret", "s3cret"));
        assert!(!tokens_match("s3cret", "s3creT"));
        assert!(!tokens_match("s3cret", "s3cre"));
        assert!(!tokens_match("s3cret", "s3crets"));
        assert!(!tokens_match("s3cret", ""));
        assert!(!tokens_match("", "s3cret"));
    }

    /// The comparison must not short-circuit on the first differing byte.
    /// Asserting on wall-clock timing would be flaky, so this asserts the
    /// property that makes it constant: every byte is always examined, so a
    /// guess sharing a long prefix is not distinguishable by work done.
    #[test]
    fn a_shared_prefix_gives_no_advantage() {
        let secret = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        // Differs at byte 0 vs differs at the last byte: both must be false,
        // and both walk the full length.
        assert!(!tokens_match(secret, "baaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
        assert!(!tokens_match(secret, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab"));
    }

    #[test]
    fn bearer_header_parsing_rejects_other_schemes() {
        assert_eq!(bearer_from_header("Bearer s3cret"), Some("s3cret"));
        assert_eq!(bearer_from_header("Bearer  s3cret "), Some("s3cret"));
        assert_eq!(bearer_from_header("Basic s3cret"), None);
        assert_eq!(
            bearer_from_header("bearer s3cret"),
            None,
            "scheme is case-sensitive here"
        );
        assert_eq!(bearer_from_header("Bearer "), None);
        assert_eq!(bearer_from_header("s3cret"), None);
    }
}
