/// Provider-agnostic error classification.
///
/// Different LLM providers return context-overflow, rate-limit, and auth errors
/// with wildly different shapes (varying HTTP statuses, JSON shapes, message strings).
/// This module gives us a normalized taxonomy so the agent loop can react uniformly.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderErrorKind {
    ContextOverflow,
    /// The provider refused the request because the HTTP BODY was too big
    /// (bytes), not because the conversation ran out of context tokens.
    /// Images travel base64-encoded and do not count as tokens, so the two
    /// look identical at the status line and need opposite reactions:
    /// compacting the text cannot fix a body made heavy by attachments.
    RequestTooLarge,
    /// The provider accepted the request and never began answering: the
    /// first-byte limit cut it. Its own case because its own retry — the
    /// payload is fine, the provider was slow, and asking again usually works
    /// (18-11). Recognised by the stream guard's mark, never by prose.
    FirstByteStall,
    RateLimit,
    Auth,
    ServerError,
    /// The account behind the key has no money left (HTTP 402). Its own case
    /// because it is neither a rate limit (waiting does not help) nor a bad
    /// key (the credential is fine): what the person has to do is top up or
    /// change provider, and the message has to say so.
    InsufficientBalance,
    /// The subscription's window is spent (`usage_limit_reached`, or
    /// `usage_not_included` for an account the plan does not cover). A 429
    /// like any other on the wire, and the opposite of one in what it means:
    /// waiting does not refill it, and no amount of retrying will. Its own
    /// case because the person needs the hour it comes back — which the
    /// provider sends with the refusal — instead of five backoffs and a JSON
    /// body (03-12, ChatGPT).
    SubscriptionLimit,
    /// The API key itself has spent its own limit. The same HTTP 402 as an
    /// empty account, and the opposite answer: the balance is fine, and what
    /// has to move is the key's cap (10-12, OpenRouter). Its own case because
    /// the person was told to top up an account that was not the problem.
    KeyLimit,
    Other,
}

/// What [`describe`] calls [`ProviderErrorKind::KeyLimit`].
///
/// It is both the label and one of the phrases [`classify`] looks for: the agent
/// loop classifies from the text alone, and by the time it reads a message this
/// module wrote, the JSON that carried `metadata.limit_source` has already been
/// replaced by this label (see [`without_the_json_body`]). Matching Blazer's own
/// label is a contract, not a guess at a provider's prose.
const KEY_LIMIT_LABEL: &str = "provider key limit";

/// Wording providers use when they mean "this HTTP body is too big", the
/// 2026-11-11 case being OpenCode Go's "Failed to buffer the request body:
/// length limit exceeded".
const REQUEST_BODY_TOO_LARGE_PATTERNS: &[&str] = &[
    // Not a bare "request body": "invalid request body" is a 400 about the
    // shape of the JSON, and lightening images cannot fix that.
    "length limit exceeded",
    "payload too large",
    "entity too large",
    "body too large",
];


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
    // DashScope / Qwen, on any status: "400 InvalidParameter: Range of input
    // length should be [1, 983616]". The upper bound varies per model, the
    // wording does not. Without it a 413 carrying this text had no token word
    // to match, and with an image in the request it was read as a body-size
    // problem — the 2026-11-13 case, where the real cause was a 463,7 k-token
    // history against a 262 k window (see encargo 35).
    "range of input length should be",
    // llama-server, a slot that is too small: "request (140025 tokens) exceeds
    // the available context size (100096 tokens), try increasing it", type
    // `exceed_context_size_error`. With fixed slots (05-12) it is the answer a
    // turn that outgrew its slot gets.
    "exceeds the available context",
    "exceed_context_size_error",
];

const RATE_LIMIT_PATTERNS: &[&str] = &[
    "rate limit",
    "rate_limit",
    "too many requests",
    "quota exceeded",
    "quota_exceeded",
    "insufficient_quota",
    "throttled",
    // The code ChatGPT puts in a `response.failed` / `event: error` when it
    // wants the client to back off. Codex reads it as a rate limit too
    // (`codex-api/src/sse/responses_error.rs:76-83`) and honours the delay the
    // message names.
    "slow_down",
];

/// A connection that dropped mid-answer, wherever the drop happened: between
/// a gateway and its model (LiteLLM's "APIConnectionError", aiohttp's
/// "Response payload is not completed") or between Blazer and the provider.
/// Transient by nature, whatever status the text happens to carry.
const CONNECTION_DROP_PATTERNS: &[&str] = &[
    "apiconnectionerror",
    "response payload is not completed",
    "transferencodingerror",
    "error decoding response body",
    "connection reset",
    "connection closed before message completed",
    "incomplete message",
    "unexpected eof",
    "broken pipe",
    // A stream the provider ended with nothing, or with finish_reason
    // "error" (Mistral, 2026-11-26): a passing failure, retried like a drop.
    "the stream closed with nothing",
    "finish reason: error",
    "finish_reason: error",
];

/// The codes that mean "this account may not spend any more of this window
/// right now", which retrying cannot change.
///
/// The first two are Codex's terminal ones (`codex-api`'s
/// `parse_terminal_provider_error` → `ApiError::UsageNotIncluded` /
/// `usage_limit_reached`). The two `subscription_sharing_*` codes are the plan's
/// shared window — what a ChatGPT subscription answers once it is spent, and
/// what `docs/guides/chatgpt-subscription.md` already called «the plan's window
/// is spent». They arrived as a 429 whose words are "usage limit", so before
/// this they were read as a rate limit: five retries and «wait a moment», with
/// no hour (lote 208). opencode lists the same two as non-retryable
/// (`packages/core/src/plugin/provider/chatgpt.ts`).
const SUBSCRIPTION_LIMIT_PATTERNS: &[&str] = &[
    "usage_limit_reached",
    "usage_not_included",
    "subscription_sharing_usage_limit_exceeded",
    "subscription_sharing_workplace_individual_usage_limit_exceeded",
];

/// Machine codes that name the request itself as wrong, checked before the
/// transient words below.
///
/// A `response.failed` carries its reason in `error.code`, and the prose
/// beside a terminal code is sometimes OpenAI's generic 500 sentence ("An
/// error occurred while processing your request"). Reading that as transient
/// spends five backoffs on a payload that will never fit or never parse.
/// Codex decides on the code, never on the sentence
/// (`codex-api/src/error.rs:97-208`).
const TERMINAL_CODE_PATTERNS: &[&str] = &[
    "invalid_request_error",
    "invalid_prompt",
    "invalid_value",
    "missing_required_parameter",
    "unsupported_value",
    "model_not_found",
];

/// Codes for a provider-side failure that asking again fixes.
///
/// ChatGPT sends these inside a 200 as `response.failed`, so no HTTP status is
/// there to classify them by; before this, none of them matched a pattern and
/// the turn died on an overload that clears in seconds. Codex marks every
/// non-terminal `response.failed` retryable
/// (`codex-api/src/sse/responses_error.rs:55-93`).
const TRANSIENT_SERVER_PATTERNS: &[&str] = &["server_error", "server_is_overloaded"];

/// The same class worded as prose, with no code beside it. Checked later than
/// the terminal codes and after the 400/422 branch, because it is the least
/// specific thing a provider can say.
const TRANSIENT_SERVER_PROSE: &[&str] = &["an error occurred while processing your request"];

const AUTH_PATTERNS: &[&str] = &[
    "invalid api key",
    "invalid_api_key",
    "authentication failed",
    "unauthorized",
    "forbidden",
    "permission denied",
    "api key not valid",
];

/// The subset of `AUTH_PATTERNS` specific enough to outrank a bare 403.
///
/// "forbidden" and "permission denied" are what an edge throttle actually
/// says, so they cannot be allowed to decide the kind on their own — see the
/// 403 branch in `classify`.
const AUTH_KEY_PATTERNS: &[&str] = &[
    "invalid api key",
    "invalid_api_key",
    "api key not valid",
    "authentication failed",
    "unauthorized",
    "invalid token",
    // OpenAI: "Incorrect API key provided: sk-…"
    "incorrect api key",
    // Anthropic: "invalid x-api-key"
    "invalid x-api-key",
    // OpenRouter: "No auth credentials found"
    "no auth credentials",
    // Anthropic 403 `permission_error`: "Your API key does not have
    // permission to use the specified resource." Retrying cannot fix it, and
    // calling it a rate limit sent the person waiting for nothing.
    "does not have permission",
    "permission_error",
];

/// The first "http NNN" in an error text (lowercased), if any.
fn status_in_text(lower: &str) -> Option<u16> {
    let tail = lower.split_once("http ")?.1;
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    (digits.len() == 3).then(|| digits.parse().ok()).flatten()
}

fn matches_any(haystack_lower: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| haystack_lower.contains(p))
}

/// The meter OpenRouter says ran out, from `error.metadata.limit_source`: the
/// account's money (`openrouter_credits`) or the key's own cap
/// (`openrouter_key_limit`). Only the key is a [`ProviderErrorKind::KeyLimit`].
///
/// The field rides inside a JSON document that may arrive as a whole body, as a
/// document a router escaped once more, or as the label Blazer already wrote
/// into the text — the three readers below, in that order.
fn names_the_key_limit(lower: &str, message: &str) -> bool {
    if lower.contains(KEY_LIMIT_LABEL) {
        return true;
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(message.trim()) {
        if let Some(source) = value
            .get("error")
            .and_then(|error| error.get("metadata"))
            .and_then(|metadata| metadata.get("limit_source"))
            .and_then(serde_json::Value::as_str)
        {
            return source.to_ascii_lowercase().contains("key");
        }
    }
    // A body a router wrapped in its own message, or one that was cut: the
    // field is still readable as text once the escapes are gone.
    let flat = message.replace('\\', "");
    let marker = "\"limit_source\"";
    flat.match_indices(marker)
        .filter_map(|(at, _)| {
            let value = flat[at + marker.len()..]
                .trim_start_matches(['"', ':', '=', ' '])
                .strip_prefix('"')?;
            Some(value[..value.find('"')?].to_ascii_lowercase())
        })
        .any(|source| source.contains("key"))
}

/// Classify a provider error from optional HTTP status + body/message text.
///
/// Pattern-matching on the message wins over HTTP status alone: a 400 with
/// "exceeds the context window" is an overflow, not a generic bad request.
pub fn classify(http_status: Option<u16>, message: &str) -> ProviderErrorKind {
    classify_with_attachments(http_status, message, false)
}

/// Same as [`classify`], with the one fact the text cannot carry: whether the
/// request has attachments. A bare 413 is ambiguous — providers use it both
/// for "context window full" and for "the HTTP body is too big" — and the
/// presence of images is the only local evidence that separates them.
///
/// An explicit token/context phrase always wins: providers word a full window
/// as 413 too, and those must still compact.
pub fn classify_with_attachments(
    http_status: Option<u16>,
    message: &str,
    has_attachments: bool,
) -> ProviderErrorKind {
    let lower = message.to_ascii_lowercase();
    // A first-byte stall is decided by the stream guard's mark, before any
    // word is read: its prose is written to avoid every classifier phrase, and
    // no provider can produce the mark (18-11).
    if crate::stream_guard::is_first_byte_stall(message) {
        return ProviderErrorKind::FirstByteStall;
    }
    // Same channel, same reason: a stream that started answering and went
    // quiet is cut by the guard, and asking again is what Codex does with it
    // (`model-provider-info/src/lib.rs:74-75`). It is a server-side failure of
    // the connection, not the payload.
    if crate::stream_guard::is_mid_stream_silence(message) {
        return ProviderErrorKind::ServerError;
    }
    // The agent loop classifies from the error text alone: the status code does
    // not travel with `StreamEvent::Error`. Every client writes it into the text
    // ("HTTP 503 (…): …"), so read it back. Without this a 502/503/504 matched
    // no pattern, came out as `Other`, and was never retried.
    let http_status = http_status.or_else(|| status_in_text(&lower));

    // Bytes before tokens, but only when the body is unambiguous. "request body
    // too large for the context window" carries both kinds of wording and is a
    // genuine overflow; the exact 2026-11-11 failure
    // ("Failed to buffer the request body: length limit exceeded") carries none
    // of the token/context phrases and is about bytes.
    // "request body" alone only counts under a 413: "HTTP 400: invalid request
    // body" is about the shape of the JSON, not its weight.
    let body_wording = matches_any(&lower, REQUEST_BODY_TOO_LARGE_PATTERNS)
        || (http_status == Some(413) && lower.contains("request body"));
    if body_wording && !matches_any(&lower, CONTEXT_OVERFLOW_PATTERNS)
    {
        return ProviderErrorKind::RequestTooLarge;
    }
    if matches_any(&lower, CONTEXT_OVERFLOW_PATTERNS) {
        return ProviderErrorKind::ContextOverflow;
    }
    // Before the rate-limit patterns and before the status: a spent
    // subscription arrives as a 429 and must not be read as one. `quota
    // exceeded` and `insufficient_quota` stay rate limits — those are meters.
    if matches_any(&lower, SUBSCRIPTION_LIMIT_PATTERNS) {
        return ProviderErrorKind::SubscriptionLimit;
    }
    // The key's own cap, before the rate-limit words and long before the bare
    // 402 below: OpenRouter says "Key limit exceeded" beside `metadata`, and a
    // body about the limit of a key is not a body about a meter that refills
    // (10-12).
    if names_the_key_limit(&lower, message) {
        return ProviderErrorKind::KeyLimit;
    }
    // A code that names the request as wrong outranks the transient words
    // below: a `response.failed` with a terminal code may carry OpenAI's
    // generic 500 sentence as its message, and reading that as transient would
    // spend the backoff budget on a payload no retry can fix.
    if matches_any(&lower, TERMINAL_CODE_PATTERNS) {
        return ProviderErrorKind::Other;
    }
    if matches_any(&lower, RATE_LIMIT_PATTERNS) {
        return ProviderErrorKind::RateLimit;
    }
    if matches_any(&lower, CONNECTION_DROP_PATTERNS)
        || matches_any(&lower, TRANSIENT_SERVER_PATTERNS)
    {
        return ProviderErrorKind::ServerError;
    }

    // 403 from a gateway is a throttle as often as it is a refusal, and the
    // providers that throttle say so. PrimaLabs: the per-IP limit "can return a
    // 429 (or, at the network edge, a 403)". A bare 403 arrived here as Auth,
    // which is not retryable, so an edge throttle killed the turn outright and
    // the person read "authentication failed" for a request whose key was
    // fine.
    //
    // Only a body that names the credential outranks the status. "forbidden" and
    // "permission denied" deliberately do not count: they are what a throttled
    // edge sends, and leaving them in `AUTH_KEY_PATTERNS` would put this branch
    // straight back where it started.
    //
    // Wrong guess cost: a genuinely forbidden request gets retried up to
    // MAX_RATE_LIMIT_RETRIES times (~30s) instead of failing at once. Bounded,
    // and cheaper than killing a turn that would have worked.
    // A body that names the credential is a credential problem, whatever the
    // status. Checked first: the 403 branch below only asks whether it names
    // the key, and a key-naming phrase missing from `AUTH_PATTERNS` then fell
    // through to `Some(403) => RateLimit`.
    if matches_any(&lower, AUTH_KEY_PATTERNS) {
        return ProviderErrorKind::Auth;
    }
    if http_status == Some(403) {
        return ProviderErrorKind::RateLimit;
    }
    // 400 and 422 are about the request's shape. Their bodies quote validator
    // codes like Mistral's `extra_forbidden`, and the loose words below
    // ("forbidden") then read a malformed request as a bad key. A body that
    // names the key was already caught by AUTH_KEY_PATTERNS above.
    if matches!(http_status, Some(400) | Some(422)) {
        return ProviderErrorKind::Other;
    }

    if matches_any(&lower, AUTH_PATTERNS) {
        return ProviderErrorKind::Auth;
    }

    // The generic 500 sentence, with no code beside it: last of the text
    // checks, so no specific class above loses to it and a 400/422 body never
    // reaches it.
    if matches_any(&lower, TRANSIENT_SERVER_PROSE) {
        return ProviderErrorKind::ServerError;
    }

    match http_status {
        // 401 is unambiguously a credential problem. 403 is not, once we are
        // here: AUTH_PATTERNS was checked above, so this body is not claiming a
        // bad key. Gateways that rate limit at the edge answer 403 rather than
        // 429, and providers document it — PrimaLabs: the per-IP limit "can
        // return a 429 (or, at the network edge, a 403)". Classifying that as
        // Auth made it non-retryable, so an edge throttle killed the turn
        // outright instead of backing off, and the person saw
        // "authentication failed" for a request whose key was fine.
        //
        // The cost when this guess is wrong: a genuinely forbidden request is
        // retried up to MAX_RATE_LIMIT_RETRIES times (~30s of backoff) before
        // failing, instead of failing at once. Bounded, and much cheaper than
        // the alternative of killing a turn that would have worked.
        Some(402) => ProviderErrorKind::InsufficientBalance,
        Some(401) => ProviderErrorKind::Auth,
        Some(403) => ProviderErrorKind::RateLimit,
        Some(429) => ProviderErrorKind::RateLimit,
        // A bare 413 could be either. With images in the request, bytes are
        // the far more likely cause: an image contributes no tokens but its
        // base64 body can be megabytes. Without images, keep the old answer so
        // text-only overflows still compact.
        Some(413) => {
            if has_attachments {
                ProviderErrorKind::RequestTooLarge
            } else {
                ProviderErrorKind::ContextOverflow
            }
        }
        Some(s) if (500..600).contains(&s) => ProviderErrorKind::ServerError,
        _ => ProviderErrorKind::Other,
    }
}

/// Human-readable label for the error kind, suitable for surfacing to the user.
pub fn describe(kind: ProviderErrorKind) -> &'static str {
    match kind {
        ProviderErrorKind::ContextOverflow => "context window exceeded",
        ProviderErrorKind::RequestTooLarge => "request body too large",
        ProviderErrorKind::FirstByteStall => "no first byte from the provider",
        ProviderErrorKind::RateLimit => "rate limit / quota",
        ProviderErrorKind::SubscriptionLimit => "subscription window spent",
        ProviderErrorKind::KeyLimit => KEY_LIMIT_LABEL,
        ProviderErrorKind::InsufficientBalance => "provider balance exhausted",
        ProviderErrorKind::Auth => "authentication failed",
        ProviderErrorKind::ServerError => "provider server error",
        ProviderErrorKind::Other => "provider error",
    }
}

/// Every class, so a surface can walk them without a list of its own.
pub const ALL_KINDS: [ProviderErrorKind; 10] = [
    ProviderErrorKind::ContextOverflow,
    ProviderErrorKind::RequestTooLarge,
    ProviderErrorKind::FirstByteStall,
    ProviderErrorKind::RateLimit,
    ProviderErrorKind::SubscriptionLimit,
    ProviderErrorKind::KeyLimit,
    ProviderErrorKind::InsufficientBalance,
    ProviderErrorKind::Auth,
    ProviderErrorKind::ServerError,
    ProviderErrorKind::Other,
];

/// The catalogue key a surface translates for [`describe`]'s label.
///
/// `describe` is what travels in the message and what the classifier reads
/// back, so it stays in one language; the sentence the person reads is theirs
/// (decision of 11-12, 17.1). The TUI has the words in its `.ftl`, the web in
/// its `i18n.ts`, and this crate decides neither — it names the key and both
/// surfaces translate the same one.
pub fn label_key(kind: ProviderErrorKind) -> &'static str {
    match kind {
        ProviderErrorKind::ContextOverflow => "provider-error-label-context",
        ProviderErrorKind::RequestTooLarge => "provider-error-label-request-too-large",
        ProviderErrorKind::FirstByteStall => "provider-error-label-no-first-byte",
        ProviderErrorKind::RateLimit => "provider-error-label-rate-limit",
        ProviderErrorKind::SubscriptionLimit => "provider-error-label-subscription",
        ProviderErrorKind::KeyLimit => "provider-error-label-key-limit",
        ProviderErrorKind::InsufficientBalance => "provider-error-label-balance",
        ProviderErrorKind::Auth => "provider-error-label-auth",
        ProviderErrorKind::ServerError => "provider-error-label-server",
        ProviderErrorKind::Other => "provider-error-label-other",
    }
}

/// The catalogue key a surface translates for [`advice`]'s sentence, `None`
/// where that function has none: the provider's own words are the whole answer.
///
/// The rate limit has two wordings — the wait is named when the provider named
/// one, and the key says which — so the caller translates the same thing the
/// person would have read here, in their own language.
pub fn advice_key(kind: ProviderErrorKind, message: &str) -> Option<&'static str> {
    match kind {
        ProviderErrorKind::InsufficientBalance => Some("provider-error-advice-balance"),
        ProviderErrorKind::KeyLimit => Some("provider-error-advice-key-limit"),
        ProviderErrorKind::RateLimit => Some(match advice_wait_secs(kind, message) {
            Some(_) => "provider-error-advice-rate-limit-wait",
            None => "provider-error-advice-rate-limit",
        }),
        ProviderErrorKind::RequestTooLarge => Some("provider-error-advice-request-too-large"),
        ProviderErrorKind::ContextOverflow => Some("provider-error-advice-context"),
        _ => None,
    }
}

/// The wait [`advice_key`]'s rate-limit sentence interpolates, when the
/// provider named one. `None` everywhere else.
pub fn advice_wait_secs(kind: ProviderErrorKind, message: &str) -> Option<u64> {
    if kind != ProviderErrorKind::RateLimit {
        return None;
    }
    crate::retry::parse_retry_after_in_body(message).map(|wait| wait.as_secs().max(1))
}

/// `message` without the label [`describe`] wrote: `HTTP 429: …` instead of
/// `HTTP 429 (rate limit / quota): …`.
///
/// Removing our own mark, not reading a provider's prose: the string compared
/// against is the one this module writes.
pub fn without_our_label(message: &str) -> String {
    let mut text = message.to_string();
    for kind in ALL_KINDS {
        let label = format!(" ({})", describe(kind));
        if text.contains(&label) {
            text = text.replace(&label, "");
        }
    }
    text
}

/// `message` without the advice [`advice`] appended: the sentence this module
/// wrote, matched whole. Everything else is left alone, including a provider's
/// own trailing paragraph.
pub fn without_our_advice(message: &str) -> String {
    for kind in ALL_KINDS {
        if let Some(advice) = advice(kind, message) {
            let tail = format!("\n\n{advice}");
            if message.ends_with(&tail) {
                return message[..message.len() - tail.len()].to_string();
            }
        }
    }
    message.to_string()
}

/// What the person can do about a class their prompt cannot fix. `None` when
/// the provider's own words already say everything (`describe` is the label,
/// this is the instruction).
///
/// The rate limit names the seconds the provider asked for, when it said them:
/// `retry_hint_prefix` writes the header's `Retry-After` in front of the body as
/// `Retry in Ns.`, and `parse_retry_after_in_body` reads it back. By the time
/// this is asked the loop has already spent its retries, so the bare 429 is no
/// longer enough — the person needs the two ways out, wait or change model.
///
/// A request that is too large has two causes that do not get the same fix, so
/// the two readings of a 413 say different things: a body of bytes is lightened
/// by dropping attachments (images travel base64-encoded and are not tokens,
/// so compacting the text cannot help), and a full window is compacted. Both
/// name the order the person can type, `/compact`; the old text said
/// `/session compact`, and no order is named `/session` (04-12).
///
/// Auth, server errors and first-byte stalls keep saying nothing: the provider
/// names the problem and the loop already retried what could be retried, so a
/// sermon there is noise on top of a message that is already complete.
///
/// Two languages in one string, like the reviewer's block reason: the TUI and
/// the web show the same text, and neither translates what the core writes.
pub fn advice(kind: ProviderErrorKind, message: &str) -> Option<String> {
    match kind {
        ProviderErrorKind::InsufficientBalance => Some(
            "El saldo de la cuenta del proveedor está agotado: recárgala, o elige otro \
             proveedor o modelo con /model. Reintentar no lo arregla. / The provider account \
             is out of balance: top it up, or pick another provider or model with /model. \
             Retrying does not fix it."
                .to_string(),
        ),
        ProviderErrorKind::KeyLimit => Some(
            "El tope de gasto de esta clave está agotado, no el saldo de la cuenta: sube o \
             reinicia el tope de la clave en el panel del proveedor, o usa otra clave o \
             modelo con /model. Reintentar no lo arregla. / This key's own spend limit is \
             spent, not the account's balance: raise or reset the key's limit in the \
             provider's panel, or use another key or model with /model. Retrying does not \
             fix it."
                .to_string(),
        ),
        ProviderErrorKind::RateLimit => {
            let wait = crate::retry::parse_retry_after_in_body(message)
                .map(|wait| wait.as_secs().max(1));
            Some(match wait {
                Some(secs) => format!(
                    "El proveedor limita el ritmo: espera {secs} s o cambia de modelo con /model. \
                     / The provider is rate-limiting: wait {secs} s, or switch model with /model."
                ),
                None => "El proveedor limita el ritmo: espera un poco o cambia de modelo con \
                         /model. / The provider is rate-limiting: wait a moment, or switch model \
                         with /model."
                    .to_string(),
            })
        }
        ProviderErrorKind::RequestTooLarge => Some(
            "La petición es demasiado grande para el proveedor: quita adjuntos (las imágenes \
             viajan dentro de la petición y no cuentan como tokens, así que compactar el texto \
             no lo arregla); si aun así no cabe, compacta con /compact. / The request is too \
             large for the provider: drop attachments (images travel inside the request and do \
             not count as tokens, so compacting the text cannot fix it); if it still does not \
             fit, compact with /compact."
                .to_string(),
        ),
        ProviderErrorKind::ContextOverflow => Some(
            "La sesión no cabe en la ventana del proveedor: compacta con /compact o abre otra. \
             / The session does not fit the provider's window: compact with /compact or open \
             another one."
                .to_string(),
        ),
        _ => None,
    }
}

/// When a spent subscription comes back, and how long its window is.
///
/// Three facts, from three places, because no provider says all of them in
/// one: the body may carry `resets_in_seconds` (ChatGPT's `usage_limit_reached`
/// does) or an absolute `resets_at`; the response's own window headers —
/// `x-codex-primary-reset-at`, `x-codex-primary-window-minutes` — carry the
/// same answer for a body that stays silent, and `responses.rs` writes them
/// into the refusal as Blazer's `[reset_at=… window=…]` marker.
///
/// All of them optional: a refusal that says none of it still says the window
/// is spent, which is the part that stops the retries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubscriptionWindow {
    /// The instant it comes back, as an epoch.
    pub resets_at: Option<i64>,
    /// The same thing counted from now, which is what a body usually says.
    pub resets_in_seconds: Option<u64>,
    /// How long the window is, in minutes (300 for the 5 h one, 10080 weekly).
    pub minutes: Option<u32>,
}

/// Read the window out of an error text.
///
/// `resets_in_seconds` first: a provider that says both means the relative
/// figure, and it is the one a clock cannot get wrong. Then Blazer's own
/// marker, then the provider's JSON field.
pub fn subscription_window(message: &str) -> SubscriptionWindow {
    let lower = message.to_ascii_lowercase();
    SubscriptionWindow {
        resets_in_seconds: number_after(&lower, "resets_in_seconds")
            .filter(|seconds| *seconds >= 0)
            .map(|seconds| seconds as u64),
        resets_at: number_after(&lower, "reset_at=").or_else(|| number_after(&lower, "resets_at")),
        minutes: number_after(&lower, "window=")
            .filter(|minutes| *minutes > 0)
            .map(|minutes| minutes as u32),
    }
}

/// The same window, read off an error object's own fields.
///
/// This is the relay's shape (`{"error": {"type": "usage_limit_reached",
/// "resets_at": …, "resets_in_seconds": …, "window_minutes": …}}`), typed so a
/// client does not have to parse the prose that travels beside it — the prose
/// being a provider's JSON body with no stable shape (03-12). `None` when the
/// object names none of the three: a document that says nothing must not read
/// as "the window is zero".
pub fn subscription_window_from_object(object: &serde_json::Value) -> Option<SubscriptionWindow> {
    let field = |name: &str| object.get(name).filter(|value| !value.is_null());
    let window = SubscriptionWindow {
        resets_at: field("resets_at").and_then(serde_json::Value::as_i64),
        resets_in_seconds: field("resets_in_seconds").and_then(serde_json::Value::as_u64),
        minutes: field("window_minutes")
            .and_then(serde_json::Value::as_u64)
            .filter(|minutes| *minutes > 0)
            .map(|minutes| minutes as u32),
    };
    (window != SubscriptionWindow::default()).then_some(window)
}

/// [`subscription_window`] in the form every reader of a message already
/// understands: `[resets_in_seconds=… reset_at=… window=…]`, only the parts
/// that are known.
///
/// The same markers `responses.rs` writes and [`subscription_limit_notice_at`]
/// reads. A client that gets the window as fields (from a Blazer relay) says it
/// this way, so there is one reader and not two.
pub fn subscription_marker(window: &SubscriptionWindow) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(seconds) = window.resets_in_seconds {
        parts.push(format!("resets_in_seconds={seconds}"));
    }
    if let Some(at) = window.resets_at {
        parts.push(format!("reset_at={at}"));
    }
    if let Some(minutes) = window.minutes {
        parts.push(format!("window={minutes}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" [{}]", parts.join(" "))
    }
}

/// The whole message a spent subscription deserves, in place of the provider's
/// JSON: what happened and the hour it comes back.
///
/// Called with the kind so the caller does not have to know the shape of the
/// text; `None` for every other class, which keeps the provider's own words.
pub fn subscription_limit_notice(kind: ProviderErrorKind, message: &str) -> Option<String> {
    subscription_limit_notice_at(kind, message, chrono::Local::now())
}

/// [`subscription_limit_notice`] against a clock the caller owns. The hour is
/// local on purpose: the person reads it on their own watch, and the provider
/// only ever says "in N seconds" (or an epoch).
pub fn subscription_limit_notice_at(
    kind: ProviderErrorKind,
    message: &str,
    now: chrono::DateTime<chrono::Local>,
) -> Option<String> {
    use chrono::TimeZone as _;
    if kind != ProviderErrorKind::SubscriptionLimit {
        return None;
    }
    let window = subscription_window(message);
    let window_minutes = window.minutes;
    let resets_at = match window.resets_in_seconds {
        Some(secs) => now.timestamp().checked_add(secs as i64),
        // The frame the provider sends on the same response
        // (`x-codex-primary-reset-at`), left in the text by the client.
        None => window.resets_at,
    };
    let (es_window, en_window) = window_words(window_minutes);
    let es = match resets_at.and_then(|at| chrono::Local.timestamp_opt(at, 0).single()) {
        Some(at) => format!(
            "Has llegado al límite de tu suscripción de ChatGPT; vuelve a estar \
             disponible a las {}{}.",
            at.format("%H:%M"),
            es_window
        ),
        None => "Has llegado al límite de tu suscripción de ChatGPT; vuelve a estar \
                 disponible cuando se renueve la ventana."
            .to_string(),
    };
    let en = match resets_at.and_then(|at| chrono::Local.timestamp_opt(at, 0).single()) {
        Some(at) => format!(
            "You have reached your ChatGPT subscription limit; it is available again \
             at {}{}.",
            at.format("%H:%M"),
            en_window
        ),
        None => "You have reached your ChatGPT subscription limit; it is available again \
                 when the window resets."
            .to_string(),
    };
    Some(format!("{es} / {en}"))
}

/// `( , window)` in each language, from the length the provider declared.
fn window_words(minutes: Option<u32>) -> (String, String) {
    match minutes {
        Some(10_080) => (" (ventana semanal)".to_string(), " (weekly window)".to_string()),
        Some(m) if m > 0 && m % 60 == 0 => (
            format!(" (ventana de {} h)", m / 60),
            format!(" ({}-hour window)", m / 60),
        ),
        Some(m) if m > 0 => (
            format!(" (ventana de {m} min)"),
            format!(" ({m}-minute window)"),
        ),
        _ => (String::new(), String::new()),
    }
}

/// The first integer after `needle` (lowercase), skipping the separators a JSON
/// field or a `key=` marker puts in between.
fn number_after(haystack: &str, needle: &str) -> Option<i64> {
    let rest = haystack.split_once(needle)?.1;
    let digits: String = rest
        .trim_start_matches(|c: char| c == '"' || c == ':' || c == '=' || c.is_whitespace())
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// What the person reads for this class of failure.
///
/// The provider's own words stay in front, except where they are a JSON body
/// that says nothing a person can act on: a spent subscription is replaced
/// whole, in both languages, with the hour it comes back, and any other JSON
/// document is replaced by the sentence inside it.
pub fn message_for_the_person(kind: ProviderErrorKind, message: &str) -> String {
    // Blazer's own marks exist for the classifier (a stream the guard cut), so
    // they never travel to the screen: the person reads the sentence they
    // introduce, not the mark.
    let message = crate::stream_guard::without_stall_mark(message);
    if let Some(notice) = subscription_limit_notice(kind, message) {
        return notice;
    }
    // The advice is read off the provider's own text, JSON included: the
    // figures it names (the wait, the window) live in there.
    match advice(kind, message) {
        Some(advice) => format!("{}\n\n{advice}", without_the_json_body(message)),
        None => without_the_json_body(message),
    }
}

/// The sentence inside a provider's error, for a notice on screen:
/// `Duplicate function_call_output for call_id 'c1'. (HTTP 400)`.
///
/// A router wraps the provider's JSON in its own, escaped once more and often
/// cut, so this does not parse: it reads the first `"message"` that says
/// something. Text with no such thing comes back as it was. The whole body stays
/// in the session file.
pub fn reason_for_a_notice(message: &str) -> String {
    let flat = message.replace('\\', "");
    let Some(reason) = sentence_in(&flat) else {
        return message.trim().to_string();
    };
    let status = flat.split("HTTP ").nth(1).map(|rest| {
        rest.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
    });
    match status.filter(|status| status.len() == 3) {
        Some(status) => format!("{reason} (HTTP {status})"),
        None => reason.to_string(),
    }
}

/// The first `"message"` in an error that says something, its escapes already
/// removed: the sentence a router put inside its own document, if any.
///
/// `Provider returned error` is what a router says when the real sentence is
/// beside it, so it is skipped rather than reported.
fn sentence_in(flat: &str) -> Option<String> {
    const MARK: &str = "\"message\":";
    flat.match_indices(MARK)
        .filter_map(|(at, _)| {
            let value = flat[at + MARK.len()..].trim_start().strip_prefix('"')?;
            // Cut mid-sentence, there is no closing quote: what is left is it.
            let end = ["\",", "\"}", "\"]"]
                .iter()
                .filter_map(|close| value.find(close))
                .min()
                .unwrap_or(value.len());
            Some(value[..end].trim().to_string())
        })
        .find(|reason| !reason.is_empty() && reason != "Provider returned error")
}

/// `HTTP 402 (provider key limit): Key limit exceeded (total limit)`: the same
/// message with the provider's JSON document replaced by the sentence inside
/// it, and everything around the document left where it was.
///
/// A bubble that paints the document shows the balance, the key's cap, the
/// links and a body every router on the way escaped once more (10-12). What a
/// person can act on is the sentence, and Blazer's own prefix (`HTTP NNN
/// (label): `) still names the class in front of it.
///
/// Text with no JSON, and a document whose sentence cannot be read, come back
/// untouched: a screen that says nothing is worse than one that says too much.
pub fn without_the_json_body(message: &str) -> String {
    let Some(start) = message.find('{') else {
        return message.to_string();
    };
    let Some(end) = closing_brace(message, start) else {
        return message.to_string();
    };
    let flat = message[start..=end].replace('\\', "");
    let Some(said) = sentence_in(&flat) else {
        return message.to_string();
    };
    format!("{}{}{}", &message[..start], said, &message[end + 1..])
}

/// The index of the `}` that closes the `{` at `start`, ignoring braces inside
/// strings: a router nests the provider's whole document inside one of its own.
fn closing_brace(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in text[start..].char_indices() {
        if in_string {
            match ch {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether this error class is worth retrying with the same payload, on the
/// generic backoff the agent loop and the relay share.
///
/// Context overflow and auth are NEVER retryable (will just fail again). Neither
/// is a spent subscription window: the retries of a rate limit would spend
/// five backoffs to end in the same place, minutes later.
/// Rate limit and server errors ARE retryable with backoff. A body that is
/// too large is retryable only after the request is lightened, which the agent
/// loop does explicitly — so the generic same-payload retry must not take it.
/// A first-byte stall has its own budget and its own short wait in the agent
/// loop (two more tries, `MAX_FIRST_BYTE_RETRIES` in `run_loop`): it is
/// deliberately not here, so the growing backoff and the relay do not spend it.
/// A stream that went silent after its first event IS here, as a server error:
/// the connection died mid-answer and asking again is what Codex does with it.
pub fn is_retryable(kind: ProviderErrorKind) -> bool {
    matches!(
        kind,
        ProviderErrorKind::RateLimit | ProviderErrorKind::ServerError
    )
}

/// Wording providers use when the media part of a message is the problem: the
/// audio clip they cannot decode, the video type they do not take.
const MEDIA_PROBLEM_PATTERNS: &[&str] = &[
    "unsupported",
    "not supported",
    "does not support",
    "doesn't support",
    "not accept",
    "does not accept",
    "invalid",
    "unable to",
    "could not",
    "cannot",
    "can't",
    "failed to",
    "decode",
    "format",
    "malformed",
    "corrupt",
];

/// Whether this refusal is the provider saying it cannot take the audio or the
/// video that travelled inside the message — as opposed to something about the
/// words, the tools or the request shape.
///
/// The agent loop drops that attachment and asks again once without it
/// (09-12): the file the person sent from a phone (an m4a, an ogg/opus from
/// WhatsApp) bounced on every turn and the retry on screen carried it again,
/// so a conversation could not go on at all. The person keeps the turn; only
/// the clip stays out.
///
/// Deliberately narrow, because acting on it costs a request: only the statuses
/// a provider actually uses to refuse a media PART (400, 415, 422 — never a
/// 429, whose body may mention audio models for other reasons) and only when
/// the body names the media AND a problem with it. A 400 about the JSON shape
/// ("invalid request body", "unknown parameter: tools") names neither and is
/// left alone.
pub fn refuses_media(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    if !matches!(status_in_text(&lower), Some(400) | Some(415) | Some(422)) {
        return false;
    }
    let names_media = lower.contains("audio") || lower.contains("video");
    names_media && matches_any(&lower, MEDIA_PROBLEM_PATTERNS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    /// llama-server's own wording for a slot that is too small, copied from the
    /// local Qwen4 server on 05-12 (`--ctx-per-slot 450000,450000,100000`). With
    /// fixed slots this is what a turn that outgrew its slot gets back, and it
    /// has to read as an overflow so the turn compacts and replays instead of
    /// failing. The message alone must be enough: a client may keep only the
    /// `message` field and drop the `n_ctx` that happens to match today.
    #[test]
    fn llama_server_saying_the_request_exceeds_the_available_context_is_an_overflow() {
        let message =
            "request (140025 tokens) exceeds the available context size (100096 tokens), try increasing it";
        assert_eq!(
            classify(Some(400), message),
            ProviderErrorKind::ContextOverflow
        );
        let body = r#"HTTP 400: {"error":{"code":400,"message":"request (140025 tokens) exceeds the available context size (100096 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":140025,"n_ctx":100096}}"#;
        assert_eq!(classify(Some(400), body), ProviderErrorKind::ContextOverflow);
    }

    /// 11-12-2026 (9.4): la ventana del plan compartido de ChatGPT se gasta a
    /// mitad de turno y contesta un 429 con su propio código. No se leía como
    /// ventana gastada — el patrón sólo conocía `usage_limit_reached` — así que
    /// el bucle lo trataba como un límite de ritmo: cinco reintentos y «espera
    /// un poco», sin la hora. La guía ya lo contaba como «la ventana está
    /// gastada, espera el reinicio» (`docs/guides/chatgpt-subscription.md`).
    #[test]
    fn the_shared_plans_spent_window_is_the_window_and_not_a_rate_limit() {
        let body = r#"HTTP 429 (rate limit / quota): {"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"The usage limit for this account has been reached","resets_in_seconds":3600}}"#;
        let kind = classify(Some(429), body);
        assert_eq!(kind, ProviderErrorKind::SubscriptionLimit, "{body}");
        assert!(!is_retryable(kind), "waiting does not refill a window");

        let body = r#"HTTP 429: {"error":{"code":"subscription_sharing_workplace_individual_usage_limit_exceeded"}}"#;
        assert_eq!(
            classify(Some(429), body),
            ProviderErrorKind::SubscriptionLimit,
            "the workplace spelling of the same window"
        );

        // The notice says the hour, as it does for the other code.
        let now = chrono::Local.with_ymd_and_hms(2026, 12, 11, 22, 0, 0).unwrap();
        let notice = subscription_limit_notice_at(
            kind,
            r#"HTTP 429: {"error":{"code":"subscription_sharing_usage_limit_exceeded","resets_in_seconds":3600}}"#,
            now,
        )
        .expect("a notice");
        assert!(notice.contains("23:00"), "the hour comes back: {notice}");
        assert!(
            notice.contains("límite de tu suscripción de ChatGPT"),
            "{notice}"
        );

        // And a meter that refills stays a rate limit: this is not the words
        // "usage limit" in general, it is the plan's own window.
        assert_eq!(
            classify(Some(429), r#"{"error":{"code":"rate_limit_exceeded"}}"#),
            ProviderErrorKind::RateLimit
        );
    }

    /// Un 402 es saldo agotado, no un límite de ritmo ni una clave mala: esperar
    /// no lo arregla, y el mensaje que llega a la persona tiene que decir qué
    /// hacer. El 413 fue el modelo: su propio caso, su propio texto.
    #[test]
    fn a_402_is_a_balance_error_that_says_what_to_do() {
        assert_eq!(
            classify(Some(402), "HTTP 402: payment required"),
            ProviderErrorKind::InsufficientBalance
        );
        // El estado también se lee del texto: el bucle sólo tiene las palabras.
        assert_eq!(
            classify(None, "HTTP 402 (insufficient credits): add funds"),
            ProviderErrorKind::InsufficientBalance
        );
        assert_eq!(
            describe(ProviderErrorKind::InsufficientBalance),
            "provider balance exhausted"
        );
        // No reintentar: el saldo no vuelve solo.
        assert!(!is_retryable(ProviderErrorKind::InsufficientBalance));
        let instruction =
            advice(ProviderErrorKind::InsufficientBalance, "HTTP 402: payment required")
                .expect("an instruction");
        assert!(instruction.contains("saldo"), "{instruction}");
        assert!(instruction.contains("/model"), "{instruction}");
        // Las clases que ya se explican solas no llevan sermón: una clave mala
        // o un 500 del proveedor se leen enteros sin que nadie les añada nada.
        assert_eq!(advice(ProviderErrorKind::Auth, "HTTP 401: bad key"), None);
        assert_eq!(
            advice(ProviderErrorKind::ServerError, "HTTP 503: down"),
            None
        );
    }

    /// OpenRouter cobra el mismo 402 por dos motivos que piden cosas distintas:
    /// la cuenta sin saldo, o el tope de la propia clave. `metadata.limit_source`
    /// es el único dato que los separa, y sin leerlo se le decía «saldo agotado»
    /// a quien sólo tenía que subir el tope de su clave (10-12).
    #[test]
    fn the_402_that_names_the_keys_own_limit_says_so() {
        const KEY_BODY: &str = r#"{"error":{"message":"Key limit exceeded (total limit)","code":402,"metadata":{"limit_source":"openrouter_key_limit","limit":50,"limit_remaining":0}}}"#;

        assert_eq!(
            classify(Some(402), KEY_BODY),
            ProviderErrorKind::KeyLimit,
            "the key's own limit is not the account's balance"
        );
        // The other source of the same status stays a balance error: what was
        // right is not reworded.
        const ACCOUNT_BODY: &str = r#"{"error":{"message":"Insufficient credits","code":402,"metadata":{"limit_source":"openrouter_credits"}}}"#;
        assert_eq!(
            classify(Some(402), ACCOUNT_BODY),
            ProviderErrorKind::InsufficientBalance
        );
        // A 402 that names no meter at all is still the balance.
        assert_eq!(
            classify(Some(402), "HTTP 402: payment required"),
            ProviderErrorKind::InsufficientBalance
        );

        assert_eq!(describe(ProviderErrorKind::KeyLimit), "provider key limit");
        assert!(
            !is_retryable(ProviderErrorKind::KeyLimit),
            "a key limit does not refill by waiting"
        );

        let instruction = advice(ProviderErrorKind::KeyLimit, KEY_BODY).expect("an instruction");
        assert!(instruction.contains("tope"), "{instruction}");
        assert!(instruction.contains("clave"), "{instruction}");
        assert!(instruction.contains("/model"), "{instruction}");
        // The English half: the web reads the same text as the TUI.
        assert!(instruction.contains("limit"), "{instruction}");
        assert!(instruction.contains("key"), "{instruction}");
    }

    /// Lo que lee la persona es la frase del proveedor, no su JSON entero: la
    /// burbuja pintaba el documento con el saldo, el tope y los enlaces. Y el
    /// texto tiene que seguir diciendo de qué clase es.
    #[test]
    fn the_key_limit_reaches_the_screen_without_the_json() {
        const BODY: &str = r#"{"error":{"message":"Key limit exceeded (total limit)","code":402,"metadata":{"limit_source":"openrouter_key_limit","limit":50}}}"#;

        let raw = crate::llm::normalize_http_error_impl(402, BODY);
        let kind = classify(None, &raw);
        assert_eq!(kind, ProviderErrorKind::KeyLimit, "{raw}");

        let shown = message_for_the_person(kind, &raw);
        assert!(
            !shown.contains('{'),
            "the bubble paints a sentence, not the document: {shown}"
        );
        assert!(shown.contains("Key limit exceeded (total limit)"), "{shown}");
        assert!(shown.contains("tope"), "the advice rides along: {shown}");
        assert!(
            shown.contains("provider key limit"),
            "and the class still names itself: {shown}"
        );
    }

    /// Un documento JSON se cambia por su frase y lo de alrededor no se mueve;
    /// un texto sin JSON se queda igual, porque no hay nada que quitar.
    #[test]
    fn a_json_body_gives_way_to_its_sentence_and_nothing_else_moves() {
        assert_eq!(
            without_the_json_body(
                r#"HTTP 429 (rate limit / quota): {"error":{"message":"slow down","type":"rate_limit"}} [resets_in_seconds=30]"#
            ),
            "HTTP 429 (rate limit / quota): slow down [resets_in_seconds=30]"
        );
        // A document whose sentence cannot be read is left whole: a screen that
        // says nothing is worse than one that says too much.
        assert_eq!(
            without_the_json_body(r#"HTTP 502: {"error":{"code":502}}"#),
            r#"HTTP 502: {"error":{"code":502}}"#
        );
        assert_eq!(without_the_json_body("HTTP 502: {oops"), "HTTP 502: {oops");
        assert_eq!(
            without_the_json_body("the context no longer fits"),
            "the context no longer fits"
        );
    }

    /// Un 429 decía cuánto se había esperado antes de reintentar, pero al
    /// agotarse los reintentos el turno paraba sin decir qué hacer. Tiene que
    /// llevar las dos salidas: esperar (los segundos que el proveedor nombró, si
    /// los nombró) o cambiar de modelo.
    #[test]
    fn a_rate_limit_says_how_long_to_wait_or_to_change_model() {
        // `retry_hint_prefix` deja el Retry-After al principio del mensaje. El
        // tope del parser (30 s) es el mismo que espera el bucle: aconsejar más
        // de lo que Blazer mismo espera sería aconsejar de menos.
        let with_hint = advice(
            ProviderErrorKind::RateLimit,
            "Retry in 12s. HTTP 429 (rate limit / quota): slow down",
        )
        .expect("a 429 tells the person what to do");
        assert!(with_hint.contains("espera 12 s"), "{with_hint}");
        assert!(with_hint.contains("/model"), "{with_hint}");
        // La mitad en inglés, porque la web lee el mismo texto que la TUI.
        assert!(with_hint.contains("wait 12 s"), "{with_hint}");

        let without = advice(ProviderErrorKind::RateLimit, "HTTP 429: too many requests")
            .expect("a 429 without a hint still says what to do");
        assert!(without.contains("espera un poco"), "{without}");
        assert!(without.contains("/model"), "{without}");
        assert!(
            !without.contains("47"),
            "a hint the provider never gave must not be invented: {without}"
        );
    }

    /// Un 413 es «demasiado grande», y el 413 del proveedor llega por dos
    /// caminos que no se arreglan igual: un cuerpo de bytes y una ventana llena.
    ///
    /// Un cuerpo de bytes se aligera quitando adjuntos — las imágenes viajan en
    /// base64 dentro de la petición y no cuentan como tokens, así que compactar
    /// el texto no lo arregla. Una ventana llena se arregla compactando, y
    /// abriendo otra sesión si aun así no cabe.
    ///
    /// Los dos nombran `/compact`, que es la orden que existe: el consejo decía
    /// `/session compact`, de una familia que ya no está (04-12).
    #[test]
    fn a_request_that_is_too_large_says_what_to_do_about_its_cause() {
        for (message, body_of_bytes) in [
            ("HTTP 413: request body too large", true),
            ("the request exceeds the context window", false),
        ] {
            let kind = classify(Some(413), message);
            assert!(
                matches!(
                    kind,
                    ProviderErrorKind::RequestTooLarge | ProviderErrorKind::ContextOverflow
                ),
                "{message} classified as {kind:?}"
            );
            let said = advice(kind, message).expect("a 413 says what to do");
            assert!(said.contains("/compact"), "{said}");
            assert!(
                !said.contains("/session"),
                "no order is named /session: {said}"
            );
            assert!(said.contains("compacta con /compact"), "{said}");
            assert!(said.contains("compact with /compact"), "{said}");
            // The attachments are the fix for a body of bytes, and only for it.
            assert_eq!(said.contains("adjuntos"), body_of_bytes, "{said}");
            assert_eq!(said.contains("attachments"), body_of_bytes, "{said}");
            // A full window has a second way out, a heavy body does not need one.
            assert_eq!(said.contains("abre otra"), !body_of_bytes, "{said}");
            assert_eq!(said.contains("open another one"), !body_of_bytes, "{said}");
        }
    }

    /// Mistral's 422 for a field it does not take says `extra_forbidden`. The
    /// bare word "forbidden" made it "authentication failed", and the person
    /// went looking at a key that was fine.
    #[test]
    fn a_request_validation_422_is_not_an_auth_failure() {
        let body = r#"HTTP 422: {"object":"error","message":{"detail":[{"type":"extra_forbidden","loc":["body","thinking"],"msg":"Extra inputs are not permitted"}]},"type":"invalid_request_error"}"#;
        assert_eq!(classify(Some(422), body), ProviderErrorKind::Other);
        assert_eq!(classify(None, body), ProviderErrorKind::Other);
        // A 422 that does name the key is still a key problem.
        assert_eq!(
            classify(Some(422), "invalid api key"),
            ProviderErrorKind::Auth
        );
    }

    /// The loop has only the text. A gateway error without a telling word in
    /// its body was `Other`, so never retried.
    #[test]
    fn the_status_written_in_the_text_counts_when_none_is_given() {
        assert_eq!(
            classify(
                None,
                "HTTP 503 (provider server error): upstream overloaded"
            ),
            ProviderErrorKind::ServerError
        );
        assert_eq!(
            classify(None, "responses HTTP 502: bad gateway"),
            ProviderErrorKind::ServerError
        );
        assert_eq!(
            classify(None, "HTTP 429: slow down"),
            ProviderErrorKind::RateLimit
        );
        assert_eq!(
            classify(None, "something odd happened"),
            ProviderErrorKind::Other
        );
    }

    /// 2026-10-26: a connection the provider dropped mid-answer killed the
    /// turn. PrimaLabs' gateway reported its own lost upstream with a "400" in
    /// the text, read as a bad request; a Blazer server restarting mid-stream
    /// read as nothing at all. Both are worth the same retry as a 503.
    #[test]
    fn a_dropped_connection_is_retried_like_a_server_error() {
        for body in [
            "the provider sent an error inside the stream: APIConnectionError: OpenAIException - Response payload is not completed: <TransferEncodingError: 400, message='Not enough data to satisfy transfer length header.'>",
            "stream chunk error: error decoding response body",
            "connection reset by peer",
        ] {
            assert_eq!(classify(None, body), ProviderErrorKind::ServerError, "{body}");
            assert!(is_retryable(classify(None, body)));
        }
    }

    /// 2026-11-26: Mistral now and then ends a stream with nothing in it and
    /// `finish_reason: "error"` — a passing failure on its side; the same
    /// request a few seconds later works. It carried no status and no known
    /// phrase, came out as `Other`, and stopped the agent until someone
    /// resumed it by hand. opencode retries the same case (an unclassified
    /// provider failure is retryable there). Exact text from the agent log.
    #[test]
    fn an_empty_stream_the_provider_ended_with_an_error_is_retried() {
        for body in [
            "the provider sent an error inside the stream: the stream closed with nothing: no text, no reasoning, no tool calls (finish reason: error): {\"id\":\"f6c61d28c59a4f\"}",
            "the stream closed with nothing: no text, no reasoning, no tool calls",
            "Provider reported an error (finish_reason: error)",
        ] {
            assert_eq!(classify(None, body), ProviderErrorKind::ServerError, "{body}");
            assert!(is_retryable(classify(None, body)));
        }
    }

    /// Found reviewing the 403 change (2026-10-08): a credential refusal
    /// worded the way OpenAI, Anthropic or OpenRouter word it, arriving as
    /// 403 through a gateway, was classified as a rate limit — five retries
    /// and a misleading label for a key that will never work.
    #[test]
    fn a_403_that_names_the_key_is_auth_whatever_the_provider() {
        for body in [
            "Incorrect API key provided: sk-abc. You can find your API key at …",
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
            r#"{"error":{"message":"No auth credentials found","code":401}}"#,
            r#"{"type":"error","error":{"type":"permission_error","message":"Your API key does not have permission to use the specified resource."}}"#,
        ] {
            assert_eq!(classify(Some(403), body), ProviderErrorKind::Auth, "{body}");
        }
        // And an edge throttle that says nothing about keys is still a throttle.
        assert_eq!(
            classify(Some(403), "Forbidden"),
            ProviderErrorKind::RateLimit
        );
    }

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

    /// A 403 that does not claim to be about credentials is an edge throttle.
    /// PrimaLabs documents the per-IP limit as able to answer 403 at the edge;
    /// treating it as Auth made it non-retryable and killed the turn.
    #[test]
    fn a_403_that_does_not_mention_credentials_is_a_rate_limit() {
        assert_eq!(
            classify(Some(403), "forbidden"),
            ProviderErrorKind::RateLimit
        );
        assert!(is_retryable(classify(Some(403), "forbidden")));
    }

    /// The wording a throttled edge actually sends. Both were in AUTH_PATTERNS
    /// and both made the 403 branch unreachable, which is the whole reason the
    /// narrow `AUTH_KEY_PATTERNS` list exists.
    #[test]
    fn the_wording_a_throttled_edge_uses_reads_as_a_rate_limit() {
        for body in ["forbidden", "Forbidden", "permission denied", ""] {
            assert_eq!(
                classify(Some(403), body),
                ProviderErrorKind::RateLimit,
                "{body:?} at 403 is a throttle, not a credential problem"
            );
        }
    }

    /// And when the body DOES say the key is bad, Auth still wins — the
    /// pattern check runs before the status match.
    #[test]
    fn a_403_that_mentions_a_bad_key_is_still_auth() {
        assert_eq!(
            classify(Some(403), "invalid api key provided"),
            ProviderErrorKind::Auth
        );
        assert!(!is_retryable(classify(
            Some(403),
            "invalid api key provided"
        )));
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

    /// 2026-11-18: OpenCode Go (DeepSeek) now and then takes longer than the
    /// five-minute first-byte limit, and the cut ended the turn. The message
    /// had been worded on purpose to avoid every retry phrase, so the loop
    /// could not tell it from a dead end. It is a kind now, decided by the mark
    /// the stream guard puts at the head of the message — not by prose.
    #[test]
    fn a_marked_first_byte_stall_is_its_own_kind() {
        let marked = format!(
            "{}{}",
            crate::stream_guard::FIRST_BYTE_STALL_MARK,
            "no response from the provider within 5 min (first-byte limit)"
        );
        assert_eq!(
            classify(None, &marked),
            ProviderErrorKind::FirstByteStall
        );
        // The same words without the mark stay nobody's guess: a provider that
        // writes this sentence is not a stall we know anything about.
        assert_eq!(
            classify(
                None,
                "no response from the provider within 5 min (first-byte limit)"
            ),
            ProviderErrorKind::Other
        );
        // The agent loop owns this retry: its own budget and its own short
        // wait, not the rate-limit one that grows to half a minute.
        assert!(!is_retryable(ProviderErrorKind::FirstByteStall));
        assert_eq!(
            describe(ProviderErrorKind::FirstByteStall),
            "no first byte from the provider"
        );
    }

    /// 2026-11-11, Windows: reading a few ~0.8 MB PNGs made OpenCode Go answer
    /// `HTTP 413 … Failed to buffer the request body: length limit exceeded`.
    /// The text is about the request's BYTES, not the context window, but the
    /// old 413 branch called it ContextOverflow and emergency compaction threw
    /// away a session that was only 13% full.
    #[test]
    fn a_413_about_the_request_body_is_not_a_context_overflow() {
        let body = "HTTP 413 (payload too large): Failed to buffer the request body: length limit exceeded";
        assert_eq!(
            classify(None, body),
            ProviderErrorKind::RequestTooLarge
        );
        assert!(!is_retryable(ProviderErrorKind::RequestTooLarge));
    }

    #[test]
    fn a_413_that_names_tokens_or_context_is_still_an_overflow() {
        for body in [
            "HTTP 413: prompt is too long: 250000 tokens > 200000 maximum",
            "HTTP 413: maximum context length is 128000 tokens",
            "HTTP 413: request body too large for the context window",
        ] {
            assert_eq!(
                classify(None, body),
                ProviderErrorKind::ContextOverflow,
                "{body}"
            );
        }
    }

    #[test]
    fn a_413_without_a_hint_uses_the_presence_of_attachments() {
        assert_eq!(
            classify_with_attachments(None, "HTTP 413: rejected", true),
            ProviderErrorKind::RequestTooLarge
        );
        assert_eq!(
            classify_with_attachments(None, "HTTP 413: rejected", false),
            ProviderErrorKind::ContextOverflow
        );
        // The old entry point keeps its old answer: no attachments known.
        assert_eq!(
            classify(None, "HTTP 413: rejected"),
            ProviderErrorKind::ContextOverflow
        );
    }

    #[test]
    fn a_400_about_an_invalid_request_body_is_not_about_size() {
        assert_ne!(
            classify_with_attachments(None, "HTTP 400: invalid request body: missing field `model`", true),
            ProviderErrorKind::RequestTooLarge
        );
    }

    #[test]
    fn every_body_size_wording_is_recognised() {
        for body in [
            "HTTP 413: request body is too big",
            "HTTP 413: length limit exceeded",
            "HTTP 413: payload too large",
            "HTTP 413: request entity too large",
            "HTTP 413: body too large",
        ] {
            assert_eq!(
                classify_with_attachments(None, body, false),
                ProviderErrorKind::RequestTooLarge,
                "{body}"
            );
        }
    }

    #[test]
    fn a_qwen_input_length_range_is_a_context_overflow() {
        // DashScope/Qwen says a full window as 400 `invalid_parameter_error`
        // and, through a gateway, sometimes as a 413 — no word about tokens in
        // either. With an image in the request the bare 413 used to read as a
        // body-size problem and the session was told to read fewer
        // screenshots while 463,7 k tokens of text were the weight.
        for body in [
            r#"HTTP 400 (invalid_parameter_error): {"code":"InternalError.Algo.InvalidParameter","message":"Range of input length should be [1, 983616]","request_id":"abc"}"#,
            "HTTP 413: Range of input length should be [1, 262144]",
        ] {
            assert_eq!(
                classify_with_attachments(None, body, true),
                ProviderErrorKind::ContextOverflow,
                "{body}"
            );
        }
        assert!(!is_retryable(ProviderErrorKind::ContextOverflow));
    }

    #[test]
    fn rate_limit_is_retryable() {
        assert!(is_retryable(ProviderErrorKind::RateLimit));
        assert!(is_retryable(ProviderErrorKind::ServerError));
    }

    /// 03-12, madrugada: la suscripción de ChatGPT se quedó sin ventana a mitad
    /// de turno. El 429 traía `usage_limit_reached`, y el bucle lo leyó como un
    /// límite pasajero: «El proveedor pidió esperar 2 s; reintento 1 de 5…»
    /// cinco veces, y después el JSON crudo, en inglés, también en la
    /// notificación del escritorio. Esperar no rellena una ventana: lo que hay
    /// que decir es cuándo vuelve.
    #[test]
    fn a_subscription_limit_is_not_retried_and_says_when_it_returns() {
        let body = r#"{"error":{"type":"usage_limit_reached","message":"The usage limit has been reached","resets_in_seconds":3600}}"#;
        let text = format!("responses HTTP 429 (rate limit / quota): {body}");

        let kind = classify(Some(429), &text);
        assert!(
            !is_retryable(kind),
            "waiting does not refill a window: {kind:?}"
        );

        // A fixed clock, so the hour is the test's and not the machine's.
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 3, 0, 7, 0)
            .single()
            .expect("a real local time");
        let notice = subscription_limit_notice_at(kind, &text, now).expect("a subscription limit");
        assert!(notice.contains("límite de tu suscripción"), "{notice}");
        assert!(notice.contains("ChatGPT"), "{notice}");
        assert!(notice.contains("subscription limit"), "{notice}");
        assert!(
            !notice.contains("usage_limit_reached") && !notice.contains("\"error\""),
            "the JSON does not reach the person: {notice}"
        );
        let expected = (now + chrono::Duration::seconds(3600))
            .format("%H:%M")
            .to_string();
        assert!(notice.contains(&expected), "the hour it returns: {notice}");

        // `usage_not_included` is Codex's other terminal answer for an account
        // that may not use this at all: same dead end, same treatment.
        let excluded = r#"responses HTTP 429: {"error":{"type":"usage_not_included","message":"not included in your plan"}}"#;
        assert!(
            !is_retryable(classify(Some(429), excluded)),
            "a plan that excludes it will not include it after five retries"
        );
    }

    /// La hora también puede venir del marco de ventanas que el proveedor manda
    /// en las cabeceras de la misma respuesta (`x-codex-primary-reset-at`). El
    /// cliente de Responses la deja en el texto como `[reset_at=… window=…]`
    /// cuando el cuerpo no la trae.
    #[test]
    fn a_subscription_limit_reads_the_hour_from_the_window_frame() {
        let text = r#"responses HTTP 429 (rate limit / quota): {"error":{"type":"usage_limit_reached","message":"The usage limit has been reached"}} [reset_at=1796378400 window=300]"#;
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 3, 0, 7, 0)
            .single()
            .expect("a real local time");
        let notice = subscription_limit_notice_at(
            classify(Some(429), text),
            text,
            now,
        )
        .expect("a subscription limit");
        let expected = chrono::Local
            .timestamp_opt(1_796_378_400, 0)
            .single()
            .expect("the reset instant")
            .format("%H:%M")
            .to_string();
        assert!(notice.contains(&expected), "{notice}");
        assert!(notice.contains("5 h"), "the window it was: {notice}");
        assert!(notice.contains("5-hour"), "{notice}");
    }

    /// 03-12: a `response.failed` inside the stream reaches the loop as text
    /// with its code in parentheses, and no pattern matched the codes ChatGPT
    /// actually sends — `server_error`, `server_is_overloaded`, `slow_down` —
    /// so the turn died on a failure that asking again fixes. Codex marks every
    /// non-terminal `response.failed` retryable
    /// (`codex-api/src/sse/responses_error.rs:55-93`).
    #[test]
    fn the_transient_codes_chatgpt_sends_are_retryable() {
        for code in [
            "server_error",
            "server_is_overloaded",
            "slow_down",
            "rate_limit_exceeded",
        ] {
            let text = format!(
                "the provider sent an error inside the stream: The server had an error \
                 while processing your request ({code})"
            );
            let kind = classify(None, &text);
            assert!(is_retryable(kind), "{code} is transient: {kind:?}");
        }

        // The wording OpenAI puts in a 500 body, with no code beside it.
        let generic = "the provider sent an error inside the stream: An error occurred while \
                       processing your request. Please try again later";
        assert!(is_retryable(classify(None, generic)), "{generic}");

        // A `slow_down` says how long to wait in its own prose, and that is
        // the wait the loop must spend.
        let slow = "the provider sent an error inside the stream: Slow down. Try again in 20 \
                    seconds (slow_down)";
        assert_eq!(
            crate::retry::parse_retry_after_in_body(slow),
            Some(std::time::Duration::from_secs(20)),
            "the delay the provider named is the one the loop waits"
        );
    }

    /// The other half: a code that says the payload is wrong is not asked
    /// again. The same list Codex calls terminal
    /// (`codex-api/src/error.rs:97-208`).
    #[test]
    fn the_terminal_codes_are_not_retried() {
        let responses = [
            (
                "context_length_exceeded",
                ProviderErrorKind::ContextOverflow,
            ),
            (
                "usage_limit_reached",
                ProviderErrorKind::SubscriptionLimit,
            ),
            ("invalid_request_error", ProviderErrorKind::Other),
        ];
        for (code, expected) in responses {
            let text = format!(
                "the provider sent an error inside the stream: Your input exceeds the \
                 limit ({code})"
            );
            let kind = classify(None, &text);
            assert_eq!(kind, expected, "{code}");
            assert!(!is_retryable(kind), "{code} is terminal: {kind:?}");
        }
    }

    /// An in-stream `response.failed` carries a machine code, and the person
    /// must never read Blazer's own marks: they exist for the classifier.
    #[test]
    fn a_marked_stream_cut_is_classified_and_the_mark_never_shown() {
        let marked = format!(
            "{}the provider went silent: nothing arrived for 3 min in the middle of the answer",
            crate::stream_guard::MID_STREAM_SILENCE_MARK
        );
        let kind = classify(None, &marked);
        assert!(is_retryable(kind), "a silent stream is asked again: {kind:?}");
        let shown = message_for_the_person(kind, &marked);
        assert!(
            !shown.contains("[blazer:"),
            "the mark is not for people: {shown}"
        );
        assert!(shown.contains("went silent"), "{shown}");
    }

    /// Un 429 corriente sigue siendo un límite pasajero y conserva el consejo
    /// de siempre: esta tarea no toca lo que ya funcionaba.
    #[test]
    fn an_ordinary_rate_limit_keeps_its_advice() {
        let text = "Retry in 12s. HTTP 429 (rate limit / quota): slow down";
        let kind = classify(Some(429), text);
        let message = message_for_the_person(kind, &text);
        assert!(message.starts_with(text), "the provider's words stay: {message}");
        assert!(message.contains("espera 12 s"), "{message}");
        assert_eq!(
            subscription_limit_notice_at(kind, text, chrono::Local::now()),
            None,
            "a rate limit is not a spent subscription"
        );
    }

    /// 09-12: un audio del móvil que el proveedor no sabe leer. Es del adjunto,
    /// no de las palabras, así que el turno puede seguir sin él — pero solo si
    /// el error lo dice: el cuerpo tiene que nombrar el medio Y un problema.
    #[test]
    fn a_refusal_that_names_the_audio_is_about_the_attachment() {
        for body in [
            r#"HTTP 400: {"error":{"message":"Invalid input_audio format: m4a is not supported","type":"invalid_request_error"}}"#,
            "HTTP 415: Unsupported Media Type — video/webm cannot be decoded",
            "HTTP 422: audio: the format opus could not be decoded",
        ] {
            assert!(refuses_media(body), "{body}");
        }
    }

    /// Lo que NO es un problema del adjunto se queda fuera, porque actuar sobre
    /// ello gasta una petición y le quita al modelo un archivo que iba bien.
    #[test]
    fn a_refusal_about_anything_else_is_left_alone() {
        for body in [
            // El cuerpo de la petición, no el medio.
            r#"HTTP 400: {"error":{"message":"invalid request body: unknown parameter 'reasoning'"}}"#,
            // La forma de las herramientas.
            "HTTP 400: tools are not supported with this model",
            // Una ventana de suscripción gastada puede hablar de modelos de
            // audio sin que el audio sea el problema.
            r#"HTTP 429: {"error":{"type":"usage_limit_reached","message":"audio-model usage limit reached"}}"#,
            // Un 413 es el peso del cuerpo y tiene su propio camino.
            "HTTP 413: request body too large; audio part is 9 MB",
            // Un 400 sobre audio sin decir que nada vaya mal.
            "HTTP 400: audio transcription is not part of chat completions",
        ] {
            assert!(!refuses_media(body), "{body}");
        }
    }

    #[test]
    fn a_notice_carries_the_sentence_and_not_the_json() {
        for (body, notice) in [
            // Two routers deep.
            (
                r#"the provider sent an error inside the stream: HTTP 400: {"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"error\":{\"code\":null,\"message\":\"Duplicate output for 'c1'. Each call has one.\",\"param\":\"call_id\"}}","provider_name":"X"}}}"#,
                "Duplicate output for 'c1'. Each call has one. (HTTP 400)",
            ),
            // Cut in the middle of the sentence.
            (
                r#"HTTP 400: {"error":{"message":"Provider returned error","metadata":{"raw":"{\"error\":{\"message\":\"Duplica"#,
                "Duplica (HTTP 400)",
            ),
            (
                r#"HTTP 401 Unauthorized: {"error":{"message":"Invalid key","type":"auth"}}"#,
                "Invalid key (HTTP 401)",
            ),
            // Nothing to dig out: as it was.
            (
                r#"HTTP 502: {"error":{"message":"Provider returned error"}}"#,
                r#"HTTP 502: {"error":{"message":"Provider returned error"}}"#,
            ),
            ("the context no longer fits", "the context no longer fits"),
        ] {
            assert_eq!(reason_for_a_notice(body), notice, "{body}");
        }
    }
}
