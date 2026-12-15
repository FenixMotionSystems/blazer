//! OpenAI Responses API (`POST /responses`) client.
//!
//! A third wire format, not a flavour of Chat Completions. The differences that
//! matter here:
//!
//! - Turns go in `input`, the system prompt in `instructions`.
//! - Reasoning is a nested object (`reasoning: {effort, summary}`) rather than
//!   the flat `reasoning_effort` string.
//! - The stream is **typed**: every frame carries a `type`, so there is no
//!   `[DONE]` sentinel to wait for — `response.completed` ends it. Deltas for
//!   text, reasoning summaries and tool arguments arrive on separate event
//!   types instead of being fields of one `delta` object.
//!
//! Chat Completions is not deprecated and remains the only format every local
//! runtime speaks, so this exists alongside it, never replacing it.

use crate::llm::{
    image_base64, media_unsupported_note, push_utf8_streaming, vision_unsupported_note, ChatInput,
    ImageAttachment, LlmHealth, LlmProvider, MediaKind, NativeToolCall, ProviderConfig,
    StreamEvent,
};
use anyhow::Result;
use futures::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Instant;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::debug;

/// The error text for a refused Responses request.
///
/// The agent loop decides whether to retry from this text alone, because the
/// status code does not travel with the error. The other two clients name the
/// kind in it ("HTTP 429 (rate limit / quota): …"); this one wrote only
/// "responses http 429: <body>", so a 429 or a 503 whose body did not happen to
/// say "rate limit" was classified as a plain failure and killed the turn.
fn responses_http_error(hint: &str, status: u16, detail: &str) -> String {
    let body: String = detail.chars().take(500).collect();
    format!(
        "{hint}responses {}",
        crate::llm::normalize_http_error_impl(status, &body)
    )
}

/// The hour a spent subscription comes back, appended to its refusal.
///
/// The body usually says it — `resets_in_seconds` on the `usage_limit_reached`
/// error — but not always, and the same answer travels in the response's own
/// window headers (`x-codex-primary-reset-at`, the fullest window's being the
/// binding one). The marker is Blazer's: nobody reads it, because the whole
/// message of a subscription limit is replaced with a sentence and an hour
/// (`provider_error::subscription_limit_notice`).
fn subscription_reset_marker(
    status: u16,
    detail: &str,
    windows: &[crate::usage::UsageWindow],
) -> String {
    if status != 429 {
        return String::new();
    }
    let lower = detail.to_ascii_lowercase();
    // The plan's sharing window answers with its own code, and it is spent just
    // the same: the hour still has to reach the person (lote 208).
    let spent = lower.contains("usage_limit_reached")
        || lower.contains("usage_not_included")
        || lower.contains("subscription_sharing_usage_limit_exceeded")
        || lower.contains("subscription_sharing_workplace_individual_usage_limit_exceeded");
    if !spent || lower.contains("resets_in_seconds") {
        return String::new();
    }
    let Some(window) = crate::usage::most_pressured(windows) else {
        return String::new();
    };
    let Some(at) = window.resets_at_unix else {
        return String::new();
    };
    format!(" [reset_at={at} window={}]", window.window_minutes)
}

#[cfg(test)]
mod tests;

pub struct OpenAiResponsesClient {
    config: ProviderConfig,
    http: reqwest::Client,
}

/// One SSE frame, ready to be interpreted: the `event:` line that announced it
/// (when it had one) and its `data:` lines joined the way SSE says.
struct SseFrame {
    event: Option<String>,
    data: String,
}

/// The frame being assembled across reads.
///
/// SSE ends a frame with a blank line, and a single event may carry several
/// `data:` lines — the reader joins them with a newline. This client parsed each
/// `data:` line on its own, so an event split in two arrived as two unparseable
/// halves and was dropped without a word: `response.output_text.delta` split
/// after its `type` is a whole delta lost.
///
/// A provider that forgets the blank line is still read: a `data:` line that
/// follows a payload which already parses as a complete JSON document closes
/// the frame before starting the next one.
#[derive(Default)]
struct SseFraming {
    data: Vec<String>,
    event: Option<String>,
}

impl SseFraming {
    /// Every complete frame in `buf`, leaving the unfinished tail behind.
    fn take(&mut self, buf: &mut String) -> Vec<SseFrame> {
        let mut frames = Vec::new();
        while let Some(nl) = buf.find('\n') {
            let line = buf[..nl].trim_end_matches('\r').to_string();
            buf.drain(..=nl);
            if line.is_empty() {
                if let Some(frame) = self.close() {
                    frames.push(frame);
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("data:") {
                // One optional space after the colon is framing, not payload.
                let value = rest.strip_prefix(' ').unwrap_or(rest);
                if !self.data.is_empty()
                    && serde_json::from_str::<Value>(&self.data.join("\n")).is_ok()
                {
                    if let Some(frame) = self.close() {
                        frames.push(frame);
                    }
                }
                self.data.push(value.to_string());
                continue;
            }
            if let Some(name) = line.strip_prefix("event:") {
                self.event = Some(name.trim().to_string());
            }
            // `: keep-alive` comments and fields we do not use are skipped.
        }
        frames
    }

    fn close(&mut self) -> Option<SseFrame> {
        let data = std::mem::take(&mut self.data).join("\n");
        let event = self.event.take();
        (!data.is_empty()).then_some(SseFrame { event, data })
    }
}

/// A `function_call` output item being assembled across frames. The name and
/// call id arrive with `response.output_item.added`; the arguments stream in
/// afterwards as deltas keyed by the item's output index.
#[derive(Default)]
struct PendingCall {
    id: String,
    name: String,
    arguments: String,
}

impl PendingCall {
    /// Fold one finished `function_call` item in.
    ///
    /// The finished item is where the arguments are COMPLETE, and it is what
    /// codex reads them from. Here they were only ever assembled from
    /// `…function_call_arguments.delta`, so a stream whose deltas stopped
    /// mid-string handed the model half an object — the live capture
    /// (`arguments are not valid JSON (EOF while parsing a string at line 1
    /// column 45)`) — while the whole copy, one frame later, was thrown away.
    fn from_item(item: &Value) -> Self {
        Self {
            id: item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            name: item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            arguments: item
                .get("arguments")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }
    }
}

/// The assistant text inside one output item's `content` array.
///
/// `output_text` is the assistant's own text. Refusals carry their reason on a
/// different type and are deliberately not swept up here: presenting one as the
/// answer would misreport what happened. Returns `None` rather than `Some("")`
/// so an item with no text is not mistaken for an empty answer.
fn item_output_text(item: &Value) -> Option<String> {
    let text: String = item
        .get("content")
        .and_then(Value::as_array)?
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("output_text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect();

    (!text.is_empty()).then_some(text)
}

/// The assistant text inside a terminal `response.completed` / `.incomplete`
/// event, concatenated across items.
///
/// Pure so the salvage can be pinned without a live provider: the whole reason
/// this exists is a shape nobody predicted, and a test is how the next one gets
/// caught. Returns `None` rather than `Some("")` so the caller can tell "no
/// text in this response" from "empty string", and never emits an empty token.
fn final_output_text(event: &Value) -> Option<String> {
    let text: String = event
        .get("response")
        .and_then(|response| response.get("output"))
        .and_then(Value::as_array)?
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("message"))
        .filter_map(item_output_text)
        .collect();

    (!text.is_empty()).then_some(text)
}

/// Whether this request is going to the ChatGPT plan: a restricted variant of
/// the Responses API rather than the whole thing.
///
/// The truth is the provider config's `chatgpt_plan` flag (lote 86). It used to
/// be "the URL contains `chatgpt.com`", which stopped being true the day the
/// official path moved to `api.openai.com/v1/responses`: the same host serves
/// the plain API, so a host test either lost the guard where it is needed or
/// applied it where it is not.
///
/// The host test survives **only** as a net for a hand-written
/// `https://chatgpt.com/backend-api/codex/responses` base — the old endpoint
/// someone typed into `providers.json` themselves — which carries no flag and
/// still refuses both fields. It never turns an `api.openai.com` request into a
/// plan request: that answer has to come from the credential.
fn is_chatgpt_subscription(url: &str, marked_by_credential: bool) -> bool {
    marked_by_credential || url.contains("chatgpt.com")
}

/// Whether this endpoint tolerates a `temperature` field at all.
///
/// The ChatGPT plan does not: it answers
/// `400 {"detail":"Unsupported parameter: temperature"}` and refuses the turn
/// outright, rather than ignoring the field the way most providers do. Its
/// models are all reasoning models, so there is nothing to express with it.
///
/// The existing guard only skipped temperature when a reasoning effort was
/// SET — so choosing effort `none`, which reads like "just answer me", was
/// exactly what made every request fail.
fn accepts_temperature(subscription: bool) -> bool {
    !subscription
}

/// Whether this endpoint tolerates `max_output_tokens`.
///
/// Same story as `accepts_temperature`, same endpoint, same shape of refusal:
/// `400 {"detail":"Unsupported parameter: max_output_tokens"}`. The ChatGPT
/// plan's endpoint is a restricted variant of the Responses API, not the whole
/// thing — it rejects fields outright instead of ignoring them.
///
/// It only surfaced on compaction (reported live 2026-09-14: "Automatic
/// compaction failed"), because an ordinary turn sends no output cap while
/// compaction sets an explicit budget. So a session on this provider could
/// never compact, and would simply grow until it hit the wall.
fn accepts_max_output_tokens(subscription: bool) -> bool {
    !subscription
}

/// `finish_reason` for an answer the provider cut, in the one vocabulary the
/// agent loop reads.
///
/// The Responses API names the output limit `max_output_tokens` on
/// `response.incomplete`, and the loop only resumes a turn whose `finish_reason`
/// is exactly `length` (`doom_loop::should_continue_after_truncation`): any
/// other word means "finished", so a capped reply was handed to the person as
/// the whole answer and the model was never asked for the rest. The relay
/// translates this too (lote 62); the direct path — the TUI talking to the
/// subscription with no server — does not go through the relay (lote 63).
///
/// Everything else keeps its own word: `content_filter` is not a truncation to
/// continue, and calling it one would loop.
fn cut_finish_reason(reason: &str) -> String {
    match reason.trim() {
        "max_output_tokens" => "length".to_string(),
        other => other.to_string(),
    }
}

/// Eight hex digits of a SHA-256: enough to tell two heads apart in a log line,
/// short enough to read. Not a security boundary.
fn short_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The head of a Responses request reduced to what the provider's cache reads
/// first: the cache key, `instructions`, `tools`, and how many input items
/// there are, each as a short hash of its exact JSON.
///
/// Logged on every call (`blazer::cache`), on the machine that really talks to
/// the provider — in server mode that is the relay, whose body nobody else
/// sees. Two consecutive calls of one conversation must print the same
/// `instructions=` and `tools=`; if they do not, the head changed on OUR side
/// and the provider is not to blame. `first_items` hashes the leading input
/// items, so a history that stopped being append-only shows up as a different
/// `first_items=` while `items=` still grows.
pub(crate) fn request_head_fingerprint(body: &Value) -> String {
    let hash_of = |key: &str| {
        body.get(key)
            .map(|value| short_hash(&value.to_string()))
            .unwrap_or_else(|| "none".to_string())
    };
    let items = body.get("input").and_then(Value::as_array);
    let count = items.map_or(0, Vec::len);
    // The first 4 items: the part of the history that is supposed never to
    // move. (Only meaningful once there are at least 4; a shorter history
    // prints the hash of what it has.)
    let first_items = items
        .map(|items| {
            short_hash(
                &items
                    .iter()
                    .take(4)
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        })
        .unwrap_or_else(|| "none".to_string());
    format!(
        "key={} instructions={} tools={} items={} first_items={}",
        body.get("prompt_cache_key")
            .and_then(Value::as_str)
            .unwrap_or("none"),
        hash_of("instructions"),
        hash_of("tools"),
        count,
        first_items
    )
}

/// The first value found under `key`, at any depth.
fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|inner| find_key(inner, key))),
        Value::Array(items) => items.iter().find_map(|inner| find_key(inner, key)),
        _ => None,
    }
}

/// What the provider itself says about the cache of one finished call.
///
/// GPT-5.6 and later answer with a `prompt_cache_diagnostics` object (`type`,
/// `reason`, `comparison_reusable_tokens`, `cache_missed_tokens`) and count
/// writes apart from reads in `input_tokens_details`. Both are the provider's
/// own account of a miss — `tools_changed`, say — which is worth more than
/// anything inferred from our side of the wire. Searched at any depth because
/// the subscription endpoint is a restricted variant of the API and has not
/// always put things where the documentation does. `None` when the response
/// says nothing about either.
pub(crate) fn provider_cache_account(event: &Value) -> Option<String> {
    let diagnostics = find_key(event, "prompt_cache_diagnostics").filter(|value| !value.is_null());
    let written = find_key(event, "cache_write_tokens").filter(|value| !value.is_null());
    if diagnostics.is_none() && written.is_none() {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(diagnostics) = diagnostics {
        parts.push(format!("diagnostics={diagnostics}"));
    }
    if let Some(written) = written {
        parts.push(format!("cache_write_tokens={written}"));
    }
    Some(parts.join(" "))
}

/// The provider's own account of this call's cache, as fields the book can
/// hold.
///
/// The same `prompt_cache_diagnostics` object `provider_cache_account` prints,
/// parsed once here so it can travel structurally: `type` says whether the
/// prefix was reused, `reason` says why not when it was not, and the two token
/// counts say what the miss cost and what the compared response could have
/// given back. Read at any depth for the same reason the text reader is: the
/// subscription is a restricted variant of the API and has not always put
/// things where the documentation does.
///
/// `None` when the response carries no diagnosis with a `type` — a provider
/// that says nothing is not a provider that hit.
fn provider_cache_diagnostics(
    event: &Value,
) -> Option<crate::cache_diag::ProviderCacheDiagnostics> {
    let diagnostics =
        find_key(event, "prompt_cache_diagnostics").filter(|value| value.is_object())?;
    let kind = diagnostics
        .get("type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|kind| !kind.is_empty())?
        .to_string();
    let text = |key: &str| {
        diagnostics
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let count = |key: &str| diagnostics.get(key).and_then(Value::as_u64);
    Some(crate::cache_diag::ProviderCacheDiagnostics {
        kind,
        reason: text("reason"),
        cache_missed_tokens: count("cache_missed_tokens"),
        comparison_reusable_tokens: count("comparison_reusable_tokens"),
        // The write side is not inside the diagnostics object in the docs: it
        // rides in `input_tokens_details`, so it is searched for separately.
        cache_write_tokens: count("cache_write_tokens")
            .or_else(|| find_key(event, "cache_write_tokens").and_then(Value::as_u64)),
    })
}

/// What goes in `prompt_cache_key`: the key the provider uses to find the
/// prefix it cached for the previous call of this same conversation.
///
/// Without it the ChatGPT subscription (endpoint Responses, `store: false`)
/// never hits its own cache: the log of 2026-12-02 shows
/// `prefix intact; 11/13 messages shared with the previous call input=13126
/// cached=Some(0) hit=0%` on every turn, and «caché 3 %» across 11 calls to
/// `gpt-6.2-sol`. The provider cannot know two requests are the same
/// conversation when the only thing that says so is a field Blazer never sent.
///
/// The rule is Codex's (`codex-rs/core/src/client.rs`,
/// `prompt_cache_key_policy` / `session_derived_cache_key`): the session id by
/// default; for a sub-agent, `<origin>:<parent thread>` — a child is launched
/// with the parent's system prompt, so the parent's cached prefix is the one
/// worth reusing. Blazer's origin for a child is `subagent`.
fn prompt_cache_key(session_id: Option<&str>, session_parent: Option<&str>) -> Option<String> {
    let parent = session_parent.map(str::trim).filter(|id| !id.is_empty());
    if let Some(parent) = parent {
        return Some(format!("subagent:{parent}"));
    }
    session_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// The session the subscription derives cache affinity from: the parent's for a
/// sub-agent, the conversation's own otherwise.
///
/// Codex builds both `session-id` and `thread-id` from the same identity
/// (`codex-api/src/requests/headers.rs`: `build_session_headers`), and sorts a
/// child's out on the parent's — a sub-agent starts with its parent's system
/// prompt, so the parent's cached prefix is the one worth reusing. Blazer has
/// one conversation per thread, so both headers carry this value.
fn affinity_session(session_id: Option<&str>, session_parent: Option<&str>) -> Option<String> {
    let parent = session_parent.map(str::trim).filter(|id| !id.is_empty());
    if let Some(parent) = parent {
        return Some(parent.to_string());
    }
    session_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// The last response id of each conversation, so the call after it can ask the
/// provider to compare against it.
///
/// The provider's own diagnosis is the only voice that can settle why a prefix
/// that is identical call after call is still not reused (lote 88 left exactly
/// that open). Asking for it is one field — `prompt_cache_options.
/// comparison_response_id` — and the id it names is the previous response of
/// this same conversation, never another's: two ids mixed would ask about
/// somebody else's prefix and answer about it.
///
/// One map for the whole process, keyed by endpoint host and conversation,
/// because the client that talks to the provider is shared across sessions
/// (`RuntimeProvider.client`) and rebuilt per turn on some surfaces — the id
/// has to outlive both.
static LAST_RESPONSE_ID_BY_CONVERSATION: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, (u64, String)>>,
> = std::sync::LazyLock::new(Default::default);

/// Insertion order, so the oldest conversation is the one evicted.
static NEXT_RESPONSE_ID_SEQUENCE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

/// Bounded like every other per-conversation memory in the process.
const LAST_RESPONSE_IDS_KEPT: usize = 256;

/// The endpoint a call goes to: host and port, which is what identifies a
/// server and what both process-wide memories are keyed by.
///
/// The host alone was not enough. A response id means nothing to a different
/// server, and a port is part of which server answered — a local runtime, a
/// stand-in for tests, a relay and the real API can all share `127.0.0.1`.
/// Two calls that would be pooled together are two calls of the same endpoint,
/// and nothing else is.
fn endpoint_key(url: &str) -> String {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return url.to_string();
    };
    let Some(host) = parsed.host_str() else {
        return url.to_string();
    };
    match parsed.port_or_known_default() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// The key one conversation's last response is remembered under.
///
/// The endpoint is part of it: a response id means nothing to a different
/// provider, and two of them can share a conversation id (the web's and a
/// TUI's, a sub-agent's and its parent's).
fn conversation_key(url: &str, conversation: &str) -> String {
    format!("{}|{conversation}", endpoint_key(url))
}

/// The response the conversation ended with last time, when one is known.
fn last_response_id_of(key: &str) -> Option<String> {
    let map = LAST_RESPONSE_ID_BY_CONVERSATION.lock().ok()?;
    map.get(key).map(|(_, id)| id.clone())
}

/// Remember the response this call ended with, for the conversation's next one.
fn remember_response_id(key: &str, id: &str) {
    let Ok(mut map) = LAST_RESPONSE_ID_BY_CONVERSATION.lock() else {
        return;
    };
    let sequence = NEXT_RESPONSE_ID_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if map.len() >= LAST_RESPONSE_IDS_KEPT && !map.contains_key(key) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (sequence, _))| *sequence)
            .map(|(key, _)| key.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key.to_string(), (sequence, id.to_string()));
}

/// Whether to ask this endpoint for its own account of the cache.
///
/// `prompt_cache_options` is OpenAI's, and the two paths that use it are the
/// subscription (Codex's endpoint, `chatgpt.com/backend-api/codex`) and the
/// official Responses API (`api.openai.com`, lote 86). Any other `/responses`
/// endpoint is somebody else's server, where the field is ignored at best and a
/// 400 at worst — and a diagnosis is never worth a failed call.
///
/// The subscription is a restricted variant of the API and may refuse the field
/// outright; that is handled where the request is sent
/// (`diagnostics_refused`), not here.
fn asks_for_cache_diagnostics(url: &str) -> bool {
    carries_codex_affinity(url)
}

/// The endpoints that have refused `prompt_cache_options`, by endpoint, for the
/// rest of the process.
///
/// The subscription may answer
/// `400 {"detail":"Unsupported parameter: prompt_cache_options"}`, and that is
/// not a failure to retry with backoff: it is the endpoint telling us, once,
/// that it has no diagnostics. Asking again on every call would cost one
/// refused request per call, so the answer is remembered here and the field is
/// simply not sent again.
///
/// **One endpoint, one entry.** The subscription (a restricted variant) may
/// refuse the field while `api.openai.com` answers it, and a person can hold
/// both in the same process — a TUI in server mode relays through one while the
/// server talks to the other. A single flag for the whole process let the first
/// refusal disarm everybody else's account of the cache, and it is also what
/// made two tests that never talked to the same endpoint interfere (the
/// intermittent red of 04-12). See [`endpoint_key`].
static DIAGNOSTICS_REFUSED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::LazyLock::new(Default::default);

fn diagnostics_refused(url: &str) -> bool {
    let Ok(refused) = DIAGNOSTICS_REFUSED.lock() else {
        return false;
    };
    refused.contains(&endpoint_key(url))
}

/// Whether this refusal is the endpoint saying it has no diagnostics.
///
/// A 400 that names the field is the documented shape; anything else — a 429, a
/// 500, a 400 about `input` — is somebody else's problem and must travel to the
/// caller untouched.
fn refuses_cache_diagnostics(status: u16, detail: &str) -> bool {
    status == 400
        && (detail.contains("prompt_cache_options") || detail.contains("comparison_response_id"))
}

/// Remember that this endpoint refuses the field, and say so once, clearly.
fn refuse_cache_diagnostics(url: &str, detail: &str) {
    let endpoint = endpoint_key(url);
    let first_time = match DIAGNOSTICS_REFUSED.lock() {
        Ok(mut refused) => refused.insert(endpoint.clone()),
        Err(_) => true,
    };
    if !first_time {
        return;
    }
    let body: String = detail.chars().take(300).collect();
    tracing::warn!(
        target: "blazer::cache",
        endpoint = %endpoint,
        "the endpoint refused prompt_cache_options.comparison_response_id: the call is being \
         repeated without it, and this process will not ask this endpoint again. Provider's \
         answer: {body}"
    );
}

/// Forget every refusal. Tests only: the memory is per endpoint and per process
/// by design.
#[cfg(test)]
pub(crate) fn forget_refused_diagnostics() {
    if let Ok(mut refused) = DIAGNOSTICS_REFUSED.lock() {
        refused.clear();
    }
}

/// The `id` of the response a frame is about, when it names one.
///
/// `response.created` and `response.completed` both carry it
/// (`response.id`). Read from either: the terminal snapshot is the one that
/// makes a completed response comparable, and the created one is the fallback
/// for an endpoint that closes the stream without repeating it.
fn response_id_in(event: &Value) -> Option<&str> {
    event
        .get("response")
        .and_then(|response| response.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// The header that hands a turn its sticky routing token.
const TURN_STATE_HEADER: &str = "x-codex-turn-state";

/// Whether this endpoint is one of OpenAI's: the only place Codex sends its
/// affinity headers, and the only place they mean anything.
///
/// `ProviderConfig` carries no provider id down here — the request knows the
/// URL it is about to call. The subscription answers on the fixed
/// `/backend-api/codex` path; the public API is `api.openai.com`. Anything
/// else is somebody else's server: our conversation id buys no cache there and
/// is not its business.
fn carries_codex_affinity(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    host == "api.openai.com"
        || host.ends_with(".api.openai.com")
        || host == "chatgpt.com"
        || host.ends_with(".chatgpt.com")
        || url.path().contains("/backend-api/codex")
}

/// Attach what the subscription routes and caches by.
///
/// `prompt_cache_key` alone did not make `gpt-6.2-sol` reuse anything
/// (2026-12-03: 0 cached tokens on every call of a 20k prefix, while
/// `gpt-6.1-terra` hit 96-98 % with the same body). Codex's own comment names
/// the missing half: «ChatGPT derives cache affinity from the Responses
/// session-id header» (`core/src/client.rs`). It sends `session-id`,
/// `thread-id` and `x-client-request-id` on every Responses request
/// (`codex-api/src/endpoint/responses.rs`); the last one is the request's own,
/// so two calls of one conversation never look like a retry of each other.
///
/// Nothing is invented here: with no conversation there is no claim to make, so
/// a request that belongs to none sends none of the three.
fn apply_affinity_headers(
    mut request: reqwest::RequestBuilder,
    session: Option<&str>,
    turn_state: Option<&crate::llm::TurnState>,
) -> reqwest::RequestBuilder {
    if let Some(session) = session {
        request = request
            .header("session-id", session)
            .header("thread-id", session)
            .header("x-client-request-id", uuid::Uuid::new_v4().to_string());
    }
    if let Some(token) = turn_state.and_then(crate::llm::TurnState::token) {
        request = request.header(TURN_STATE_HEADER, token);
    }
    request
}

/// The summary lines inside a reasoning item, in order.
///
/// Empty for an item that carries none — which is the normal state on
/// `output_item.added`, and also whenever the request did not ask for a
/// summary. Blank entries are dropped so they cannot produce an empty
/// `<think></think>` that renders as a stray empty block.
fn summary_texts(item: &Value) -> Vec<String> {
    item.get("summary")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("summary_text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Record a reasoning item, letting a later, fuller copy replace an earlier one.
///
/// The same item arrives twice — once as a shell on `output_item.added`, once
/// complete on `output_item.done` — so matching on `id` is what keeps the list
/// one-entry-per-item instead of two. An item with no id at all is appended
/// rather than dropped: an unknown shape is better replayed than discarded,
/// since the provider is the only one that can read it.
fn upsert_reasoning_item(items: &mut Vec<Value>, item: Value) {
    let id = item.get("id").and_then(Value::as_str).map(str::to_string);
    let Some(id) = id else {
        items.push(item);
        return;
    };
    match items
        .iter()
        .position(|existing| existing.get("id").and_then(Value::as_str) == Some(id.as_str()))
    {
        Some(index) => items[index] = item,
        None => items.push(item),
    }
}

/// Reasoning items from the terminal snapshot, for the case where they never
/// arrived as their own `output_item.done`.
///
/// The item is kept whole and VERBATIM: it is opaque, and re-serializing it
/// after parsing is how it stops decrypting on the other side. Only the ones
/// that carry a blob are kept — a shell with no `encrypted_content` is not
/// something the provider will accept back.
fn salvage_final_reasoning(event: &Value, items: &mut Vec<Value>) {
    let Some(output) = event
        .get("response")
        .and_then(|response| response.get("output"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for item in output {
        if item.get("type").and_then(Value::as_str) == Some("reasoning")
            && item.get("encrypted_content").is_some_and(|blob| !blob.is_null())
        {
            upsert_reasoning_item(items, item.clone());
        }
    }
}

/// Tool calls from the same terminal event, for the case where the arguments
/// never streamed either.
///
/// Keyed by position in `output` so the ordering matches what the delta path
/// builds from `output_index`.
fn salvage_final_calls(event: &Value, calls: &mut BTreeMap<u64, PendingCall>) {
    let Some(output) = event
        .get("response")
        .and_then(|response| response.get("output"))
        .and_then(Value::as_array)
    else {
        return;
    };

    for (index, item) in output.iter().enumerate() {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            continue;
        }
        calls.insert(
            index as u64,
            PendingCall {
                id: item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                arguments: item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
        );
    }
}

impl OpenAiResponsesClient {
    pub fn new(config: ProviderConfig) -> Self {
        Self {
            config,
            // The shared client, not one per instance: a `Client` carries the
            // TLS connector, and building one reloads the system CA store
            // (~12 ms) — the cost the TUI paid hundreds of times per turn.
            http: crate::llm::shared_http_client(),
        }
    }

    fn model(&self) -> String {
        self.config.model_name.clone().unwrap_or_default()
    }

    fn responses_url(&self) -> String {
        let base = self.config.base_url.trim_end_matches('/');
        // Accept a base already pointing at the endpoint so a hand-written
        // config (the ChatGPT backend path, for instance) is not mangled.
        if base.ends_with("/responses") {
            return base.to_string();
        }
        format!("{base}/responses")
    }

    /// Conversation turns as Responses input items. Assistant turns use
    /// `output_text`, everything else `input_text` — the API rejects the wrong
    /// one for the role.
    ///
    /// `preserve_reasoning` gates the round-trip: when on, a prior assistant
    /// turn's encrypted reasoning items are appended BEFORE the output item
    /// they produced, in the order received, VERBATIM. Responses providers
    /// validate that order: moving a `function_call` ahead of its reasoning
    /// made Muse Spark accept the first tool call and reject its continuation.
    /// They are opaque — parsing them to re-serialize is how they stop
    /// decrypting on the other side. When off, the items do not travel: each
    /// one is prompt tokens, and the toggle governs cost.
    ///
    /// `vision_supported` gates image attachments the same way the Chat
    /// Completions path gates them: on, an image becomes an `input_image`
    /// part; off, it becomes a text note instead so nothing silently vanishes.
    fn build_input(
        input: &ChatInput,
        preserve_reasoning: bool,
        vision_supported: bool,
    ) -> Vec<Value> {
        let mut items = Vec::new();
        for message in &input.messages {
            // A tool result is NOT a message here.
            //
            // Chat Completions carries one as `role: "tool"`; the Responses API
            // has no such role and refuses the whole request:
            //
            //   invalid type tool, supported values are assistant, system,
            //   developer and user
            //
            // It wants a `function_call_output` item instead. Nothing hit this
            // while the text protocol was in use — tool results rode inside
            // ordinary user text — so the first native turn was the first turn
            // that ever produced a `tool` role, and it 400'd before running
            // anything.
            if message.role == "tool" {
                items.push(json!({
                    "type": "function_call_output",
                    "call_id": message.tool_call_id.clone().unwrap_or_default(),
                    "output": message.content,
                }));
                continue;
            }

            // A Responses output is ordered. Reasoning precedes the message or
            // function call it produced, and the continuation must replay that
            // order. `ChatMessage` stores the trace beside the visible output,
            // so reconstruct it here before emitting either output shape.
            if preserve_reasoning && message.role == "assistant" {
                if let Some(crate::llm::ReasoningTrace::Encrypted { items: encrypted }) =
                    message.reasoning_trace.as_ref()
                {
                    items.extend(encrypted.iter().cloned());
                }
            }

            let content_type = if message.role == "assistant" {
                "output_text"
            } else {
                "input_text"
            };
            if !message.images.is_empty() {
                // Images push the content into an array regardless of whether
                // there is text: an image with no caption is still a turn
                // worth sending, unlike an empty text-only message below.
                let mut content = vec![json!({"type": content_type, "text": message.content})];
                content.extend(
                    message
                        .images
                        .iter()
                        .map(|img| Self::responses_media_part(img, content_type, vision_supported)),
                );
                items.push(json!({ "role": message.role, "content": content }));
            } else if !message.content.is_empty() || message.tool_calls.is_none() {
                // An assistant turn that called tools may carry no text at
                // all, and an empty content item is itself rejected.
                items.push(json!({
                    "role": message.role,
                    "content": [{"type": content_type, "text": message.content}],
                }));
            }
            // The call itself is a sibling item, not part of the message. Its
            // `call_id` is what pairs it with the output above on the next turn.
            if let Some(calls) = message.tool_calls.as_ref() {
                for call in calls {
                    items.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        // A string, always: the API takes the raw JSON text,
                        // not a parsed object.
                        "arguments": match &call.arguments {
                            Value::String(raw) => raw.clone(),
                            other => other.to_string(),
                        },
                    }));
                }
            }
        }
        items
    }

    /// One image attachment as a Responses content part: `input_image` with a
    /// data URI, or a text note (same `content_type` as the surrounding
    /// message) when it cannot be sent — the attachment is audio/video (no
    /// media part exists on this wire format's user content), vision is off,
    /// or the file could not be read. Never a panic.
    fn responses_media_part(
        img: &ImageAttachment,
        content_type: &str,
        vision_supported: bool,
    ) -> Value {
        if let Some(kind) = MediaKind::of(&img.mime_type) {
            return json!({"type": content_type, "text": media_unsupported_note(&img.path, kind)});
        }
        if !vision_supported {
            return json!({"type": content_type, "text": vision_unsupported_note(img)});
        }
        match image_base64(img) {
            Ok((mime, data)) => json!({
                "type": "input_image",
                "image_url": format!("data:{mime};base64,{data}"),
            }),
            Err(note) => json!({"type": content_type, "text": note}),
        }
    }

    /// Tools in the Responses shape: flat, not wrapped in `{type: "function",
    /// function: {...}}` the way Chat Completions nests them.
    fn build_tools(input: &ChatInput) -> Option<Vec<Value>> {
        let tools = input.tools.as_ref()?;
        if tools.is_empty() {
            return None;
        }
        Some(
            tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "name": tool.name,
                        "description": tool.description,
                        // NOT required — the API asks only for `type`, `name`
                        // and `parameters`. Sent explicitly, and `false`,
                        // because `strict: true` enforces the schema through
                        // structured outputs: every property must appear in
                        // `required` and `additionalProperties` must be false.
                        // Our schemas do neither, so opting in would turn
                        // working tools into rejected ones. Codex sends `false`
                        // for the same reason.
                        //
                        // (An earlier version of this comment claimed its
                        // absence caused a 400. It did not — that was
                        // `role: "tool"` in the input. Left corrected rather
                        // than deleted because the wrong reason is the kind of
                        // thing that gets copied.)
                        "strict": false,
                        "parameters": tool.parameters,
                    })
                })
                .collect(),
        )
    }
}

impl LlmProvider for OpenAiResponsesClient {
    fn stream_limits(&self) -> Option<crate::stream_guard::StreamLimits> {
        Some(self.config.stream_limits)
    }

    fn variant_id(&self) -> Option<&str> {
        self.config.variant.as_ref().map(|variant| variant.id.as_str())
    }

    fn health(&self) -> Pin<Box<dyn Future<Output = Result<LlmHealth>> + Send + '_>> {
        Box::pin(async move {
            // `/responses` has no GET probe, so ask the models list on the same
            // host instead of POSTing a real (billable) request.
            let base = self.config.base_url.trim_end_matches('/');
            let url = format!("{}/models", base.trim_end_matches("/responses"));
            let mut request = self.http.get(&url);
            if let Some(key) = self
                .config
                .api_key
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                request = request.bearer_auth(key);
            }
            let status = match request.send().await {
                Ok(response) if response.status().is_success() => "ok".to_string(),
                Ok(response) => format!("http_{}", response.status().as_u16()),
                Err(e) => return Err(anyhow::anyhow!("responses health failed: {e}")),
            };
            Ok(LlmHealth {
                status,
                slots_idle: None,
                slots_processing: None,
            })
        })
    }

    fn stream_completion(
        &self,
        mut input: ChatInput,
        cancel: CancellationToken,
    ) -> mpsc::Receiver<StreamEvent> {
        let (tx, rx) = mpsc::channel(64);

        let model = self.model();
        let url = self.responses_url();
        input.apply_image_request_limits();
        let http = self.http.clone();
        let api_key = self.config.api_key.clone().unwrap_or_default();
        let preserve_reasoning = self.config.preserve_reasoning;
        // Same vision gate the Chat Completions path applies — a model
        // without it gets a text note instead of an input_image it would
        // reject.
        let vision_supported = self.config.vision_supported;
        // Raw passthrough layers (see llm::merge_extra_body).
        let input_extra_body = input.extra_body.clone();
        let config_extra_body = self.config.extra_body.clone();
        // What this MODEL's own variant adds; merged before the raw layers,
        // which only fill what is still absent (llm::merge_extra_body).
        let variant_body = self.config.variant.as_ref().and_then(|v| v.body.clone());
        // The variant's system text, resolved once against this request's
        // prompt so the `instructions` below carry it exactly once — at the
        // end, behind a blank line (see `variants::prompt_for_binding`).
        let variant_system = crate::variants::prompt_for_binding(
            self.config.variant.as_ref(),
            &input.system,
        );
        let extra_headers = self.config.extra_headers.clone();
        let stream_limits = self.config.stream_limits;
        // See llm::opencode_session_header — per-request, because the provider
        // config (and the client built from it) is shared across sessions.
        let session_id = input.session_id.clone();
        // Codex sends this on every Responses request, and the ChatGPT
        // subscription is exactly the endpoint that needs it: `store: false`
        // means the provider keeps no conversation, so the cache key is the
        // only thing that says which prefix to reuse. See `prompt_cache_key`.
        let cache_key = prompt_cache_key(
            input.session_id.as_deref(),
            input.session_parent.as_deref(),
        );
        // What the provider's own diagnosis needs: the response this
        // conversation ended with last time, and the key it is remembered
        // under. `None` on the first call of a conversation — there is nothing
        // to compare it with yet — so the field never rides a request that has
        // no earlier response to name.
        let conversation = cache_key.as_deref().map(|key| conversation_key(&url, key));
        let comparison_response_id = conversation.as_deref().and_then(last_response_id_of);
        // The ids the subscription routes and caches by, and the turn's
        // sticky-routing token. Both are per-request here because the provider
        // config (and the client built from it) is shared by every session and
        // every turn.
        let affinity_session = affinity_session(
            input.session_id.as_deref(),
            input.session_parent.as_deref(),
        );
        let turn_state = input.turn_state.clone();
        let max_tokens = input.max_tokens.or(self.config.max_tokens);
        // Per-turn wins over the model-wide setting (see ChatInput).
        let effort = input
            .reasoning_effort
            .clone()
            .filter(|effort| !effort.trim().is_empty())
            .or_else(|| self.config.reasoning_effort.clone());
        // The level that follows when nobody chose one. It has to be resolved
        // HERE, and not at each construction site: this is the only place that
        // knows both the model and the endpoint — the subscription is a URL, not
        // a provider id — and every surface that reaches it (the TUI, the web,
        // the relay, a sub-agent) must get the same answer.
        let subscription = is_chatgpt_subscription(&url, self.config.chatgpt_plan);
        let effort = match effort.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
            Some(level) if level != "none" => Some(level.to_string()),
            // `none` says "do not think", and a `gpt-6*` has no such rung: the
            // honest translation is to omit the level and let the model use its
            // own. Dropping the whole block instead also drops the summary and
            // the encrypted items, which is the other half of this finding.
            Some(_) if subscription => None,
            // Nothing chosen, for an endpoint whose models have their own
            // level: Codex's per-model default (see
            // `reasoning::CHATGPT_DEFAULT_EFFORTS`). A model the table does not
            // know answers `None`, and `None` means "no level" — never another
            // provider's.
            _ if subscription => {
                crate::reasoning::chatgpt_default_effort(&model).map(str::to_string)
            }
            _ => None,
        };
        // The same chain every other client runs (see
        // `ProviderConfig::turn_sampling`), then what this endpoint accepts.
        // The Responses API reads `temperature` for a model that does not
        // reason; a plan request, and every model the plan serves, reads
        // nothing at all — the filter drops it and says so once.
        let thinking = effort.is_some() || subscription;
        let sampling = self
            .config
            .accepted_sampling(&model, self.config.turn_sampling(&model, &input, thinking));
        let temperature = sampling.temperature;

        tokio::spawn(async move {
            let start = Instant::now();
            let mut body = json!({
                "model": model,
                "input": Self::build_input(&input, preserve_reasoning, vision_supported),
                "stream": true,
                // Blazer keeps the transcript itself; letting the server also
                // retain it would fork the source of truth and leave data behind
                // on someone else's account.
                "store": false,
            });
            if let Some(key) = cache_key {
                body["prompt_cache_key"] = json!(key);
            }
            // Ask the provider to audit this call against the response the last
            // one produced. Setting it only requests diagnostics: the docs are
            // explicit that it loads no earlier conversation and changes no
            // caching behaviour, so this is a measurement, not a lever.
            if let (Some(id), true) = (
                comparison_response_id.as_deref(),
                asks_for_cache_diagnostics(&url) && !diagnostics_refused(&url),
            ) {
                body["prompt_cache_options"] = json!({ "comparison_response_id": id });
            }
            // `instructions` carries the final system prompt: the request's
            // own, with the variant's text appended when there is one. An
            // empty prompt with a variant text still gets instructions.
            if let Some(instructions) =
                variant_system.or_else(|| (!input.system.trim().is_empty()).then(|| input.system.clone()))
            {
                body["instructions"] = json!(instructions);
            }
            if let Some(max) = max_tokens {
                if accepts_max_output_tokens(subscription) {
                    body["max_output_tokens"] = json!(max);
                }
            }
            if let Some(tools) = Self::build_tools(&input) {
                body["tools"] = json!(tools);
                // Both always sent once there are tools, matching codex. The
                // endpoint wants to be told how to choose and whether it may
                // call several at once; leaving them out is part of what made
                // the first native request a 400.
                body["tool_choice"] = input.tool_choice.clone().unwrap_or_else(|| json!("auto"));
                body["parallel_tool_calls"] = json!(false);
            }
            // Recorded further down, once the body is complete — see the
            // `wire_log` call after the reasoning block. Capturing what we SEND
            // is the half that was missing: the frames alone show a model
            // mixing its native `to=tool` syntax into our XML protocol without
            // showing what we asked it for.
            // Reasoning models reject `temperature`; only send it when the
            // request isn't a reasoning one.
            match effort.as_deref() {
                Some(level) => {
                    body["reasoning"] = json!({
                        // Without a summary the reasoning is billed and never
                        // shown — the same trap as Anthropic's `display`.
                        "effort": level,
                        "summary": "auto",
                    });
                    // Without this ask the reasoning items never arrive, and
                    // with `store: false` they are the ONLY way reasoning
                    // survives a turn — so the round-trip depends on it.
                    body["include"] = json!(["reasoning.encrypted_content"]);
                }
                // The subscription always reasons; a model nobody described
                // just cannot be told a level. Sending the block with only the
                // summary is what Codex does for a model with no default, and
                // it keeps the summary and the encrypted items coming — which
                // is precisely what an absent block loses.
                None if subscription => {
                    body["reasoning"] = json!({ "summary": "auto" });
                    body["include"] = json!(["reasoning.encrypted_content"]);
                }
                // Effort absent, for every other endpoint. Normally that means
                // a plain request where temperature applies — but not
                // everywhere, and only when something actually declared one
                // (request, model, provider or family table) — no built-in
                // default.
                None if accepts_temperature(subscription) => {
                    if let Some(temperature) = temperature {
                        body["temperature"] = json!(temperature);
                    }
                }
                None => {}
            }
            // The model's own variant, then raw passthrough LAST: request-level
            // wins over provider-level, both lose to anything managed above
            // (llm::merge_extra_body).
            crate::llm::merge_extra_body(&mut body, variant_body.as_ref());
            crate::llm::merge_extra_body(&mut body, input_extra_body.as_ref());
            crate::llm::merge_extra_body(&mut body, config_extra_body.as_ref());

            // The body exactly as it goes out, after every passthrough layer.
            //
            // Only the responses came back before this, which is half a
            // conversation: a model mixing its native `to=tool_name` syntax
            // into our XML protocol tells you nothing until you can see which
            // of the two we actually asked it for. Redaction happens inside
            // `record`.
            if crate::wire_log::enabled() {
                crate::wire_log::record(
                    crate::wire_log::Wire::Request,
                    &url,
                    &model,
                    &body.to_string(),
                );
            }

            // The head as the provider will read it, hashed. Always on (one
            // short line per call): the relay is the only machine that sees
            // this body in server mode, and it is the body the cache answers to.
            let head = request_head_fingerprint(&body);
            tracing::info!(target: "blazer::cache", model = %model, "request head: {head}");

            // The request is rebuilt from `body` on each attempt, so the one
            // refusal worth repeating — an endpoint that does not know the
            // diagnostics field — can drop it and send the SAME call again.
            let mut asking_for_diagnostics = body.get("prompt_cache_options").is_some();
            // The first-byte limit starts with the request and covers the wait
            // for the response head too. Cancellable, so a pause need not wait
            // out a long prefill.
            let mut clock = crate::stream_guard::StreamClock::start(stream_limits);
            let response = loop {
                let mut request = http.post(&url).json(&body);
                if !api_key.trim().is_empty() {
                    request = request.bearer_auth(&api_key);
                }
                request = crate::llm::apply_extra_headers(request, &extra_headers);
                request = crate::llm::apply_opencode_session_header(
                    request,
                    &url,
                    session_id.as_deref(),
                    &extra_headers,
                );
                if carries_codex_affinity(&url) {
                    request = apply_affinity_headers(
                        request,
                        affinity_session.as_deref(),
                        turn_state.as_deref(),
                    );
                }

                let sent = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        debug!("responses: cancelled before the response");
                        let _ = tx
                            .send(StreamEvent::Done {
                                tokens_predicted: 0,
                                tokens_evaluated: 0,
                                duration_ms: start.elapsed().as_millis() as u64,
                                finish_reason: None,
                            })
                            .await;
                        return;
                    }
                    sent = tokio::time::timeout_at(clock.deadline(), request.send()) => sent,
                };
                let sent = match sent {
                    Ok(sent) => sent,
                    Err(_) => {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: clock.stall_message(),
                            })
                            .await;
                        return;
                    }
                };
                let response = match sent {
                    Ok(response) => response,
                    Err(e) => {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: format!("responses request failed: {e}"),
                            })
                            .await;
                        return;
                    }
                };
                // The turn's sticky-routing token, if this answer carried one:
                // the endpoint hands it out on the turn's first request and
                // every later request of the same turn must replay it. Read
                // before the status check because a refusal is still part of
                // the turn's routing.
                if let Some(state) = turn_state.as_deref() {
                    if let Some(token) = response
                        .headers()
                        .get(TURN_STATE_HEADER)
                        .and_then(|value| value.to_str().ok())
                    {
                        state.remember(token);
                    }
                }
                // Before the first token on purpose: the bar should update
                // while the answer is still being written.
                let windows = crate::usage::windows_from_codex_headers(response.headers());
                if response.status().is_success() {
                    if !windows.is_empty() {
                        let _ = tx.send(StreamEvent::Usage(windows)).await;
                    }
                    break response;
                }
                let status = response.status().as_u16();
                let hint = crate::llm::retry_hint_prefix(response.headers());
                let detail = response.text().await.unwrap_or_default();
                // The one refusal worth repeating: the endpoint does not know
                // the diagnostics field. It costs the person nothing — the
                // same call goes out again without it — and the answer is
                // remembered for the rest of the process.
                if asking_for_diagnostics && refuses_cache_diagnostics(status, &detail) {
                    refuse_cache_diagnostics(&url, &detail);
                    asking_for_diagnostics = false;
                    if let Some(body) = body.as_object_mut() {
                        body.remove("prompt_cache_options");
                    }
                    // The refused attempt does not count against this call's
                    // clock: the person is waiting for an answer, not for a
                    // diagnostic.
                    clock = crate::stream_guard::StreamClock::start(stream_limits);
                    continue;
                }
                // Every other refusal travels untouched. Read before the status
                // check on purpose: a 429 is exactly the moment the user most
                // needs to see what is left and when it comes back.
                if !windows.is_empty() {
                    let _ = tx.send(StreamEvent::Usage(windows.clone())).await;
                }
                // The body of a refusal says exactly which field the endpoint
                // did not accept, and it was the one thing the capture did not
                // keep — so a 400 could only be read off the user's screen,
                // truncated to 500 characters.
                if crate::wire_log::enabled() {
                    crate::wire_log::record(
                        crate::wire_log::Wire::HttpError,
                        &url,
                        &model,
                        &format!("{status} {detail}"),
                    );
                }
                let reset = subscription_reset_marker(status, &detail, &windows);
                let _ = tx
                    .send(StreamEvent::Error {
                        message: responses_http_error(&hint, status, &format!("{detail}{reset}")),
                    })
                    .await;
                return;
            };

            let mut stream = response.bytes_stream();
            let mut buf = String::new();
            let mut byte_carry: Vec<u8> = Vec::new();
            let mut reasoning_open = false;
            let mut calls: BTreeMap<u64, PendingCall> = BTreeMap::new();
            // Reasoning items exactly as the API sent them, for the round-trip.
            // Opaque on purpose: `encrypted_content` is server-side encrypted,
            // and any rewrite breaks it. Each item is kept whole — type, id,
            // summary, content, everything.
            let mut encrypted_items: Vec<Value> = Vec::new();
            let mut tok_pred = 0usize;
            let mut tok_eval = 0usize;
            // The cache slice of `tok_eval`, when the response reports one.
            // `None` (not 0) while nobody says anything. Responses has no
            // cache-write field at all, so that side is not a local: it goes
            // out as `None` below, which is the truth rather than a zero.
            let mut tok_cached: Option<u64> = None;
            let mut finish_reason: Option<String> = None;
            let mut done = false;
            // Did any delta actually reach the caller? Drives the salvage at
            // `response.completed` — see the comment there.
            let mut emitted_text = false;
            // The id this call's response goes by, when the endpoint names one.
            // Kept from `response.created` so a stream that closes without the
            // terminal snapshot's copy still leaves the conversation something
            // to be compared with next time.
            let mut current_response_id: Option<String> = None;
            // Same question for the reasoning summary, which some providers
            // stream and others only deliver whole on `output_item.done`.
            let mut emitted_reasoning = false;
            // How much reasoning text came through, for the empty-stream
            // diagnosis.
            let mut reasoning_chars: usize = 0;
            // The frame being assembled: an SSE event may span several `data:`
            // lines, and those are ONE payload joined by newlines, not one
            // payload each. Reading line by line made both halves unparseable
            // and dropped the event — the whole answer, if that was the event.
            let mut framing = SseFraming::default();
            // Whether the provider ended the stream on purpose with `[DONE]`.
            let mut saw_done_sentinel = false;
            // Whether the connection is over, so the tail of the buffer is a
            // frame too.
            let mut ended = false;

            'outer: loop {
                // One turn of the read loop: bytes, the end of the stream, or
                // the ending the clock or the surface asked for.
                enum Read {
                    Bytes(Vec<u8>),
                    Failed(String),
                    End,
                }
                let read = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        debug!("responses: cancelled");
                        break;
                    }
                    item = tokio::time::timeout_at(clock.deadline(), stream.next()) => match item {
                        Err(_) => Read::Failed(clock.stall_message()),
                        Ok(Some(Ok(bytes))) => Read::Bytes(bytes.to_vec()),
                        Ok(Some(Err(e))) => Read::Failed(format!("responses stream error: {e}")),
                        Ok(None) => Read::End,
                    },
                };
                match read {
                    Read::Bytes(bytes) => {
                        // Anything at all — a keep-alive comment, a summary
                        // delta, an argument fragment — proves the provider is
                        // alive.
                        clock.touch();
                        push_utf8_streaming(&mut byte_carry, &bytes, &mut buf);
                    }
                    Read::Failed(message) => {
                        let _ = tx.send(StreamEvent::Error { message }).await;
                        return;
                    }
                    Read::End => {
                        // A stream that dies between a `data:` line and the
                        // blank line that would have closed the frame still
                        // carries a whole event: close what is open instead of
                        // leaving it in the buffer.
                        ended = true;
                        buf.push_str("\n\n");
                    }
                }
                for frame in framing.take(&mut buf) {
                    let event_name = frame.event;
                    let data = frame.data.as_str();
                    if data.is_empty() || data == "[DONE]" {
                        saw_done_sentinel |= data == "[DONE]";
                        continue;
                    }
                    // Capture the frame before anything interprets it.
                    //
                    // `BLAZER_WIRE_LOG` covered the chat-completions
                    // path only, so the Responses API — the one
                    // ChatGPT subscriptions speak, and the one whose
                    // reasoning arrives in a shape nobody documents
                    // — was the single path you could not observe.
                    // That is backwards: it is the path where the
                    // surprises live.
                    if crate::wire_log::enabled() {
                        crate::wire_log::record(
                            crate::wire_log::Wire::Frame,
                            &url,
                            &model,
                            data,
                        );
                    }
                    let announced_error = event_name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case("error"));
                    let Ok(event) = serde_json::from_str::<Value>(data) else {
                        if announced_error {
                            let _ = tx
                                .send(StreamEvent::Error {
                                    message: crate::stream_guard::stream_error_message(
                                        &data.chars().take(500).collect::<String>(),
                                    ),
                                })
                                .await;
                            return;
                        }
                        continue;
                    };
                    // An error can arrive inside a 200 — the status
                    // line was sent before the provider failed —
                    // as `{"error":..}`, `{"type":"error",..}`,
                    // `event: error`, or a `response.failed`.
                    if let Some(detail) =
                        crate::stream_guard::stream_error_in_frame(event_name.as_deref(), &event)
                            .or_else(|| {
                                (event.get("type").and_then(Value::as_str)
                                    == Some("response.failed"))
                                .then(|| event.get("response"))
                                .flatten()
                                .and_then(|r| crate::stream_guard::stream_error_in_frame(None, r))
                            })
                    {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: crate::stream_guard::stream_error_message(&detail),
                            })
                            .await;
                        return;
                    }
                    let Some(kind) = event.get("type").and_then(Value::as_str) else {
                        continue;
                    };
                    match kind {
                        "response.output_text.delta" => {
                            if reasoning_open {
                                let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                                reasoning_open = false;
                            }
                            if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                                emitted_text = true;
                                if tx.send(StreamEvent::Token { content: delta.to_string() }).await.is_err() {
                                    break 'outer;
                                }
                            }
                        }
                        // The same text, whole. A provider that streams no
                        // deltas still answers, and this was the event that
                        // said so — ignored, so the turn came out empty while
                        // its own token counter said otherwise.
                        "response.output_text.done" => {
                            if emitted_text {
                                continue;
                            }
                            let Some(text) = event
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                            else {
                                continue;
                            };
                            if reasoning_open {
                                let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                                reasoning_open = false;
                            }
                            emitted_text = true;
                            if tx.send(StreamEvent::Token { content: text.to_string() }).await.is_err() {
                                break 'outer;
                            }
                        }
                        // The whole summary, in the event that exists to carry
                        // it whole (`reasoning_summary_text.done`). Only the
                        // streaming variant was read before, so a provider that
                        // sends the summary finished — and it is a provider this
                        // very endpoint has — produced "thinking 0" on a turn
                        // that had reasoned.
                        "response.reasoning_summary_text.done" => {
                            if emitted_reasoning || emitted_text {
                                continue;
                            }
                            let Some(text) = event
                                .get("text")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|text| !text.is_empty())
                            else {
                                continue;
                            };
                            emitted_reasoning = true;
                            reasoning_chars += text.chars().count();
                            let _ = tx
                                .send(StreamEvent::Token {
                                    content: format!("<think>{text}</think>"),
                                })
                                .await;
                        }
                        // Where one summary part ends and the next
                        // begins — the PROVIDER's boundary, not a
                        // guess at one.
                        //
                        // Each `…summary_text.delta` carries a whole
                        // part ("**Planning swarm-based repo
                        // analysis**"), never a character, so
                        // appending them raw ran `**A**` into `**B**`
                        // as `**A****B**` — which markdown reads as
                        // one unterminated bold run, mangling
                        // everything after it.
                        //
                        // The first attempt at this sniffed for a
                        // delta starting with `**`. A capture of the
                        // real traffic (BLAZER_WIRE_LOG, 2026-09-12)
                        // showed the API already announces each part
                        // with its own `summary_index`, so there is
                        // no need to guess: 20 deltas came with 20 of
                        // these.
                        "response.reasoning_summary_part.added" => {
                            if reasoning_open && emitted_reasoning && !emitted_text {
                                let _ = tx
                                    .send(StreamEvent::Token {
                                        content: "\n\n".into(),
                                    })
                                    .await;
                            }
                        }
                        // Only the summary is ever returned; the raw
                        // chain of thought stays server-side.
                        "response.reasoning_summary_text.delta" => {
                            if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                                // The guards below were written for
                                // `output_item.done` and never reached
                                // here, which is why the answer kept
                                // coming out with markup in it: ChatGPT
                                // does NOT send its summary in one
                                // item, it sends these deltas, and this
                                // arm had neither of them.
                                //
                                // Reasoning after the answer has begun
                                // opens a `<think>` the renderer's
                                // block is already past, so the tags
                                // land in the reply as text. These
                                // models reason, speak, and reason
                                // again — so this is the common case
                                // here, not an edge.
                                if emitted_text {
                                    continue;
                                }
                                if !reasoning_open {
                                    let _ = tx.send(StreamEvent::Token { content: "<think>".into() }).await;
                                    reasoning_open = true;
                                }
                                emitted_reasoning = true;
                                reasoning_chars += delta.chars().count();
                                let _ = tx.send(StreamEvent::Token { content: delta.to_string() }).await;
                            }
                        }
                        "response.output_item.added" => {
                            let item = event.get("item");
                            let is_call = item
                                .and_then(|i| i.get("type"))
                                .and_then(Value::as_str)
                                == Some("function_call");
                            if is_call {
                                let index = event
                                    .get("output_index")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                                let entry = calls.entry(index).or_default();
                                if let Some(item) = item {
                                    if let Some(id) = item.get("call_id").and_then(Value::as_str) {
                                        entry.id = id.to_string();
                                    }
                                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                                        entry.name = name.to_string();
                                    }
                                }
                            }
                            // Reasoning items are captured whole for
                            // replay, never read into a typed shape.
                            //
                            // On `added` the item is a shell: id,
                            // status, an empty summary and NO
                            // `encrypted_content` — the blob only
                            // exists on `done` below. Kept anyway so
                            // a stream cut short still replays the
                            // item's identity; `done` supersedes it.
                            if item
                                .and_then(|i| i.get("type"))
                                .and_then(Value::as_str)
                                == Some("reasoning")
                            {
                                if let Some(item) = item.cloned() {
                                    upsert_reasoning_item(&mut encrypted_items, item);
                                }
                            }
                        }
                        // Where the reasoning actually arrives.
                        //
                        // Measured against OpenCode Zen's Muse on
                        // 2026-09-11: `added` carries 0 bytes of
                        // `encrypted_content` and `done` carries
                        // 5522. Listening only to `added` meant
                        // every replayed reasoning item was an
                        // empty shell — the round-trip this whole
                        // mechanism exists for was sending nothing
                        // back, on every multi-turn conversation.
                        "response.output_item.done" => {
                            let Some(item) = event.get("item") else {
                                continue;
                            };
                            if item.get("type").and_then(Value::as_str)
                                == Some("reasoning")
                            {
                                // The visible half of the same item.
                                //
                                // Modern reasoning models keep the
                                // real chain of thought server-side
                                // and return only a summary, and
                                // this provider delivers that
                                // summary WHOLE, here, rather than
                                // as `reasoning_summary_text.delta`
                                // events. Listening only for the
                                // deltas meant the summary was
                                // asked for, billed, and then
                                // silently dropped — "thinking 0"
                                // on a turn that had reasoned for
                                // 458 tokens.
                                //
                                // One block per entry: `summary` is
                                // an array because the model may
                                // reason in separate passes, and
                                // running them together would read
                                // as one confused thought.
                                // `!emitted_text` is the other half,
                                // and it is not an optimisation.
                                // A turn with tool calls reasons
                                // AGAIN after the answer has begun,
                                // and a `<think>` opened at that
                                // point reaches a renderer whose
                                // thinking block is already closed
                                // — so the tags land in the reply
                                // as literal text. Losing a late
                                // summary beats printing markup
                                // into the answer.
                                if !emitted_reasoning && !emitted_text {
                                    let summaries = summary_texts(item);
                                    if !summaries.is_empty() {
                                        reasoning_chars += summaries
                                            .iter()
                                            .map(|s| s.chars().count())
                                            .sum::<usize>();
                                        // One block, entries
                                        // separated by a blank
                                        // line. Emitting a tag pair
                                        // per entry ran `**A**` and
                                        // `**B**` together into
                                        // `**A****B**`, which
                                        // markdown reads as one
                                        // unterminated run.
                                        let _ = tx
                                            .send(StreamEvent::Token {
                                                content: format!(
                                                    "<think>{}</think>",
                                                    summaries.join("\n\n")
                                                ),
                                            })
                                            .await;
                                    }
                                }
                                upsert_reasoning_item(
                                    &mut encrypted_items,
                                    item.clone(),
                                );
                            }
                            // The finished call. Its `arguments` are the
                            // COMPLETE ones — codex takes its calls from here,
                            // not from the deltas — so it is both the way a
                            // provider that never sends `output_item.added`
                            // still produces a call, and the repair of
                            // arguments whose deltas stopped mid-string.
                            if item.get("type").and_then(Value::as_str)
                                == Some("function_call")
                            {
                                let index = event
                                    .get("output_index")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                                let finished = PendingCall::from_item(item);
                                let entry = calls.entry(index).or_default();
                                if !finished.id.is_empty() {
                                    entry.id = finished.id;
                                }
                                if !finished.name.is_empty() {
                                    entry.name = finished.name;
                                }
                                if !finished.arguments.is_empty() {
                                    entry.arguments = finished.arguments;
                                }
                            }
                            // The finished message: the answer, whole. A
                            // provider that sends no deltas — or whose deltas
                            // were cut — still said everything here, and this
                            // arm used to read the item only for reasoning.
                            if item.get("type").and_then(Value::as_str) == Some("message")
                                && !emitted_text
                            {
                                if let Some(text) = item_output_text(item) {
                                    if reasoning_open {
                                        let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                                        reasoning_open = false;
                                    }
                                    emitted_text = true;
                                    if tx
                                        .send(StreamEvent::Token { content: text })
                                        .await
                                        .is_err()
                                    {
                                        break 'outer;
                                    }
                                }
                            }
                        }
                        "response.function_call_arguments.delta" => {
                            let index = event
                                .get("output_index")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                                calls.entry(index).or_default().arguments.push_str(delta);
                            }
                        }
                        // The arguments, whole, in the event that says they
                        // are finished: what the deltas were assembling,
                        // complete. Taking the deltas as the only source is
                        // how a call went to the model with half an object.
                        "response.function_call_arguments.done" => {
                            let index = event
                                .get("output_index")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            let entry = calls.entry(index).or_default();
                            if let Some(id) = event.get("item_id").and_then(Value::as_str) {
                                if entry.id.is_empty() {
                                    entry.id = id.to_string();
                                }
                            }
                            if let Some(arguments) =
                                event.get("arguments").and_then(Value::as_str)
                            {
                                if !arguments.is_empty() {
                                    entry.arguments = arguments.to_string();
                                }
                            }
                        }
                        "response.created" => {
                            // The response exists and has a name. Held as the
                            // fallback for a terminal event that does not repeat
                            // it, and not remembered yet: a call that dies
                            // half-way should not make the next one compare
                            // itself against an answer nobody finished.
                            if current_response_id.is_none() {
                                current_response_id = response_id_in(&event).map(str::to_string);
                            }
                        }
                        "response.completed" | "response.incomplete" => {
                            // The terminal event carries the whole
                            // response, not just the usage — and
                            // when no delta arrived, it is the only
                            // place the text exists.
                            //
                            // That happens: a provider may send the
                            // message as a single `output_item.done`
                            // instead of deltas, or name its text
                            // event something this match does not
                            // list. Reading usage and discarding
                            // `response.output` produced the worst
                            // possible symptom — "el modelo no
                            // devolvió texto" over a turn whose own
                            // token counter said out: 127. The
                            // answer had arrived and we dropped it.
                            //
                            // Only a fallback: when deltas did
                            // arrive, replaying this would print
                            // the response twice.
                            if !emitted_text {
                                if let Some(text) = final_output_text(&event) {
                                    if reasoning_open {
                                        let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                                        reasoning_open = false;
                                    }
                                    emitted_text = true;
                                    let _ = tx.send(StreamEvent::Token { content: text }).await;
                                }
                            }
                            if calls.is_empty() {
                                salvage_final_calls(&event, &mut calls);
                            }
                            // The same fallback for the reasoning, and for the
                            // same reason: an endpoint is free to send the
                            // item only in this snapshot. Missed here, the item
                            // call N produced is never replayed by call N+1 —
                            // the model re-reasons from nothing on every round
                            // of the turn, which is precisely the loss the
                            // sealed round-trip exists to prevent.
                            salvage_final_reasoning(&event, &mut encrypted_items);
                            // Remember what this call's response was called, so
                            // the conversation's next request can ask the
                            // provider to compare the two. Before `Done`: the
                            // caller may start the next call the moment it
                            // reads the end of this stream.
                            if let Some(conversation) = conversation.as_deref() {
                                if let Some(id) = response_id_in(&event)
                                    .or(current_response_id.as_deref())
                                {
                                    remember_response_id(conversation, id);
                                }
                            }
                            // The provider's own account of the cache, when it
                            // gives one: the reason for a miss is its to name.
                            if let Some(account) = provider_cache_account(&event) {
                                tracing::info!(
                                    target: "blazer::cache",
                                    model = %model,
                                    "provider cache account: {account}; {head}"
                                );
                            }
                            // And the same answer as fields, so the book can
                            // hold it: `type`, `reason` and the two counts are
                            // what a `jq` over the ledger reads after a live
                            // session (lote 89).
                            if let Some(diagnostics) = provider_cache_diagnostics(&event) {
                                let _ = tx
                                    .send(StreamEvent::CacheDiagnostics(diagnostics))
                                    .await;
                            }
                            if let Some(usage) = event
                                .get("response")
                                .and_then(|r| r.get("usage"))
                            {
                                if let Some(input_tokens) = usage.get("input_tokens").and_then(Value::as_u64) {
                                    tok_eval = input_tokens as usize;
                                    // Same blob, same source: the
                                    // slice only means anything next
                                    // to the total it belongs to.
                                    tok_cached = usage
                                        .get("input_tokens_details")
                                        .and_then(|d| d.get("cached_tokens"))
                                        .and_then(Value::as_u64);
                                }
                                if let Some(output_tokens) = usage.get("output_tokens").and_then(Value::as_u64) {
                                    tok_pred = output_tokens as usize;
                                }
                            }
                            if kind == "response.incomplete" {
                                // The reason in the agent loop's own word:
                                // `max_output_tokens` is a truncation to
                                // continue, and `length` is what it understands.
                                finish_reason = event
                                    .get("response")
                                    .and_then(|r| r.get("incomplete_details"))
                                    .and_then(|d| d.get("reason"))
                                    .and_then(Value::as_str)
                                    .map(cut_finish_reason)
                                    .or(Some("incomplete".into()));
                            }
                            done = true;
                            break;
                        }
                        "response.failed" | "error" => {
                            let message = event
                                .get("response")
                                .and_then(|r| r.get("error"))
                                .and_then(|e| e.get("message"))
                                .or_else(|| event.get("message"))
                                .and_then(Value::as_str)
                                .unwrap_or("responses stream failed");
                            let _ = tx.send(StreamEvent::Error { message: message.to_string() }).await;
                            return;
                        }
                        _ => {}
                    }
                }
                if done {
                    break;
                }
                if ended {
                    break;
                }
            }

            if reasoning_open {
                let _ = tx
                    .send(StreamEvent::Token {
                        content: "</think>".into(),
                    })
                    .await;
            }

            // A stream that ends without its terminal event was cut.
            //
            // The Responses API always closes with `response.completed`,
            // `.incomplete` or `.failed`, so a connection that just ends took
            // the answer with it. This used to fall through to `Done`, which
            // reads to every caller above as a finished answer — the relay
            // turns it into `finish_reason: "stop"` — and that is how a message
            // cut mid-sentence ("…Blur Cam y") was presented as the model's
            // whole reply.
            if !done
                && !saw_done_sentinel
                && !cancel.is_cancelled()
                && (emitted_text || calls.values().any(|call| !call.name.is_empty()))
            {
                let _ = tx
                    .send(StreamEvent::Error {
                        message: "the stream ended before response.completed: the answer was cut \
                                  here, not finished. Ask again, or lower the reasoning effort"
                            .to_string(),
                    })
                    .await;
                return;
            }

            // No text and no tool call: say why instead of returning an empty
            // answer.
            if !cancel.is_cancelled()
                && !emitted_text
                && !calls.values().any(|call| !call.name.is_empty())
            {
                let empty = crate::stream_guard::EmptyStream {
                    reasoning_chars,
                    reasoning_hidden: reasoning_chars == 0 && !encrypted_items.is_empty(),
                    finish_reason: finish_reason.as_deref(),
                    detail: None,
                };
                if crate::stream_guard::is_empty_stream_failure(&empty) {
                    let message = crate::stream_guard::diagnose_empty_stream(&empty);
                    let _ = tx.send(StreamEvent::Error { message }).await;
                    return;
                }
            }

            // The reasoning items lead the replay: the agent stores them on the
            // assistant message and the next request hands them back.
            if !encrypted_items.is_empty() {
                let _ = tx
                    .send(StreamEvent::Reasoning(
                        crate::llm::ReasoningTrace::Encrypted {
                            items: encrypted_items,
                        },
                    ))
                    .await;
            }

            let tool_calls: Vec<NativeToolCall> = calls
                .into_values()
                .filter(|call| !call.name.is_empty())
                .map(|call| NativeToolCall {
                    id: call.id,
                    name: call.name,
                    // Keep malformed arguments as a string rather than dropping
                    // the call: the agent surfaces the error instead of silently
                    // losing a step.
                    arguments: serde_json::from_str(&call.arguments)
                        .unwrap_or(Value::String(call.arguments.clone())),
                })
                .collect();
            if !tool_calls.is_empty() {
                let _ = tx.send(StreamEvent::ToolCalls(tool_calls)).await;
            }
            // Before `Done`, which keeps carrying the totals unchanged.
            if tok_cached.is_some() {
                let _ = tx
                    .send(StreamEvent::CacheUsage {
                        read: tok_cached,
                        written: None,
                    })
                    .await;
            }

            let _ = tx
                .send(StreamEvent::Done {
                    tokens_predicted: tok_pred,
                    tokens_evaluated: tok_eval,
                    duration_ms: start.elapsed().as_millis() as u64,
                    finish_reason,
                })
                .await;
        });

        rx
    }
}

#[test]
fn a_refused_responses_request_says_what_kind_of_failure_it_is() {
    use crate::provider_error::{classify, ProviderErrorKind};
    let throttled = responses_http_error("", 429, "slow down please");
    assert_eq!(
        classify(None, &throttled),
        ProviderErrorKind::RateLimit,
        "{throttled}"
    );
    let busy = responses_http_error("", 503, "upstream overloaded");
    assert_eq!(
        classify(None, &busy),
        ProviderErrorKind::ServerError,
        "{busy}"
    );
    assert!(
        throttled.contains("HTTP 429"),
        "the status stays readable: {throttled}"
    );
}
