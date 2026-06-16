/// Provider-agnostic error classification.
///
/// Different LLM providers return context-overflow, rate-limit, and auth errors
/// with wildly different shapes (varying HTTP statuses, JSON shapes, message strings).
/// This module gives us a normalized taxonomy so the agent loop can react uniformly.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderErrorKind {
    ContextOverflow,
    RateLimit,
    Auth,
    ServerError,
    Other,
}

const CONTEXT_OVERFLOW_PATTERNS: &[&str] = &[
    "prompt is too long",
    "exceeds the context window",
    "maximum context length",
    "context length is only",
    "exceed the maximum number of tokens",
    "input is too long",
    "input token count",
    "context_length_exceeded",
    "string_above_max_length",
    "tokens limit",
    "token limit",
    "context limit",
    "too many tokens",
    "request too large",
    "max_tokens",
    "exceeds context",
    "exceeds the model",
    "exceeds the model's",
    "exceeded the context",
    "context window",
    "context_window",
    "model's maximum context",
    "reduce the length",
    "reduce your prompt",
    "shorten the prompt",
    "context_too_large",
    "input_too_long",
    "too long for the model",
    "n_ctx",
];

const RATE_LIMIT_PATTERNS: &[&str] = &[
    "rate limit",
    "rate_limit",
    "too many requests",
    "quota exceeded",
    "quota_exceeded",
    "insufficient_quota",
    "throttled",
];

const AUTH_PATTERNS: &[&str] = &[
    "invalid api key",
    "invalid_api_key",
    "authentication failed",
    "unauthorized",
    "forbidden",
    "permission denied",
    "api key not valid",
];

fn matches_any(haystack_lower: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| haystack_lower.contains(p))
}

/// Classify a provider error from optional HTTP status + body/message text.
///
/// Pattern-matching on the message wins over HTTP status alone: a 400 with
/// "exceeds the context window" is an overflow, not a generic bad request.
pub fn classify(http_status: Option<u16>, message: &str) -> ProviderErrorKind {
    let lower = message.to_ascii_lowercase();

    if matches_any(&lower, CONTEXT_OVERFLOW_PATTERNS) {
        return ProviderErrorKind::ContextOverflow;
    }
    if matches_any(&lower, RATE_LIMIT_PATTERNS) {
        return ProviderErrorKind::RateLimit;
    }
    if matches_any(&lower, AUTH_PATTERNS) {
        return ProviderErrorKind::Auth;
    }

    match http_status {
        Some(401) | Some(403) => ProviderErrorKind::Auth,
        Some(429) => ProviderErrorKind::RateLimit,
        Some(413) => ProviderErrorKind::ContextOverflow,
        Some(s) if (500..600).contains(&s) => ProviderErrorKind::ServerError,
        _ => ProviderErrorKind::Other,
    }
}

/// Human-readable label for the error kind, suitable for surfacing to the user.
pub fn describe(kind: ProviderErrorKind) -> &'static str {
    match kind {
        ProviderErrorKind::ContextOverflow => "context window exceeded",
        ProviderErrorKind::RateLimit => "rate limit / quota",
        ProviderErrorKind::Auth => "authentication failed",
        ProviderErrorKind::ServerError => "provider server error",
        ProviderErrorKind::Other => "provider error",
    }
}

/// Whether this error class is worth retrying with the same payload.
///
/// Context overflow and auth are NEVER retryable (will just fail again).
/// Rate limit and server errors ARE retryable with backoff.
pub fn is_retryable(kind: ProviderErrorKind) -> bool {
    matches!(
        kind,
        ProviderErrorKind::RateLimit | ProviderErrorKind::ServerError
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_openai_overflow() {
        assert_eq!(
            classify(
                Some(400),
                "This model's maximum context length is 128000 tokens"
            ),
            ProviderErrorKind::ContextOverflow
        );
    }

    #[test]
    fn detects_anthropic_overflow() {
        assert_eq!(
            classify(
                Some(400),
                "prompt is too long: 250000 tokens > 200000 maximum"
            ),
            ProviderErrorKind::ContextOverflow
        );
    }

    #[test]
    fn detects_llamacpp_overflow() {
        assert_eq!(
            classify(
                Some(500),
                "input is too large to process. increase the physical batch size or n_ctx"
            ),
            ProviderErrorKind::ContextOverflow
        );
    }

    #[test]
    fn rate_limit_by_status_only() {
        assert_eq!(
            classify(Some(429), "too busy"),
            ProviderErrorKind::RateLimit
        );
    }

    #[test]
    fn auth_by_status_only() {
        assert_eq!(classify(Some(401), "no key"), ProviderErrorKind::Auth);
    }

    #[test]
    fn pattern_wins_over_status() {
        // 400 normally falls through to Other, but the body says overflow.
        assert_eq!(
            classify(Some(400), "context length is only 32768 but received 65k"),
            ProviderErrorKind::ContextOverflow
        );
    }

    #[test]
    fn server_error_5xx() {
        assert_eq!(
            classify(Some(503), "service unavailable"),
            ProviderErrorKind::ServerError
        );
    }

    #[test]
    fn overflow_is_not_retryable() {
        assert!(!is_retryable(ProviderErrorKind::ContextOverflow));
    }

    #[test]
    fn rate_limit_is_retryable() {
        assert!(is_retryable(ProviderErrorKind::RateLimit));
        assert!(is_retryable(ProviderErrorKind::ServerError));
    }
}
