use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use blazer_common::llm::{CallKind, ChatInput, ChatMessage, ImageAttachment, StreamEvent};
use blazer_common::provider_error::{classify, is_retryable, ProviderErrorKind};
use blazer_common::retry::{backoff_delay, RetryConfig};
use blazer_common::stream_guard::{guard_events, StreamLimits};
use futures::{stream, Stream};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::AppState;

#[derive(Debug, Deserialize)]
pub(crate) struct OpenAiChatRequest {
    #[serde(default)]
    messages: Vec<OpenAiChatMessage>,
    /// Optional routing hint: a configured provider id, or
    /// "provider_id/model-name" to also override the model — the prefix counts
    /// as a provider only when a provider with that id exists, because a model
    /// id may carry a `/` of its own. An explicit pair that does not resolve is
    /// an error, and so is a request that names neither: since 03-12 the relay
    /// never falls back to the active provider, which used to answer a session
    /// with whatever the last one left behind.
    #[serde(default)]
    model: Option<String>,
    /// The provider the session belongs to. Typed (not left in `extra`) so a
    /// bare model only has to be unambiguous against this provider.
    #[serde(default)]
    provider_id: Option<String>,
    /// The conversation this request belongs to, and what kind of call it is.
    ///
    /// Blazer's own fields: their whole purpose is to name the llama-server
    /// slot a request should ride in. Typed here, so serde keeps them out of
    /// `extra`, and the body that goes upstream is composed from `extra` plus
    /// the fields `ChatInput` names (`compose_extra_body`) — never from this
    /// struct. An undeclared key would land in `extra` and travel to the
    /// provider as an unknown one.
    #[serde(default)]
    blazer_session_id: Option<String>,
    /// `"session"` (a conversation, worth a slot's KV cache) or `"aux"` (a
    /// title, a recap, the web filter). Absent means a conversation.
    #[serde(default)]
    blazer_call_kind: Option<String>,
    /// The conversation a sub-agent was launched from, when the caller is one.
    /// The relay is the one that books this call, and it has none of the
    /// caller's session files, so the parent travels with the request or not at
    /// all. Blazer's own field: removed before anything goes upstream.
    #[serde(default)]
    blazer_session_parent: Option<String>,
    /// The sticky-routing token the caller's turn is pinned to, if it has one.
    ///
    /// The provider's contract is a token per turn: it hands one out on the
    /// turn's first answer and every later request of that same turn replays
    /// it. A relayed turn spans two machines, so the token has to travel — in,
    /// as this field (`blazer_turn_state`, like `blazer_session_id` and
    /// friends), and back, in the terminal chunk of the answer stream.
    #[serde(default)]
    blazer_turn_state: Option<String>,
    /// The provider's own reasoning items, handed back by a turn that received
    /// them from this relay (`event: blazer-reasoning`), keyed by the call id of
    /// the response that produced them.
    ///
    /// Chat Completions has no field for a sealed reasoning blob, so without
    /// this the model loses everything it thought between two tool calls and
    /// starts each round blind. Typed for the reason every Blazer field is: an
    /// undeclared key lands in `extra` and travels upstream as an unknown
    /// parameter.
    #[serde(default)]
    blazer_reasoning_items: Option<HashMap<String, Vec<serde_json::Value>>>,
    /// OpenAI tool definitions: [{"type":"function","function":{…}}]
    /// (the flat {name,description,parameters} shape is tolerated too).
    #[serde(default)]
    tools: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    tool_choice: Option<serde_json::Value>,
    /// `false` aggregates the whole completion into one JSON response.
    /// Absent/true keeps the historical SSE streaming behavior.
    #[serde(default)]
    stream: Option<bool>,
    // Sampling overrides the TUI already sends but the relay used to drop.
    // Forwarded into ChatInput, where clients resolve them as
    // `input.X.unwrap_or(provider default)` — so the request (the TUI, the
    // last writer) wins over the server's provider defaults. The relay only
    // routes; it never decides sampling itself.
    #[serde(default)]
    temperature: Option<f32>,
    #[serde(default)]
    top_p: Option<f32>,
    #[serde(default)]
    top_k: Option<u32>,
    #[serde(default)]
    presence_penalty: Option<f32>,
    #[serde(default)]
    min_p: Option<f32>,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    chat_template_kwargs: Option<serde_json::Value>,
    /// Raw keys the relay does not declare (vendor-specific params the TUI
    /// sends verbatim, e.g. `frequency_penalty`, `seed`, reasoning knobs).
    /// Flatten captures ONLY undeclared keys — the typed fields above keep
    /// their own path. Superimposed over the provider's TOML request_options
    /// into `ChatInput::extra_body` (the request wins key by key).
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChatMessage {
    role: String,
    content: Option<OpenAiContent>,
    /// Prior-turn reasoning sent back by a Chat Completions client (the
    /// OpenAI-compatible name for the field the provider emitted). Ignored by
    /// clients that never set it; lifted into the upstream request by
    /// `split_messages`.
    #[serde(default)]
    reasoning_content: Option<String>,
    /// Native calls the assistant made, as a Chat Completions client sends
    /// them back. Without these the turn arrives at the provider as a reply
    /// that never called anything, and the `tool` messages answering it are
    /// refused.
    /// `Option`, not a bare `Vec`: other Chat Completions clients send an
    /// explicit `"tool_calls": null` on a plain reply, and a field that
    /// refuses null would reject the whole request.
    #[serde(default)]
    tool_calls: Option<Vec<OpenAiToolCall>>,
    /// On a `tool` message: the call it answers.
    #[serde(default)]
    tool_call_id: Option<String>,
}

/// One assistant call on the way in, in OpenAI's shape: the arguments are a
/// JSON *string*, and the model is free to emit something that is not JSON.
#[derive(Debug, Deserialize)]
struct OpenAiToolCall {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<OpenAiFunctionCall>,
}

#[derive(Debug, Deserialize)]
struct OpenAiFunctionCall {
    #[serde(default)]
    name: String,
    /// A JSON string in the canonical shape, but some clients hand back the
    /// object itself. Both are accepted; a raw string is kept as text.
    #[serde(default)]
    arguments: serde_json::Value,
}

impl OpenAiToolCall {
    fn into_native(self) -> Option<blazer_common::llm::NativeToolCall> {
        let function = self.function?;
        let name = function.name.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let arguments = match function.arguments {
            serde_json::Value::String(raw) => parse_tool_arguments_relayed(&raw, &name),
            serde_json::Value::Null => serde_json::json!({}),
            other => other,
        };
        Some(blazer_common::llm::NativeToolCall {
            id: self.id.unwrap_or_default(),
            name,
            arguments,
        })
    }
}

/// The way in has to agree with the way out (`native_call_to_openai_tool_call`):
/// arguments that are not JSON survive as the raw text, never dropped.
pub(crate) fn parse_tool_arguments_relayed(raw: &str, tool_name: &str) -> serde_json::Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return serde_json::json!({});
    }
    match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(error) => {
            warn!(
                "relayed tool call '{tool_name}': arguments are not valid JSON ({error}); \
                 passing raw string"
            );
            serde_json::Value::String(raw.to_string())
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum OpenAiContent {
    Text(String),
    Parts(Vec<OpenAiContentPart>),
}

#[derive(Debug, Deserialize)]
struct OpenAiContentPart {
    #[serde(default)]
    text: Option<String>,
    image_url: Option<OpenAiMediaUrl>,
    video_url: Option<OpenAiMediaUrl>,
    input_audio: Option<OpenAiInputAudio>,
}

#[derive(Debug, Deserialize)]
struct OpenAiMediaUrl {
    url: String,
}

/// Bare base64 plus the name of its container (`wav`, `mp3`…).
#[derive(Debug, Deserialize)]
struct OpenAiInputAudio {
    data: String,
    format: String,
}

impl OpenAiInputAudio {
    fn into_attachment(self) -> ImageAttachment {
        // The one table of container names; what it does not know keeps its
        // own name, and the converter says whether it can read it.
        let known = ImageAttachment::from_path(format!("audio.{}", self.format)).mime_type;
        let mime_type = if known.starts_with("audio/") {
            known
        } else {
            format!("audio/{}", self.format)
        };
        ImageAttachment {
            path: format!("data:{mime_type};base64,{}", self.data),
            mime_type,
        }
    }
}

/// An inline video as an attachment. Only `data:`: an attachment's path is read
/// from this machine's disk, and a caller must not get to name one.
fn inline_video(url: String) -> Option<ImageAttachment> {
    let (mime_type, _) = url.strip_prefix("data:")?.split_once(";base64,")?;
    let mime_type = mime_type
        .starts_with("video/")
        .then(|| mime_type.to_string())?;
    Some(ImageAttachment {
        path: url,
        mime_type,
    })
}

/// What one relayed call ended with, gathered as the events go by.
///
/// The relay drains the provider stream down two different paths (the SSE one
/// and the `stream: false` one), and both must book the call. Watching the
/// channel itself — rather than either drain — is what makes this happen
/// exactly once, whichever path the request took.
#[derive(Default)]
struct CallMeter {
    input_tokens: u64,
    output_tokens: u64,
    cached_input_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    latency_ms: Option<u64>,
    /// What the request looked like next to the conversation's previous call:
    /// the same note the agent loop writes, computed on the side that talks to
    /// the provider (see `relay_cache_note`).
    cache: Option<blazer_common::cache_diag::CacheNote>,
    /// What the provider itself answered about this call's cache, when it did
    /// (lote 89): the reason for a miss is its to name, and this is the only
    /// half of the story a server-mode session can read.
    cache_diagnostics: Option<blazer_common::cache_diag::ProviderCacheDiagnostics>,
    /// Set when the provider said how long it took; otherwise the wall clock
    /// from the first event to the last is used.
    saw_done: bool,
}

impl CallMeter {
    /// Fold one event in. `Done` carries the provider's own counts and ends
    /// the billable part of the stream.
    fn observe(&mut self, event: &StreamEvent) {
        match event {
            StreamEvent::CacheUsage { read, written } => {
                // Absent stays absent: `None` is "the provider said nothing",
                // which prices as a maximum rather than as a free call.
                self.cached_input_tokens = *read;
                self.cache_write_tokens = *written;
            }
            // The provider's own account of the same call: kept whole, because
            // every field of it is a different next step (`informe-vibe-lote-89`).
            StreamEvent::CacheDiagnostics(diagnostics) => {
                self.cache_diagnostics = Some(diagnostics.clone());
            }
            StreamEvent::Done {
                tokens_predicted,
                tokens_evaluated,
                duration_ms,
                ..
            } => {
                self.input_tokens = *tokens_evaluated as u64;
                self.output_tokens = *tokens_predicted as u64;
                if *duration_ms > 0 {
                    self.latency_ms = Some(*duration_ms);
                }
                self.saw_done = true;
            }
            _ => {}
        }
    }

    /// The line for this call, or `None` when the provider never said what it
    /// spent (an error before `Done`): a call with no numbers is not billed,
    /// and a zero would be a lie in the book.
    fn into_line(
        self,
        session_id: String,
        parent_session: Option<String>,
        user: Option<String>,
        provider: String,
        model: String,
        elapsed: std::time::Duration,
    ) -> Option<crate::ledger_handler::RelayedCall> {
        if !self.saw_done {
            return None;
        }
        Some(crate::ledger_handler::RelayedCall {
            session_id,
            parent_session,
            user,
            provider,
            model,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cached_input_tokens: self.cached_input_tokens,
            cache_write_tokens: self.cache_write_tokens,
            latency_ms: self.latency_ms.or_else(|| Some(elapsed.as_millis() as u64)),
            cache: self.cache,
            cache_diagnostics: self.cache_diagnostics,
        })
    }
}

/// The last request the relay forwarded for each conversation, so the call
/// after it can say what changed.
///
/// The agent loop keeps the same memory for its own book
/// (`ledger_hook::LAST_CALL_BY_SESSION`), and a TUI in server mode is
/// fingerprinted twice for that reason: once in the client, which knows nothing
/// about what the provider was finally given, and once here, which is the side
/// that talks to it. Only this one can end up in the server's ledger — the
/// client's line is deliberately not written (`billed_by_relay`), so before this
/// existed a server-mode session had no `cache` note anywhere in the book.
///
/// Bounded like the client's map, and keyed by conversation: a sub-agent's calls
/// name the child conversation, so a parent and its children never compare
/// against each other.
static LAST_REQUEST_BY_SESSION: std::sync::LazyLock<
    Mutex<HashMap<String, (blazer_common::cache_diag::PromptFingerprint, std::time::Instant)>>,
> = std::sync::LazyLock::new(Default::default);
const LAST_REQUESTS_KEPT: usize = 256;

/// Fingerprint this request and compare it with the conversation's previous
/// one. `None` for a request that names no conversation (nothing to compare
/// with, and no line to book it on) or for the first call of one.
fn relay_cache_note(
    session_id: Option<&str>,
    input: &ChatInput,
) -> Option<blazer_common::cache_diag::CacheNote> {
    let session_id = session_id?.trim();
    if session_id.is_empty() {
        return None;
    }
    let now = std::time::Instant::now();
    let fingerprint = blazer_common::cache_diag::PromptFingerprint::of_input(input);
    let previous = {
        let Ok(mut map) = LAST_REQUEST_BY_SESSION.lock() else {
            return None;
        };
        let previous = map.get(session_id).cloned();
        if !map.contains_key(session_id) && map.len() >= LAST_REQUESTS_KEPT {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (_, at))| *at)
                .map(|(id, _)| id.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(session_id.to_string(), (fingerprint.clone(), now));
        previous
    };
    let (previous_fingerprint, previous_at) = previous?;
    let mut note = blazer_common::cache_diag::compare(Some(&previous_fingerprint), &fingerprint)?;
    note.gap_ms = Some(now.duration_since(previous_at).as_millis() as u64);
    Some(note)
}

/// Write the call's cache story where a server-mode session can read it: the
/// same `blazer::cache` line the client writes, and the ledger line this
/// server books. The verdict needs the previous call's hit rate, which is not
/// known until this call ends, so the line is written by whoever books it (see
/// `booked_stream`).
fn log_cache_note(
    note: Option<&blazer_common::cache_diag::CacheNote>,
    input: u64,
    cached: Option<u64>,
) {
    let Some(note) = note else {
        return;
    };
    let hit = cached
        .filter(|_| input > 0)
        .map(|c| c.min(input) as f64 / input as f64);
    let hit_text = hit
        .map(|h| format!("{:.0}%", h * 100.0))
        .unwrap_or_else(|| "not reported".to_string());
    let story = format!("{} [relay]", blazer_common::cache_diag::describe(note));
    match &note.divergence {
        // Ours, and the note names the item: this is the line to read first.
        Some(divergence) => warn!(
            target: "blazer::cache",
            input, cached = ?cached, hit = %hit_text,
            "cache lost after OUR change ({divergence:?}): {story}"
        ),
        // The other story, and the one the 04-12 session was: the request is
        // what the last call was, and the cache still went to nothing.
        None if cached == Some(0) && input > 0 => warn!(
            target: "blazer::cache",
            input, cached = ?cached, hit = %hit_text,
            "cache lost with an identical prefix: the provider dropped it; {story}"
        ),
        None => tracing::info!(
            target: "blazer::cache",
            input, cached = ?cached, hit = %hit_text, "{story}"
        ),
    }
}

/// Wrap a provider receiver so the call is booked once, as its stream ends.
///
/// The receiver is forwarded untouched — every event reaches the drain exactly
/// as before — and the accounting happens on the last one. Without a session id
/// nothing is booked: a request that does not say which conversation it belongs
/// to is not one the book can attribute.
fn booked_stream(
    rx: mpsc::Receiver<StreamEvent>,
    session_id: Option<String>,
    parent_session: Option<String>,
    user: Option<String>,
    provider: String,
    model: String,
    cache: Option<blazer_common::cache_diag::CacheNote>,
) -> mpsc::Receiver<StreamEvent> {
    let (tx, out) = mpsc::channel(16);
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let mut rx = rx;
        let mut meter = CallMeter {
            cache,
            ..CallMeter::default()
        };
        while let Some(event) = rx.recv().await {
            let ended = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
            meter.observe(&event);
            if tx.send(event).await.is_err() {
                // The drain went away (the client hung up). Nothing left to
                // deliver, but the call still happened and is still billed.
                break;
            }
            if ended {
                break;
            }
        }
        log_cache_note(
            meter.cache.as_ref(),
            meter.input_tokens,
            meter.cached_input_tokens,
        );
        if let Some(session_id) = session_id {
            if let Some(line) = meter.into_line(
                session_id,
                parent_session,
                user,
                provider,
                model,
                started.elapsed(),
            ) {
                crate::ledger_handler::book_relayed_call(line);
            }
        }
    });
    out
}

/// The calls the relay is running, one per conversation.
///
/// Stopping an answer has to reach the provider, not just the socket: a local
/// model kept generating into a stream nobody read, holding its llama.cpp slot
/// (`P18`, 29-11). Two things end a call here — the surface dropping it (a
/// stop, a closed tab) and the same conversation starting another answer — and
/// both end it by dropping or replacing a [`RelayTurn`].
#[derive(Default)]
pub struct RelayTurns {
    live: Mutex<HashMap<String, LiveCall>>,
    next_id: AtomicU64,
}

struct LiveCall {
    id: u64,
    cancel: CancellationToken,
}

impl RelayTurns {
    pub fn new() -> Self {
        Self::default()
    }

    /// The call this conversation is starting, cancelling the one it replaces.
    ///
    /// A new answer in the same conversation means the previous one is stale:
    /// nobody wants the two of them writing to one session, and on a local
    /// model the second waits for the first to free the slot.
    ///
    /// That is true of a conversation's turns and of nothing else. A one-shot
    /// that merely NAMES the conversation it belongs to — a title, a recap, the
    /// web filter — is not a second answer: it leaves the turn alone and is
    /// left alone, so the two run to their own ends (03-12: a title arriving
    /// while the person waited cut the turn, and a turn cut the title). It
    /// therefore takes no place in the map, and the only thing that ends it is
    /// its own surface leaving.
    pub fn begin(self: &Arc<Self>, session_id: Option<&str>, kind: CallKind) -> RelayTurn {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let cancel = CancellationToken::new();
        // A request that names no conversation is nobody's second answer: it
        // cancels nothing and is only cancelled by its own surface leaving.
        let session_id = match kind {
            CallKind::Aux => None,
            // A conversation's turn, and a sub-agent's (`Background`): both
            // belong to the conversation they name — the sub-agent's own — and
            // a second turn of it displaces the first, which is what stops a
            // superseded turn from holding a slot.
            CallKind::Session | CallKind::Background => session_id,
        };
        let displaced = session_id.and_then(|session_id| {
            let mut live = self.live.lock().unwrap_or_else(|poison| poison.into_inner());
            live.insert(
                session_id.to_string(),
                LiveCall {
                    id,
                    cancel: cancel.clone(),
                },
            )
        });
        if let Some(previous) = displaced {
            previous.cancel.cancel();
        }
        RelayTurn {
            turns: self.clone(),
            session_id: session_id.map(str::to_string),
            id,
            cancel,
        }
    }

    /// How many conversations still have a call in flight. For tests and logs.
    pub fn live(&self) -> usize {
        self.live
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }
}

/// One relayed call. Dropping it is what stops the provider: the token is
/// cancelled, and the conversation's entry is cleared unless a newer call has
/// already taken the place.
pub struct RelayTurn {
    turns: Arc<RelayTurns>,
    session_id: Option<String>,
    id: u64,
    cancel: CancellationToken,
}

impl RelayTurn {
    /// The token the provider call runs under: cancelled when this turn is
    /// dropped or replaced.
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

impl Drop for RelayTurn {
    fn drop(&mut self) {
        self.cancel.cancel();
        let Some(session_id) = self.session_id.as_deref() else {
            return;
        };
        let mut live = self
            .turns
            .live
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if live.get(session_id).is_some_and(|call| call.id == self.id) {
            live.remove(session_id);
        }
    }
}

/// The SSE stream for one call, owning the turn so that the stream being
/// dropped — the surface stopping, or hanging up — cancels the provider call
/// behind it instead of leaving it writing into nothing.
fn sse_stream(
    rx: mpsc::Receiver<StreamEvent>,
    turn: RelayTurn,
    turn_state: Arc<blazer_common::llm::TurnState>,
) -> impl Stream<Item = Result<Bytes, Infallible>> {
    let state = SseState {
        turn_state: Some(turn_state),
        ..SseState::default()
    };
    stream::unfold(
        (rx, false, state, turn),
        |(mut rx, mut finished, mut state, turn)| async move {
            if finished {
                return None;
            }

            let payload = loop {
                // The event first, the flag second: a turn cancelled *while*
                // this stream was blocked waiting for the provider is the case
                // that matters — the provider answers a cancelled call with a
                // bare `Done` — and reading the flag before the wait drew that
                // `Done` with the old `false` and left a finished-looking `stop`
                // on the wire (03-12).
                let event = rx.recv().await;
                state.cancelled = turn.cancel_token().is_cancelled();
                // `Skip` means "this event puts nothing on the wire": draw the
                // next one rather than emitting an empty frame or ending the
                // stream, either of which the client would notice.
                match sse_payload_for_event(event, &mut state) {
                    SsePayload::Skip => continue,
                    SsePayload::Chunk(chunk) => break chunk,
                    SsePayload::Terminal(chunk) => {
                        finished = true;
                        break chunk;
                    }
                }
            };

            Some((
                Ok::<Bytes, Infallible>(Bytes::from(payload)),
                (rx, finished, state, turn),
            ))
        },
    )
}

pub async fn relay_chat_completions(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<OpenAiChatRequest>,
) -> Response {
    let aggregate = request.stream == Some(false);
    let tools = request
        .tools
        .as_deref()
        .map(openai_tools_to_native)
        .filter(|tools| !tools.is_empty());
    // Read before anything moves out of the request: the slot fields are the
    // reason a llama-server conversation comes back to its own cache.
    let (session_id, slot_kind) = blazer_slot_fields(&request);
    // Lifted here, with the other Blazer fields, and before the literal below
    // takes `request` apart: `messages`, `chat_template_kwargs` and `extra` are
    // moved out of it, so borrowing the whole struct later does not compile.
    let session_parent = parent_session(&request);
    // The turn's routing token, seeded with whatever the caller already knows:
    // the cell is what the provider layer reads the token from.
    let turn_state = turn_state_cell(&request);
    let tool_choice = request.tool_choice;
    let (system, mut messages) = split_messages(request.messages);
    attach_native_reasoning(&mut messages, request.blazer_reasoning_items);
    if system.trim().is_empty() && messages.is_empty() {
        return (StatusCode::BAD_REQUEST, "no messages").into_response();
    }

    // Everything after the translation — routing, retries, the ledger, the
    // cache note, the cancellation turn — is the one path every wire format
    // shares (see `run_relay_call`).
    let call = match run_relay_call(
        &state,
        &headers,
        RelayCallRequest {
            provider_id: request.provider_id,
            model: request.model,
            session_id,
            session_parent,
            book_as: None,
            call_kind: slot_kind,
            turn_state,
            input: ChatInput {
                system,
                messages,
                tools,
                tool_choice,
                temperature: request.temperature,
                top_p: request.top_p,
                top_k: request.top_k,
                presence_penalty: request.presence_penalty,
                min_p: request.min_p,
                max_tokens: request.max_tokens,
                chat_template_kwargs: request.chat_template_kwargs,
                // `reasoning_effort` arrives in the flatten map like any unrecognised
                // key, and would then travel only in the opaque `extra_body` — which
                // the provider layer treats as a managed key and refuses to pass
                // through, so the effort a caller asked for was dropped on this path.
                // It is a typed field; lift it.
                reasoning_effort: effort_from_request_extra(&request.extra),
                ..Default::default()
            },
            extra: request.extra,
        },
    )
    .await
    {
        Ok(call) => call,
        // A request that named no route is the CALLER's mistake, not a broken
        // backend: it gets 400 and a sentence saying what is missing.
        Err(error) if error.names_a_missing_pair => {
            return (StatusCode::BAD_REQUEST, error.message).into_response()
        }
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("backend unavailable: {}", error.message),
            )
                .into_response();
        }
    };
    let RelayCall {
        rx,
        turn,
        turn_state,
    } = call;

    if aggregate {
        let response = aggregate_completion(rx).await;
        drop(turn);
        return response;
    }

    // What the stream has said that only the terminal chunk can repeat: whether
    // a native tool call was emitted, the cache split of the prompt, and the
    // turn's routing token.
    let sse = sse_stream(rx, turn, turn_state);

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(sse))
        .unwrap_or_else(|error| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to build stream: {error}"),
            )
                .into_response()
        })
}

/// Everything a relayed call needs once a wire format has translated its
/// request into provider-agnostic parts. Chat Completions (this module),
/// Anthropic (`relay_anthropic`) and OpenAI Responses (`relay_responses`)
/// each parse their own shape and hand this over; everything after this
/// point — routing, retries, the spending ledger, the cache note, the
/// cancellation turn — is ONE path, so a format cannot drift from the others.
///
/// `session_id` and `session_parent` arrive already trimmed, blanks dropped:
/// the same rule the slot fields and the booking have always used.
pub(crate) struct RelayCallRequest {
    /// The route the caller named: a provider id, a model, or
    /// "provider/model". A pair that does not resolve is an error, never
    /// another model in its place.
    pub provider_id: Option<String>,
    pub model: Option<String>,
    /// The conversation this call belongs to, when the caller names one.
    /// Without it the call displaces nothing: it is cancelled only by its own
    /// surface leaving. How it is booked then is `book_as`'s business.
    pub session_id: Option<String>,
    pub session_parent: Option<String>,
    /// The name the ledger books a call under when it names no conversation.
    /// Clients of the other formats never do, and their spending has to show.
    /// It is only a label: it takes no part in turn-taking, or two parallel
    /// calls of one client would cancel each other.
    pub book_as: Option<&'static str>,
    pub call_kind: CallKind,
    /// The cell the turn's sticky-routing token lives in, seeded with whatever
    /// the caller already holds.
    pub turn_state: Arc<blazer_common::llm::TurnState>,
    /// The translated conversation. Sampling fields the request named are
    /// already set; the provider's TOML `request_options` are laid UNDER them
    /// here, and `extra` travels as the raw passthrough layer.
    pub input: ChatInput,
    /// Raw keys the format does not declare, superimposed over the provider's
    /// TOML options key by key.
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// A relayed call in flight: the provider's events, already retried and
/// booked, and the turn that cancels them when it is dropped.
pub(crate) struct RelayCall {
    pub rx: mpsc::Receiver<StreamEvent>,
    pub turn: RelayTurn,
    /// Read by the answer's terminal frame: once the stream began, that frame
    /// is the only place left to hand the turn's routing token back.
    pub turn_state: Arc<blazer_common::llm::TurnState>,
}

/// The one path every relayed call runs: resolve the pair, lay the provider's
/// options under the request's, pin the slot, begin the turn, retry, and book
/// the call in the ledger as its stream ends.
pub(crate) async fn run_relay_call(
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    request: RelayCallRequest,
) -> Result<RelayCall, RelayResolveError> {
    let (provider, request_options, limits, slot_handle, resolved) =
        resolve_relay_provider(state, request.provider_id.as_deref(), request.model.as_deref())
            .await?;

    let mut input = request.input;
    // The conversation and its kind travel to whatever pins llama-server
    // slots, and nowhere else: they are Blazer's, not the provider's. The
    // parent is Blazer's field too, but the provider DOES see the cache key
    // derived from it (see `responses::prompt_cache_key`), and without it a
    // relayed sub-agent looked like a brand-new conversation and re-read the
    // whole prefix.
    input.session_id = request.session_id.clone();
    input.session_parent = request.session_parent.clone();
    input.slot_call_kind = request.call_kind;
    input.turn_state = Some(request.turn_state.clone());
    // TOML `request_options` form the BASE layer under the request params:
    // only fields the request left unset are filled, so the explicit request
    // still wins over the file.
    apply_request_options_to_chat_input(&mut input, &request_options);
    // The FULL raw map also travels in extra_body so keys ChatInput cannot
    // type (vendor-specific params) reach the wire. Managed keys are filtered
    // downstream (merge_extra_body).
    input.extra_body = compose_extra_body(&request_options, request.extra);
    let provider = match slot_handle {
        // Reserved slots exist for this provider: every request goes through
        // the scheduler, which decides its `id_slot` (or makes it wait for
        // one). With no slots declared this is skipped entirely.
        Some(handle) => slot_pinned(provider, &handle),
        None => provider,
    };
    // One call per conversation, and the previous one is cancelled when this
    // one starts: a stop or a second answer has to reach the provider, or a
    // local model keeps the slot busy writing into a stream nobody reads.
    let turn = state
        .relay_turns
        .begin(request.session_id.as_deref(), request.call_kind);
    // What this request looked like next to the conversation's previous call.
    // `input` is what the provider is about to be handed, so this is the only
    // side that can say where the prefix broke — and the only one whose word
    // ends up in a ledger.
    let cache_note = relay_cache_note(request.session_id.as_deref(), &input);
    let rx = stream_with_retry(
        provider,
        input,
        relay_backstop(limits),
        turn.cancel_token(),
    )
    .await;
    // Book this call in the server's ledger as it ends. The wrap is invisible
    // downstream: every event reaches the drain untouched, and the accounting
    // happens once, on the last one, whichever path drains it.
    // Who pays: the credential on the request names the person whose money
    // this call costs; the book keeps the line under that name.
    let payer = crate::api_auth::user_name_with_api_key(&state.accounts, headers).await;
    let rx = booked_stream(
        rx,
        booking_name(request.session_id, request.book_as),
        request.session_parent,
        payer,
        resolved.provider,
        resolved.model,
        cache_note,
    );
    Ok(RelayCall {
        rx,
        turn,
        turn_state: request.turn_state,
    })
}

/// What a call is booked under: its conversation, or else its format's label.
fn booking_name(session_id: Option<String>, book_as: Option<&str>) -> Option<String> {
    session_id.or_else(|| book_as.map(str::to_string))
}

/// Resolve the route a request names without starting a call: for a format
/// that has to validate the pair on its own (count_tokens).
pub(crate) async fn resolve_pair(
    state: &AppState,
    provider_id: Option<&str>,
    model: Option<&str>,
) -> Result<(), RelayResolveError> {
    resolve_relay_provider(state, provider_id, model)
        .await
        .map(|_| ())
}

/// What the relay says when a request names no route at all.
///
/// Two languages in one string, like the rest of what the server writes to a
/// screen: the TUI shows the relay's own words, and this sentence is the whole
/// answer to "why did this not run".
pub(crate) const NO_PAIR_NOTICE: &str = "la petición no nombra proveedor ni modelo: este servidor es un relay y no elige por ti. Manda el proveedor y el modelo de la sesión. / the request names neither a provider nor a model: this server is a relay and does not choose for you. Send the session's provider and model.";

/// Why a relay request could not be routed, and whose fault that is.
pub(crate) struct RelayResolveError {
    pub message: String,
    /// The caller named something that does not exist — or named nothing at
    /// all — so the answer is a 400 and a sentence, not a 500.
    pub names_a_missing_pair: bool,
}

impl RelayResolveError {
    fn no_pair() -> Self {
        Self {
            message: NO_PAIR_NOTICE.to_string(),
            names_a_missing_pair: true,
        }
    }
}

/// Resolve the upstream client for a relay request. `provider_id` and `model`
/// are taken as the pair they are: an explicit provider wins, a bare model is
/// resolved against the providers' lists, and a named pair that does not
/// resolve is an error. A request that names NEITHER is an error too: falling
/// back to the active provider made the server pick whatever the last session
/// left behind (03-12: turns and titles answered by the local model while the
/// caller's bar said `gpt-6.2-sol`).
///
/// Also returns the resolved provider's lowered TOML `request_options`, so
/// the caller can lay them UNDER the request's explicit params (precedence:
/// ProviderConfig defaults < TOML request_options < explicit request params).
async fn resolve_relay_provider(
    state: &AppState,
    provider_id: Option<&str>,
    model: Option<&str>,
) -> Result<
    (
        Arc<dyn blazer_common::llm::LlmProvider>,
        blazer_common::provider_options::JsonMap,
        StreamLimits,
        Option<SlotHandle>,
        ResolvedPair,
    ),
    RelayResolveError,
> {
    // A pair, or nothing at all. `provider_handle_for_request(None, None)`
    // answers with the ACTIVE provider — that is the silent fallback this
    // rule exists to remove.
    if !names_a_pair(provider_id, model) {
        return Err(RelayResolveError::no_pair());
    }
    let handle = state
        .backend
        .provider_handle_for_request(provider_id, model)
        .await
        .map_err(|error| RelayResolveError {
            message: error.to_string(),
            // The caller named a pair and it did not resolve: their mistake,
            // and the message says which half.
            names_a_missing_pair: true,
        })?;
    // `provider_handle_for_request` hands back a client built for exactly the
    // pair asked for, and caches it. Rebuilding here would construct a second
    // client per request and throw away the cached one, on the hottest path
    // there is.
    let request_options = lowered_request_options(&handle.config);
    let slot_handle = match state
        .backend
        .slot_scheduler(&handle.id, &handle.config)
        .await
    {
        Some(scheduler) => Some(SlotHandle {
            scheduler,
            base_url: handle.config.base_url.clone(),
            api_key: handle.config.resolved_api_key(),
        }),
        None => None,
    };
    Ok((
        handle.client,
        request_options,
        handle.config.stream_limits(),
        slot_handle,
        // What the book needs to say WHO spent the money. The provider's id is
        // the one a person configured; the model is the one the upstream call
        // actually names (the config may carry a `provider/model` pair).
        ResolvedPair {
            provider: handle.id.clone(),
            model: handle
                .config
                .api_model_name(&handle.id)
                .or_else(|| handle.config.model_name.clone())
                .unwrap_or_default(),
        },
    ))
}

/// The `(provider, model)` a relayed call is really made against, used to price
/// it in the book.
#[derive(Clone, Debug)]
struct ResolvedPair {
    provider: String,
    model: String,
}

/// What the relay needs to know to pin a request to a slot: the provider's id,
/// the slots it reserved, and where its server answers.
#[derive(Clone)]
struct SlotHandle {
    scheduler: Arc<crate::slots::SlotScheduler>,
    base_url: String,
    api_key: Option<String>,
}

/// Wrap a provider so every one of its requests rides in a reserved slot.
///
/// The scheduler comes from the manager and is NOT built here: it has to
/// survive the request, because the next turn of the same conversation finds
/// its slot only if the same scheduler still remembers it.
fn slot_pinned(
    provider: Arc<dyn blazer_common::llm::LlmProvider>,
    handle: &SlotHandle,
) -> Arc<dyn blazer_common::llm::LlmProvider> {
    match crate::slots::pinned_provider(
        Arc::clone(&provider),
        Arc::clone(&handle.scheduler),
        &handle.base_url,
        handle.api_key.clone(),
    ) {
        Some(pinned) => pinned as Arc<dyn blazer_common::llm::LlmProvider>,
        None => provider,
    }
}

/// The relay's own deadlines: double the provider's.
///
/// The provider client already enforces the exact limits, and it sees things
/// the relay cannot — SSE keep-alive comments never become events. So the
/// relay's guard is only a backstop for a provider path that hands back a
/// channel and never writes to it, and it must not fire first on a provider
/// that is merely quiet on the wire (OpenRouter's `: PROCESSING` comments).
fn relay_backstop(limits: StreamLimits) -> StreamLimits {
    StreamLimits {
        first_byte: limits.first_byte * 2,
        silence: limits.silence * 2,
    }
}

/// Lower a provider's raw TOML `request_options` through the dialect of its
/// `provider` kind (see blazer_common::provider_options::ConfigProviderOptionsV1).
fn lowered_request_options(
    config: &crate::config::LlmConfig,
) -> blazer_common::provider_options::JsonMap {
    blazer_common::provider_options::ConfigProviderOptionsV1::get(&config.provider).request(
        &crate::config::toml_options_to_json(&config.request_options),
    )
}

/// Compose the `ChatInput::extra_body` passthrough layer: the provider's
/// lowered TOML `request_options` as the base, the request's own undeclared
/// (flatten-captured) keys superimposed — the TUI wins key by key. `None`
/// when both layers are empty, so a plain request produces the exact same
/// body as before passthrough existed. Keys that collide with blazer-managed

/// The two fields Blazer adds to a Chat Completions request so its own server
/// can pin the request to a llama-server slot: which conversation it belongs
/// to, and whether it is a conversation or a one-shot.
///
/// They are TYPED on `OpenAiChatRequest` on purpose. A key the struct does not
/// name lands in `extra`, and `extra` is superimposed on the provider's body —
/// so an untyped `blazer_session_id` would be sent upstream as an unknown
/// parameter, and a strict provider would refuse the whole turn.
/// The conversation a sub-agent was launched from, as the caller sent it.
///
/// Typed on `OpenAiChatRequest` for the same reason as `blazer_session_id`:
/// an untyped key would land in `extra` and be sent upstream as an unknown
/// parameter. Blank reads as absent.
fn parent_session(request: &OpenAiChatRequest) -> Option<String> {
    request
        .blazer_session_parent
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// The cell a relayed request reads and writes the turn's routing token in.
///
/// Seeded with the caller's token when it sent one — a turn that started on a
/// direct connection and continues through the relay keeps its route — and left
/// empty otherwise, so the provider's answer can set it.
fn turn_state_cell(request: &OpenAiChatRequest) -> Arc<blazer_common::llm::TurnState> {
    turn_state_cell_for(request.blazer_turn_state.as_deref())
}

/// The cell a relayed request reads and writes the turn's routing token in,
/// for a format that carries the token as a plain string.
///
/// Seeded with the caller's token when it sent one — a turn that started on a
/// direct connection and continues through the relay keeps its route — and
/// left empty otherwise, so the provider's answer can set it.
pub(crate) fn turn_state_cell_for(token: Option<&str>) -> Arc<blazer_common::llm::TurnState> {
    let cell = blazer_common::llm::TurnState::new();
    if let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) {
        cell.remember(token);
    }
    cell
}

/// Whether a relayed request names a route at all.
///
/// Blank counts as absent: a UI that writes an empty field has not chosen a
/// provider, and treating `Some("")` as a route would send the request to the
/// provider called "" — or, worse, quietly to the active one.
fn names_a_pair(provider_id: Option<&str>, model: Option<&str>) -> bool {
    fn named(value: Option<&str>) -> Option<&str> {
        value.map(str::trim).filter(|v| !v.is_empty())
    }
    named(provider_id).is_some() || named(model).is_some()
}

fn blazer_slot_fields(request: &OpenAiChatRequest) -> (Option<String>, CallKind) {
    let session = request
        .blazer_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    (
        session,
        CallKind::parse(request.blazer_call_kind.as_deref()),
    )
}

/// The reasoning effort a relay request asked for.
///
/// It arrives in the flatten map like any key `OpenAiChatRequest` does not
/// name, and from there it would travel only in the opaque `extra_body` —
/// which the provider layer treats as a managed key and refuses to pass
/// through. So the effort was dropped, and nothing anywhere said so: a caller
/// asking a reasoning model for `max` silently got the model's default.
fn effort_from_request_extra(extra: &blazer_common::provider_options::JsonMap) -> Option<String> {
    extra
        .get("reasoning_effort")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(str::to_string)
}

/// fields are filtered downstream (merge_extra_body), never here.
fn compose_extra_body(
    request_options: &blazer_common::provider_options::JsonMap,
    request_extra: serde_json::Map<String, serde_json::Value>,
) -> Option<serde_json::Value> {
    let mut extra = request_options.clone();
    for (key, value) in request_extra {
        extra.insert(key, value);
    }
    (!extra.is_empty()).then_some(serde_json::Value::Object(extra))
}

/// Lay lowered TOML `request_options` under a ChatInput: only the keys
/// ChatInput can carry are read, and only into fields still `None`, so
/// explicit request params always win over the file. Keys ChatInput does not
/// type ALSO reach the wire — the whole lowered map travels in
/// `ChatInput::extra_body` (see compose_extra_body).
fn apply_request_options_to_chat_input(
    input: &mut ChatInput,
    opts: &blazer_common::provider_options::JsonMap,
) {
    if input.temperature.is_none() {
        input.temperature = opts
            .get("temperature")
            .and_then(serde_json::Value::as_f64)
            .map(|value| value as f32);
    }
    if input.top_p.is_none() {
        input.top_p = opts
            .get("top_p")
            .and_then(serde_json::Value::as_f64)
            .map(|value| value as f32);
    }
    if input.top_k.is_none() {
        input.top_k = opts
            .get("top_k")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as u32);
    }
    if input.presence_penalty.is_none() {
        input.presence_penalty = opts
            .get("presence_penalty")
            .and_then(serde_json::Value::as_f64)
            .map(|value| value as f32);
    }
    if input.min_p.is_none() {
        input.min_p = opts
            .get("min_p")
            .and_then(serde_json::Value::as_f64)
            .map(|value| value as f32);
    }
    if input.max_tokens.is_none() {
        input.max_tokens = opts
            .get("max_tokens")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as u32);
    }
    if input.chat_template_kwargs.is_none() {
        input.chat_template_kwargs = opts.get("chat_template_kwargs").cloned();
    }
}

/// Convert OpenAI-shaped tool definitions into provider-agnostic native defs.
/// Accepts the canonical {"type":"function","function":{…}} shape and the
/// flat {name,description,parameters} variant; entries without a name are
/// dropped.
fn openai_tools_to_native(tools: &[serde_json::Value]) -> Vec<blazer_common::llm::NativeToolDef> {
    tools
        .iter()
        .filter_map(|tool| {
            let function = tool.get("function").unwrap_or(tool);
            let name = function.get("name")?.as_str()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let description = function
                .get("description")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            // The definitions arrive as the client built them, straight from
            // `parameters_schema()`. A relay is the other path to a native tool
            // call, so it gets the same wire shape the agent loop sends —
            // without it, a TUI in server mode pointed at a local llama-server
            // would lose `web_fetch`'s arguments the same way the web chat did
            // (lote 154).
            let parameters = blazer_common::llm::wire_parameters(
                function
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({"type": "object", "properties": {}})),
            );
            Some(blazer_common::llm::NativeToolDef {
                name,
                description,
                parameters,
            })
        })
        .collect()
}

/// Serialize one native tool call back into the OpenAI wire shape
/// ({id, type:"function", function:{name, arguments:<stringified JSON>}}).
/// Raw-string arguments (invalid-JSON fallback) round-trip unescaped.
fn native_call_to_openai_tool_call(call: &blazer_common::llm::NativeToolCall) -> serde_json::Value {
    let arguments = match &call.arguments {
        serde_json::Value::String(raw) => raw.clone(),
        other => other.to_string(),
    };
    serde_json::json!({
        "id": call.id,
        "type": "function",
        "function": {
            "name": call.name,
            "arguments": arguments,
        }
    })
}

/// One provider event mapped to an SSE payload (kept separate from the
/// `stream::unfold` plumbing so the mapping is unit-testable).
enum SsePayload {
    Chunk(String),
    Terminal(String),
    /// Nothing goes on the wire for this event. An empty chunk is NOT the same
    /// thing — clients count frames, and a delta carrying no content is a
    /// visible artefact rather than silence.
    Skip,
}

/// What one provider stream has said so far, carried to the terminal chunk.
///
/// Two facts have to outlive the event that revealed them: whether a native
/// tool call was emitted (it flips `finish_reason`), and how much of the
/// prompt came from cache (it rides the terminal chunk's `usage`, because
/// OpenAI's shape puts the cache inside `prompt_tokens_details` and the client
/// reads it only there).
#[derive(Debug, Default, Clone)]
struct SseState {
    had_tool_calls: bool,
    /// Whether any text reached the client. An answer that never started is
    /// not a `stop` — see `terminal_without_an_answer`.
    answer_emitted: bool,
    /// The turn was cancelled while it streamed: the person stopped it, or a
    /// newer answer took its place in the same conversation. Either way the
    /// client is told so, instead of being handed a finished-looking `stop`.
    cancelled: bool,
    cached_tokens: Option<u64>,
    cache_written_tokens: Option<u64>,
    /// The turn's routing token, read from the provider's own answer once it
    /// gave one. Shared with the request, so the answer can hand it back to the
    /// caller: the terminal chunk is the only place left once the stream began.
    turn_state: Option<Arc<blazer_common::llm::TurnState>>,
}

impl SseState {
    fn prompt_tokens_details(&self) -> Option<serde_json::Value> {
        build_prompt_tokens_details(self.cached_tokens, self.cache_written_tokens)
    }
}

/// What the terminal chunk (and the aggregated body) says about why the answer
/// ended.
///
/// The provider's own word wins when it gave one: `length` is the only signal
/// a client gets that the answer was cut off, and the relay used to replace
/// every reason with its own "stop" or "tool_calls". The single exception is a
/// provider that said `stop` while emitting calls — the calls are the more
/// specific truth, and the TUI decides what to do by this value.
fn relay_finish_reason(provider: Option<String>, had_tool_calls: bool) -> String {
    let provider = provider
        .map(|reason| reason.trim().to_string())
        .filter(|reason| !reason.is_empty());
    match provider {
        // The Responses API's word for "cut by the output limit". `length` is
        // the one every Chat Completions client reads as a truncation, and the
        // one this relay's own client acts on (it marks the cut and continues
        // the answer); passing `max_output_tokens` through meant the cut was
        // invisible.
        Some(reason) if matches!(reason.as_str(), "max_output_tokens" | "max_tokens") => {
            "length".to_string()
        }
        Some(reason) if had_tool_calls && reason == "stop" => "tool_calls".to_string(),
        Some(reason) => reason,
        None if had_tool_calls => "tool_calls".to_string(),
        None => "stop".to_string(),
    }
}

/// The error object the relay hands back when the provider refused.
///
/// Until now it was `{"error": {"message": "<prose>"}}` and nothing else, so a
/// client had to recognise the class from the text, and the hour a spent
/// subscription comes back only survived because `responses.rs` had written it
/// into that text (`lote 64` read it back out of the prose). Both facts travel
/// as fields now: `type: "usage_limit_reached"`, then `resets_at`,
/// `resets_in_seconds` and `window_minutes`, read from the message the provider
/// client built — its own JSON body plus Blazer's `[reset_at=… window=…]`
/// marker.
///
/// Nothing is invented. A field the refusal did not name is absent here, and
/// every other class keeps the plain `message` it always had: a
/// `rate_limit_exceeded` is a wait, not a window, and marking it as one would
/// stop the retry that fixes it.
fn relay_error_object(message: &str) -> serde_json::Value {
    let mut error = serde_json::Map::new();
    error.insert("message".into(), serde_json::json!(message));
    if classify(None, message) != ProviderErrorKind::SubscriptionLimit {
        return serde_json::Value::Object(error);
    }
    let window = blazer_common::provider_error::subscription_window(message);
    error.insert("type".into(), serde_json::json!("usage_limit_reached"));
    // The absolute instant, from either wording: the provider's own epoch, else
    // "in N seconds" against this call's clock. The relative figure travels
    // too, because that is the one a clock cannot get wrong between two hosts.
    let resets_at = window.resets_at.or_else(|| {
        window
            .resets_in_seconds
            .map(|seconds| chrono::Utc::now().timestamp() + seconds as i64)
    });
    if let Some(at) = resets_at {
        error.insert("resets_at".into(), serde_json::json!(at));
    }
    if let Some(seconds) = window.resets_in_seconds {
        error.insert("resets_in_seconds".into(), serde_json::json!(seconds));
    }
    if let Some(minutes) = window.minutes {
        error.insert("window_minutes".into(), serde_json::json!(minutes));
    }
    serde_json::Value::Object(error)
}

/// The terminal frame for a stream that ends without an answer to hand over.
fn error_terminal(message: &str) -> String {
    let chunk = serde_json::json!({ "error": relay_error_object(message) });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// The sentence the terminal frame carries INSTEAD of `finish_reason: "stop"`
/// when the provider gave no answer, or `None` when its ending can be passed on
/// as it is.
///
/// `stop` on an empty answer says the model chose to be silent, and that is
/// never what happened. The three things that do happen here:
///
/// - **the call was cancelled** — the person stopped it, or (2026-12-03, the
///   subagents) a newer answer took the conversation's place in `RelayTurns`.
///   The older stream was still connected, so it answered its own cancellation
///   as a finished `stop`;
/// - **the provider's ending is not one a Chat Completions client can read** —
///   the subscription says `interrupted` and `content_filter`, and neither word
///   means anything to a client that only knows `stop`/`length`/`tool_calls`;
/// - **the provider ended with nothing at all** — one of the 43 empty calls in
///   `~/.blazer/tui.log`, whose own usage read `0/0/0`.
///
/// `answer_emitted` and `had_tool_calls` say whether something did reach the
/// client: text already delivered is kept and only the ending is qualified.
fn terminal_without_an_answer(
    answer_emitted: bool,
    had_tool_calls: bool,
    cancelled: bool,
    provider_finish_reason: Option<&str>,
) -> Option<String> {
    let reason = provider_finish_reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty());
    if cancelled {
        return Some(
            "the call was cancelled before the provider answered: another answer for this \
             conversation started, or the surface stopped it"
                .to_string(),
        );
    }
    if had_tool_calls {
        return None;
    }
    match reason {
        Some("interrupted") => Some(
            "the provider interrupted the answer (response.incomplete: interrupted): what is \
             above is cut, not finished"
                .to_string(),
        ),
        Some("content_filter") => Some(
            "the provider filtered the answer (response.incomplete: content_filter)".to_string(),
        ),
        // A reason the client does understand (`length`), or none at all, with
        // text behind it: pass the ending on.
        _ if answer_emitted => None,
        Some(other) => Some(format!(
            "the provider ended the answer with nothing: no text, no reasoning and no tool call \
             (finish reason: {other})"
        )),
        None => Some(
            "the provider ended the answer with nothing: no text, no reasoning and no tool call \
             (finish reason not given)"
                .to_string(),
        ),
    }
}

/// The `usage.prompt_tokens_details` object, when there is anything to put in
/// it. Absent otherwise: a client must be able to tell "the relay said
/// nothing" from "the relay said zero". Shared by the streaming terminal
/// chunk and the `stream: false` aggregate so both speak it identically.
fn build_prompt_tokens_details(
    cached_tokens: Option<u64>,
    cache_written_tokens: Option<u64>,
) -> Option<serde_json::Value> {
    let mut details = serde_json::Map::new();
    if let Some(cached) = cached_tokens {
        details.insert("cached_tokens".to_string(), serde_json::json!(cached));
    }
    if let Some(written) = cache_written_tokens {
        // LiteLLM's and vLLM's name for it, and the one Blazer's own
        // client reads a cache write back from.
        details.insert(
            "created_cache_tokens".to_string(),
            serde_json::json!(written),
        );
    }
    if details.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(details))
    }
}

/// Whether a reasoning item carries the sealed blob the provider gave it.
///
/// The item arrives twice on a Responses stream: a shell on `added` (id, status,
/// empty summary, no blob) and the real one on `done`. Only the second is
/// replayable — sending the shell back is the bug `responses.rs` already fixed
/// for direct mode — so this is the one question both halves of the relay's
/// round trip ask of an item.
fn seals_reasoning(item: &serde_json::Value) -> bool {
    item.get("encrypted_content")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|blob| !blob.is_empty())
}

/// Map one provider stream event to its SSE chunk. `state.had_tool_calls`
/// flips the terminal chunk's finish_reason from "stop" to "tool_calls".
fn sse_payload_for_event(event: Option<StreamEvent>, state: &mut SseState) -> SsePayload {
    match event {
        Some(StreamEvent::Token { content }) => {
            if !content.is_empty() {
                state.answer_emitted = true;
            }
            let chunk = serde_json::json!({
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": { "content": content },
                    "finish_reason": null
                }]
            });
            SsePayload::Chunk(format!("data: {chunk}\n\n"))
        }
        // Plain reasoning goes out on this wire exactly once, and not here.
        //
        // Not because it is unwanted, but because it is already there: the
        // upstream client renders plain reasoning into `<think>` tokens as it
        // accumulates the trace, and those tokens are forwarded above as
        // `delta.content`. Adding a `reasoning_content` delta would deliver the
        // same text twice, and a client reading both — the TUI in server mode
        // uses this very same OpenAI-compatible client — re-wraps the second
        // copy in `<think>` and renders the thinking twice, nested.
        //
        // A signed trace stays off for a different reason: it cannot be
        // expressed as Chat Completions text at all, and flattening a signature
        // is what invalidates it.
        // The windows have no field here either, and the server's own
        // allowance is not the caller's business.
        // Encrypted items are the exception, and the reason is not that they
        // deserve paint: they are not text to read but the artefact the model
        // has to receive again on its next call. Losing them is losing the
        // turn's own reasoning between two tool calls — the model reasons its
        // way back to what it already concluded, rereads what it already read,
        // and pays for the same thoughts twice. They ride a frame of their own
        // (`event: blazer-reasoning`, the same instrument as `blazer-usage`),
        // untouched, and only the ones that carry a sealed blob: an item
        // without one is a shell the provider would refuse.
        Some(StreamEvent::Reasoning(blazer_common::llm::ReasoningTrace::Encrypted { items })) => {
            let sealed: Vec<&serde_json::Value> =
                items.iter().filter(|item| seals_reasoning(item)).collect();
            match (sealed.is_empty(), serde_json::to_string(&sealed)) {
                (false, Ok(body)) => {
                    SsePayload::Chunk(format!("event: blazer-reasoning\ndata: {body}\n\n"))
                }
                _ => SsePayload::Skip,
            }
        }
        Some(StreamEvent::Reasoning(_)) => SsePayload::Skip,
        // The subscription's own windows, for a client that wants them. They
        // cannot ride headers: the response started when the first token did,
        // and the provider says how much is left when its turn ends. A frame
        // of its own (`event: blazer-usage`) is what the TUI reads in server
        // mode; every other client ignores an event it does not know
        // (decided 03-12).
        Some(StreamEvent::Usage(windows)) => match serde_json::to_string(&windows) {
            Ok(body) => SsePayload::Chunk(format!("event: blazer-usage\ndata: {body}\n\n")),
            Err(_) => SsePayload::Skip,
        },
        // The finished calls go out whole in `ToolCalls`; relaying the
        // fragments too would make the client concatenate the arguments twice.
        Some(StreamEvent::ToolCallDelta { .. }) => SsePayload::Skip,
        // Nothing of its own goes out: the split belongs in the terminal
        // chunk's `usage`, which is where a Chat Completions client looks for
        // it. Stash it and draw the next event.
        Some(StreamEvent::CacheUsage { read, written }) => {
            state.cached_tokens = read;
            state.cache_written_tokens = written;
            SsePayload::Skip
        }
        // Not the caller's business either: the diagnosis is booked on this
        // side (`booked_stream`), and a chat-completions client has no field
        // to put it in.
        Some(StreamEvent::CacheDiagnostics(_)) => SsePayload::Skip,
        Some(StreamEvent::ToolCalls(calls)) => {
            state.had_tool_calls = true;
            let tool_calls: Vec<serde_json::Value> = calls
                .iter()
                .enumerate()
                .map(|(index, call)| {
                    let mut value = native_call_to_openai_tool_call(call);
                    value["index"] = serde_json::json!(index);
                    value
                })
                .collect();
            let chunk = serde_json::json!({
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": { "tool_calls": tool_calls },
                    "finish_reason": null
                }]
            });
            SsePayload::Chunk(format!("data: {chunk}\n\n"))
        }
        Some(StreamEvent::Done {
            tokens_predicted,
            tokens_evaluated,
            finish_reason: provider_finish_reason,
            ..
        }) => {
            // Never a bare `stop` over nothing: the client reads that as the
            // model having answered and chosen to say nothing, and turns a cut
            // or cancelled call into "el modelo no devolvió texto".
            if let Some(message) = terminal_without_an_answer(
                state.answer_emitted,
                state.had_tool_calls,
                state.cancelled,
                provider_finish_reason.as_deref(),
            ) {
                return SsePayload::Terminal(error_terminal(&message));
            }
            let finish_reason = relay_finish_reason(provider_finish_reason, state.had_tool_calls);
            let mut usage = serde_json::json!({
                "prompt_tokens": tokens_evaluated,
                "completion_tokens": tokens_predicted,
                "total_tokens": tokens_evaluated + tokens_predicted
            });
            if let Some(details) = state.prompt_tokens_details() {
                usage["prompt_tokens_details"] = details;
            }
            let mut chunk = serde_json::json!({
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {},
                    "finish_reason": finish_reason
                }],
                "usage": usage
            });
            // The turn's routing token, for the caller's next request of the
            // same turn. It cannot ride a response header — the head went out
            // with the first token — so it rides the terminal chunk, where the
            // subscription windows already go.
            if let Some(token) = state.turn_state.as_deref().and_then(|cell| cell.token()) {
                chunk["blazer_turn_state"] = serde_json::json!(token);
            }
            SsePayload::Terminal(format!("data: {chunk}\n\ndata: [DONE]\n\n"))
        }
        Some(StreamEvent::Error { message }) => SsePayload::Terminal(error_terminal(&message)),
        // The provider's channel closed without a `Done`: the stream never said
        // how it ended, so it did not end. Answering with `[DONE]` alone left
        // the client to diagnose "nothing" on its own.
        None => SsePayload::Terminal(error_terminal(
            "the provider's stream ended without an ending (no response.completed): the answer \
             is cut, not finished",
        )),
    }
}

/// `stream: false` path: drain the provider events and answer with a single
/// aggregated (non-SSE) chat.completion JSON.
async fn aggregate_completion(mut rx: mpsc::Receiver<StreamEvent>) -> Response {
    let mut content = String::new();
    let mut tool_calls: Vec<blazer_common::llm::NativeToolCall> = Vec::new();
    let mut prompt_tokens = 0usize;
    let mut completion_tokens = 0usize;
    let mut cached_tokens: Option<u64> = None;
    let mut cache_written_tokens: Option<u64> = None;
    let mut provider_finish_reason: Option<String> = None;
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content: chunk } => content.push_str(&chunk),
            StreamEvent::ToolCalls(calls) => tool_calls.extend(calls),
            StreamEvent::ToolCallDelta { .. } => {}
            // Same rule as the streaming path: no reasoning on this wire,
            // because plain reasoning is already inside `content` as `<think>`
            // tokens and a `reasoning_content` field would be its second copy.
            //
            // Subscription windows stay off this wire too: it speaks OpenAI's
            // chat-completions shape, which has no field for them, and the
            // server's own account is not the caller's business.
            StreamEvent::Reasoning(_) | StreamEvent::Usage(_) => {}
            // Same as the streaming path: the split belongs in `usage`, so it
            // is stashed here and drawn when the body is assembled below.
            StreamEvent::CacheUsage { read, written } => {
                cached_tokens = read;
                cache_written_tokens = written;
            }
            StreamEvent::CacheDiagnostics(_) => {}
            StreamEvent::Done {
                tokens_predicted,
                tokens_evaluated,
                finish_reason,
                ..
            } => {
                prompt_tokens = tokens_evaluated;
                completion_tokens = tokens_predicted;
                provider_finish_reason = finish_reason;
            }
            StreamEvent::Error { message } => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(serde_json::json!({ "error": relay_error_object(&message) })),
                )
                    .into_response();
            }
        }
    }

    // Same rule as the streaming drain: an empty answer is not a `stop`.
    if let Some(message) = terminal_without_an_answer(
        !content.is_empty(),
        !tool_calls.is_empty(),
        false,
        provider_finish_reason.as_deref(),
    ) {
        return (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": { "message": message } })),
        )
            .into_response();
    }

    let finish_reason = relay_finish_reason(provider_finish_reason, !tool_calls.is_empty());
    let mut message = serde_json::json!({
        "role": "assistant",
        "content": content,
    });
    if !tool_calls.is_empty() {
        let calls: Vec<serde_json::Value> = tool_calls
            .iter()
            .map(native_call_to_openai_tool_call)
            .collect();
        message["tool_calls"] = serde_json::Value::Array(calls);
    }

    let mut usage = serde_json::json!({
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": prompt_tokens + completion_tokens
    });
    if let Some(details) = build_prompt_tokens_details(cached_tokens, cache_written_tokens) {
        usage["prompt_tokens_details"] = details;
    }

    Json(serde_json::json!({
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason
        }],
        "usage": usage
    }))
    .into_response()
}

/// Attempt `stream_completion`, retrying the initial request when the provider
/// emits a retryable error (HTTP 429 / 5xx-like) before it has said anything.
///
/// We can only retry *before* any tokens have been delivered: once the model
/// starts streaming we have no safe way to resume mid-response. So this peeks
/// the first meaningful event from the channel: if it is `StreamEvent::Error`
/// with a retryable classification, we drop the receiver, back off, and start
/// over. Otherwise we splice what was peeked back into a fresh channel that the
/// caller drains normally.
///
/// "Meaningful" because the leading `Usage` events are not: the ChatGPT
/// subscription emits its window frame (`x-codex-*`) before the provider has
/// decided anything, so an attempt from ChatGPT ALWAYS opens with `Usage`.
/// Looking only at the first event meant a 502 behind it was read as "no error"
/// and handed through — nothing from ChatGPT was ever retried. Those frames are
/// kept and replayed, so nothing the provider said is lost.
///
/// Note: the underlying `LlmProvider::stream_completion` trait only surfaces
/// errors as message strings — there are no HTTP headers reachable here, so
/// `Retry-After` parsing isn't usable at this layer. We fall back to the
/// exponential-backoff schedule. The header-aware `parse_retry_after` helper
/// exists in `blazer-common::retry` for future use when the trait grows richer
/// error metadata (or for the raw `reqwest` retry loops inside provider
/// clients, which we intentionally leave untouched per task scope).
async fn stream_with_retry(
    provider: Arc<dyn blazer_common::llm::LlmProvider>,
    input: ChatInput,
    limits: StreamLimits,
    cancel: CancellationToken,
) -> mpsc::Receiver<StreamEvent> {
    let config = RetryConfig::default();
    let mut last_error: Option<String> = None;

    for attempt in 0..config.max_attempts {
        // A call whose surface has gone is not worth retrying, and a delay
        // between attempts is the wrong place to keep a stopped turn alive.
        if cancel.is_cancelled() {
            return empty_receiver();
        }
        // Every attempt gets its own deadlines, and so does everything the
        // caller drains afterwards: the guard wraps the channel, so waiting for
        // the first event here, and for each following one in the SSE loop,
        // can never last forever whatever is behind the provider.
        let mut rx = guard_events(
            provider.stream_completion(input.clone(), cancel.child_token()),
            limits,
        );

        // Peek past the leading `Usage` frames, up to the first event that
        // says how the attempt is going. `leading` keeps them in order so the
        // caller reads exactly what the provider sent.
        let mut leading: Vec<StreamEvent> = Vec::new();
        let mut first_error: Option<String> = None;
        loop {
            match rx.recv().await {
                Some(StreamEvent::Usage(windows)) => {
                    leading.push(StreamEvent::Usage(windows));
                }
                Some(StreamEvent::Error { message }) => {
                    first_error = Some(message);
                    break;
                }
                Some(event) => {
                    leading.push(event);
                    break;
                }
                // Closed: with nothing but usage frames this is a stream that
                // said nothing, handled below like any other empty attempt.
                None => break,
            }
        }

        if let Some(message) = first_error {
            let kind = classify(None, &message);
            if !is_retryable(kind) {
                // Not retryable — splice the error back and return.
                return splice_attempt(leading, Some(StreamEvent::Error { message }), rx);
            }
            let is_last = attempt + 1 >= config.max_attempts;
            if is_last {
                warn!(
                    attempt = attempt + 1,
                    max = config.max_attempts,
                    "provider error after final retry: {message}"
                );
                return splice_attempt(leading, Some(StreamEvent::Error { message }), rx);
            }
            let delay = backoff_delay(attempt, &config);
            warn!(
                attempt = attempt + 1,
                max = config.max_attempts,
                delay_ms = delay.as_millis() as u64,
                "retryable provider error, backing off: {message}"
            );
            last_error = Some(message);
            // A stop during the wait ends the turn here, not after the
            // backoff: the person asked for it and the slot should be free.
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = cancel.cancelled() => return empty_receiver(),
            }
            continue;
        }

        // The first meaningful event is a normal token / done (or there was
        // none): splice what was peeked back. An attempt that said nothing at
        // all is transient and retried with backoff, matching the
        // connection-error policy.
        if !leading.is_empty() {
            return splice_attempt(leading, None, rx);
        }
        let is_last = attempt + 1 >= config.max_attempts;
        if is_last {
            let msg = last_error
                .clone()
                .unwrap_or_else(|| "provider stream closed unexpectedly".to_string());
            return error_only_receiver(msg);
        }
        let delay = backoff_delay(attempt, &config);
        warn!(
            attempt = attempt + 1,
            max = config.max_attempts,
            delay_ms = delay.as_millis() as u64,
            "provider stream closed with no events, retrying"
        );
        last_error = Some("provider stream closed unexpectedly".to_string());
        // A stop during the wait ends the turn here, not after the
        // backoff: the person asked for it and the slot should be free.
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = cancel.cancelled() => return empty_receiver(),
        }
    }

    error_only_receiver(
        last_error.unwrap_or_else(|| "provider failed after all retries".to_string()),
    )
}

/// Build a new receiver that yields what was peeked from an attempt (`leading`,
/// then `extra` when the attempt ended on an error) and then everything left in
/// `rest`. Also used by the other wire formats to put back the first event
/// they peeked at before committing to a streaming response.
pub(crate) fn splice_attempt(
    leading: Vec<StreamEvent>,
    extra: Option<StreamEvent>,
    mut rest: mpsc::Receiver<StreamEvent>,
) -> mpsc::Receiver<StreamEvent> {
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        for event in leading {
            if tx.send(event).await.is_err() {
                return;
            }
        }
        if let Some(event) = extra {
            if tx.send(event).await.is_err() {
                return;
            }
        }
        while let Some(ev) = rest.recv().await {
            if tx.send(ev).await.is_err() {
                break;
            }
        }
    });
    rx
}

/// Build a receiver that is already closed: the call was stopped before it
/// produced anything.
fn empty_receiver() -> mpsc::Receiver<StreamEvent> {
    let (_tx, rx) = mpsc::channel(1);
    rx
}

/// Build a receiver that yields a single `Error` event and closes.
fn error_only_receiver(message: String) -> mpsc::Receiver<StreamEvent> {
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(async move {
        let _ = tx.send(StreamEvent::Error { message }).await;
    });
    rx
}

/// The plain text of a message whose content may be absent or split into
/// parts. An assistant that only called a tool has no content at all, and that
/// is not a reason to lose the turn.
fn content_text(content: Option<OpenAiContent>) -> String {
    match content {
        None => String::new(),
        Some(OpenAiContent::Text(text)) => text,
        Some(OpenAiContent::Parts(parts)) => parts
            .into_iter()
            .filter_map(|part| part.text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn split_messages(messages: Vec<OpenAiChatMessage>) -> (String, Vec<ChatMessage>) {
    let mut system_parts = Vec::new();
    let mut turns = Vec::new();

    for message in messages {
        let role = message.role;
        // A prior assistant turn's reasoning, sent back by a Chat Completions
        // client as `reasoning_content`, rides upstream as a Plain trace on
        // that same message. It must stay text and stay on the assistant
        // message it arrived on — the provider reads it from there.
        let reasoning = message
            .reasoning_content
            .filter(|text| !text.trim().is_empty())
            .map(|text| blazer_common::llm::ReasoningTrace::Plain { text });
        let lift = |msg: &mut ChatMessage| {
            msg.reasoning_trace = reasoning.clone();
        };
        // A `tool` turn is a result, not prose: it keeps its id and is never
        // merged into the system prompt whatever its content.
        if role == "tool" {
            let id = message.tool_call_id.unwrap_or_default();
            let mut msg = ChatMessage::tool_result(id, content_text(message.content));
            lift(&mut msg);
            turns.push(msg);
            continue;
        }
        // An assistant that called a tool carries little or no text. It is a
        // real turn even when `content` is null or empty — dropping it is what
        // left its results orphaned upstream.
        let calls: Vec<blazer_common::llm::NativeToolCall> = message
            .tool_calls
            .unwrap_or_default()
            .into_iter()
            .filter_map(OpenAiToolCall::into_native)
            .collect();
        if !calls.is_empty() {
            let mut msg = ChatMessage::assistant_tool_calls(content_text(message.content), calls);
            lift(&mut msg);
            turns.push(msg);
            continue;
        }
        match message.content {
            None => {}
            Some(OpenAiContent::Text(text)) => {
                if role == "system" {
                    if !text.trim().is_empty() {
                        system_parts.push(text);
                    }
                } else {
                    let mut msg = ChatMessage::text(role, text);
                    lift(&mut msg);
                    turns.push(msg);
                }
            }
            Some(OpenAiContent::Parts(parts)) => {
                let mut text_parts: Vec<String> = Vec::new();
                let mut images: Vec<ImageAttachment> = Vec::new();
                for part in parts {
                    if let Some(text) = part.text {
                        if !text.is_empty() {
                            text_parts.push(text);
                        }
                    }
                    if let Some(img) = part.image_url {
                        let mime_type = if img.url.starts_with("data:image/jpeg")
                            || img.url.starts_with("data:image/jpg")
                        {
                            "image/jpeg"
                        } else if img.url.starts_with("data:image/webp") {
                            "image/webp"
                        } else if img.url.starts_with("data:image/gif") {
                            "image/gif"
                        } else {
                            "image/png"
                        };
                        images.push(ImageAttachment {
                            path: img.url,
                            mime_type: mime_type.to_string(),
                        });
                    }
                    if let Some(audio) = part.input_audio {
                        images.push(audio.into_attachment());
                    }
                    if let Some(video) = part.video_url {
                        match inline_video(video.url) {
                            Some(attachment) => images.push(attachment),
                            None => text_parts.push(
                                "[video attached, but not inline (data:video/…;base64,…): it was not sent to the model]"
                                    .to_string(),
                            ),
                        }
                    }
                }
                let content = text_parts.join("\n");
                if role == "system" {
                    if !content.trim().is_empty() {
                        system_parts.push(content);
                    }
                } else if images.is_empty() {
                    let mut msg = ChatMessage::text(role, content);
                    lift(&mut msg);
                    turns.push(msg);
                } else {
                    let mut msg = ChatMessage::with_images(role, content, images);
                    lift(&mut msg);
                    turns.push(msg);
                }
            }
        }
    }

    (system_parts.join("\n\n"), turns)
}

/// Give each assistant turn back the reasoning items it produced.
///
/// The client returns them in `blazer_reasoning_items`, keyed by the call id of
/// the response they belong to, because Chat Completions has no place for a
/// sealed blob and the order they came in is part of the contract. Here they
/// become what `build_input` already replays for a direct turn — the message's
/// own `Encrypted` trace — so the relayed path reuses the ordering the direct
/// path has always had instead of a second, parallel one.
fn attach_native_reasoning(
    turns: &mut [ChatMessage],
    groups: Option<HashMap<String, Vec<serde_json::Value>>>,
) {
    let Some(groups) = groups.filter(|groups| !groups.is_empty()) else {
        return;
    };
    for turn in turns.iter_mut().filter(|turn| turn.role == "assistant") {
        let Some(calls) = turn.tool_calls.as_ref().filter(|calls| !calls.is_empty()) else {
            continue;
        };
        // The response's own first call is the key: the items belong to the
        // whole response, and a call id is the only name for it that both
        // sides can still spell after a compaction has rewritten the history.
        let sealed: Vec<serde_json::Value> = calls
            .iter()
            .find_map(|call| groups.get(&call.id))
            .map(|items| {
                items
                    .iter()
                    .filter(|item| seals_reasoning(item))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if !sealed.is_empty() {
            turn.reasoning_trace =
                Some(blazer_common::llm::ReasoningTrace::Encrypted { items: sealed });
        }
    }
}

/// Splits a provider's token stream into thinking and answer segments.
///
/// The provider clients wrap plain reasoning in `<think>…</think>` Token
/// events so every surface renders it the same way; the wire formats that
/// have a reasoning block of their own (Anthropic thinking blocks, Responses
/// reasoning items) read the tags back out here instead of delivering the
/// same text twice. A tag can arrive split across two events, so the last
/// few characters are held back until more text — or the end of the stream —
/// proves they are not the start of one.
pub(crate) struct ThinkSplitter {
    buffer: String,
    in_thinking: bool,
}

const THINK_OPEN: &str = "<think>";
const THINK_CLOSE: &str = "</think>";

impl Default for ThinkSplitter {
    fn default() -> Self {
        Self::new()
    }
}

impl ThinkSplitter {
    pub(crate) fn new() -> Self {
        Self {
            buffer: String::new(),
            in_thinking: false,
        }
    }
    /// Feed one token's content; returns the `(is_thinking, text)` segments
    /// in order. Empty segments are never returned.
    pub(crate) fn push(&mut self, content: &str) -> Vec<(bool, String)> {
        self.buffer.push_str(content);
        self.drain(false)
    }

    /// Flush what is left when the stream ends: a held-back tail that never
    /// completed a tag is text, not a tag.
    pub(crate) fn finish(&mut self) -> Vec<(bool, String)> {
        self.drain(true)
    }

    fn drain(&mut self, flush: bool) -> Vec<(bool, String)> {
        let mut segments: Vec<(bool, String)> = Vec::new();
        loop {
            let found = match (self.buffer.find(THINK_OPEN), self.buffer.find(THINK_CLOSE)) {
                (Some(a), Some(b)) => {
                    if a <= b {
                        Some((a, THINK_OPEN, true))
                    } else {
                        Some((b, THINK_CLOSE, false))
                    }
                }
                (Some(a), None) => Some((a, THINK_OPEN, true)),
                (None, Some(b)) => Some((b, THINK_CLOSE, false)),
                (None, None) => None,
            };
            match found {
                Some((at, tag, opens)) => {
                    if at > 0 {
                        segments.push((self.in_thinking, self.buffer[..at].to_string()));
                    }
                    self.buffer.drain(..at + tag.len());
                    self.in_thinking = opens;
                }
                None => {
                    // Hold back a tail that could still grow into a tag.
                    let hold = if flush { 0 } else { tag_prefix_len(&self.buffer) };
                    let keep = self.buffer.len() - hold;
                    if keep > 0 {
                        segments.push((self.in_thinking, self.buffer[..keep].to_string()));
                        self.buffer.drain(..keep);
                    }
                    break;
                }
            }
        }
        segments.retain(|(_, text)| !text.is_empty());
        segments
    }
}

/// How many trailing characters of `text` could still grow into `<think>` or
/// `</think>`: the longest suffix that is a prefix of either tag.
fn tag_prefix_len(text: &str) -> usize {
    let longest_tag = THINK_OPEN.len().max(THINK_CLOSE.len());
    let start = text.len().saturating_sub(longest_tag - 1);
    (start..text.len())
        .find(|&i| THINK_OPEN.starts_with(&text[i..]) || THINK_CLOSE.starts_with(&text[i..]))
        .map(|i| text.len() - i)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client of the other formats names no conversation; its spending is
    /// booked under the format, and a named conversation always wins.
    #[test]
    fn a_call_without_a_conversation_is_booked_under_its_format() {
        assert_eq!(
            booking_name(None, Some("api:/v1/messages")).as_deref(),
            Some("api:/v1/messages")
        );
        assert_eq!(booking_name(Some("s".into()), Some("api")).as_deref(), Some("s"));
        assert_eq!(booking_name(None, None), None, "the chat wire is unchanged");
    }
    use blazer_common::llm::NativeToolCall;
    use std::sync::atomic::AtomicUsize;

    /// The other end of the 21-11 chain: the TUI now sends the level it was
    /// asked for, and the relay hands it to the provider client, which
    /// translates it against the real endpoint's `/props`
    /// (`apply_reasoning`, tested where it lives).
    #[test]
    fn the_relay_reads_the_effort_level_the_client_sent() {
        let mut extra = blazer_common::provider_options::JsonMap::new();
        extra.insert("reasoning_effort".into(), serde_json::json!("none"));
        assert_eq!(effort_from_request_extra(&extra), Some("none".to_string()));

        // Nothing said, or a blank, is not an instruction.
        let mut empty = blazer_common::provider_options::JsonMap::new();
        assert_eq!(effort_from_request_extra(&empty), None);
        empty.insert("reasoning_effort".into(), serde_json::json!("  "));
        assert_eq!(effort_from_request_extra(&empty), None);
    }

    // ── The terminal frame when there is no answer behind it ────────────────
    //
    // 03-12, measured over one session: 43 of ~450 calls reached the TUI as
    // `{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{0,0,0}}` with
    // nothing before it, and the client answered "the model did not return
    // text". A `stop` with no answer says the model chose to be silent, which
    // is never what happened: the provider was cut, the call was replaced, or
    // the answer was filtered. These pin the replacement wording.

    fn done_with(reason: Option<&str>) -> StreamEvent {
        StreamEvent::Done {
            tokens_predicted: 0,
            tokens_evaluated: 0,
            duration_ms: 0,
            finish_reason: reason.map(str::to_string),
        }
    }

    fn terminal_of(event: Option<StreamEvent>, state: &mut SseState) -> String {
        match sse_payload_for_event(event, state) {
            SsePayload::Terminal(frame) => frame,
            SsePayload::Chunk(_) => panic!("this event must end the stream"),
            SsePayload::Skip => panic!("this event must put something on the wire"),
        }
    }

    fn text_chunk(state: &mut SseState, text: &str) {
        let SsePayload::Chunk(_) = sse_payload_for_event(
            Some(StreamEvent::Token {
                content: text.into(),
            }),
            state,
        ) else {
            panic!("a token goes out");
        };
    }

    #[test]
    fn an_answer_that_never_started_is_not_a_stop() {
        let mut state = SseState::default();
        let frame = terminal_of(Some(done_with(None)), &mut state);

        assert!(frame.contains("\"error\""), "{frame}");
        assert!(
            !frame.contains("\"finish_reason\":\"stop\""),
            "a silent stop is the bug: {frame}"
        );
        assert!(frame.contains("nothing"), "{frame}");
        assert!(frame.ends_with("data: [DONE]\n\n"), "{frame}");
    }

    /// The turn's routing token has to travel back: the response head went out
    /// with the first token, so the terminal chunk is the only place left — the
    /// same reason the subscription windows ride a frame of their own.
    #[test]
    fn the_terminal_chunk_hands_back_the_turns_routing_token() {
        let cell = blazer_common::llm::TurnState::new();
        cell.remember("route-77");
        let mut state = SseState {
            turn_state: Some(cell),
            answer_emitted: true,
            ..SseState::default()
        };
        let frame = terminal_of(Some(done_with(Some("stop"))), &mut state);
        assert!(
            frame.contains("\"blazer_turn_state\":\"route-77\""),
            "the caller cannot replay a token it never received: {frame}"
        );

        // A turn the endpoint never pinned says nothing rather than an empty key.
        let mut unpinned = SseState {
            answer_emitted: true,
            ..SseState::default()
        };
        let frame = terminal_of(Some(done_with(Some("stop"))), &mut unpinned);
        assert!(!frame.contains("blazer_turn_state"), "{frame}");
    }

    /// A relayed request seeds the cell with the token its caller brought: a
    /// turn that started on a direct connection and continues through the relay
    /// must stay on the backend it was pinned to.
    #[test]
    fn a_relayed_request_reads_the_callers_routing_token() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hola"}],
            "blazer_turn_state": "route-12"
        }))
        .expect("the request parses");
        assert_eq!(
            turn_state_cell(&request).token().as_deref(),
            Some("route-12")
        );

        let plain: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hola"}]
        }))
        .expect("the request parses");
        assert_eq!(turn_state_cell(&plain).token(), None);
    }

    /// A relayed request without a pair is refused, and the sentence says what
    /// is missing — in both languages, because it reaches a screen.
    ///
    /// The old behaviour was `provider_handle_for_request(None, None)`, i.e. the
    /// server's ACTIVE provider: whatever session touched it last. That is how
    /// a `gpt-6.2-sol` turn was answered by the local model on 03-12.
    #[test]
    fn a_relayed_request_without_a_pair_is_refused() {
        assert!(!names_a_pair(None, None));
        assert!(!names_a_pair(Some("  "), Some("")));
        assert!(names_a_pair(Some("chatgpt"), None));
        assert!(names_a_pair(None, Some("gpt-6.2-sol")));

        let refusal = RelayResolveError::no_pair();
        assert!(refusal.names_a_missing_pair, "the caller's mistake: a 400");
        assert!(refusal.message.contains("proveedor"), "{}", refusal.message);
        assert!(refusal.message.contains("provider"), "{}", refusal.message);
        assert!(
            refusal.message.contains("relay"),
            "the sentence has to say the server does not choose: {}",
            refusal.message
        );
    }

    #[test]
    fn a_channel_that_closes_without_an_ending_says_so() {
        let mut state = SseState::default();
        let frame = terminal_of(None, &mut state);

        assert!(frame.contains("\"error\""), "a bare [DONE] says nothing: {frame}");
        assert!(frame.contains("without an ending"), "{frame}");
    }

    #[test]
    fn a_cancelled_call_says_it_was_cancelled() {
        let mut state = SseState {
            cancelled: true,
            ..Default::default()
        };
        let frame = terminal_of(Some(done_with(None)), &mut state);

        assert!(frame.contains("cancelled"), "{frame}");
    }

    #[test]
    fn an_answer_that_started_still_ends_on_stop() {
        let mut state = SseState::default();
        text_chunk(&mut state, "hola");
        let frame = terminal_of(Some(done_with(None)), &mut state);

        assert!(frame.contains("\"finish_reason\":\"stop\""), "{frame}");
        assert!(!frame.contains("\"error\""), "{frame}");
    }

    #[test]
    fn a_cut_answer_keeps_the_length_reason() {
        let mut state = SseState::default();
        text_chunk(&mut state, "hola");
        // The Responses API's word for the output limit; `length` is the one a
        // Chat Completions client reads as truncation.
        let frame = terminal_of(Some(done_with(Some("max_output_tokens"))), &mut state);

        assert!(frame.contains("\"finish_reason\":\"length\""), "{frame}");
        assert!(!frame.contains("\"error\""), "{frame}");
    }

    #[test]
    fn an_ending_the_client_cannot_read_is_an_error() {
        let mut state = SseState::default();
        text_chunk(&mut state, "hola");
        // `interrupted` is how the subscription says the answer was cut short;
        // passed through, a Chat Completions client treats it as a plain stop.
        let frame = terminal_of(Some(done_with(Some("interrupted"))), &mut state);

        assert!(frame.contains("\"error\""), "{frame}");
        assert!(frame.contains("interrupted"), "{frame}");
        assert!(!frame.contains("\"finish_reason\":\"stop\""), "{frame}");
    }

    /// The concurrency half: two answers for one conversation share the entry
    /// in `RelayTurns`, and the older one is cancelled. Until now it ended as a
    /// finished `stop` — the exact frame the TUI read as "the model said
    /// nothing", from a call that had been cut by its own sibling.
    #[tokio::test]
    async fn a_displaced_answer_says_it_was_cancelled() {
        use futures::StreamExt;

        let (tx, rx) = mpsc::channel(4);
        let turns = Arc::new(RelayTurns::new());
        let turn = turns.begin(Some("conv-1"), CallKind::Session);
        let mut sse = Box::pin(sse_stream(rx, turn, blazer_common::llm::TurnState::new()));

        // The next answer for the same conversation takes its place.
        let replacement = turns.begin(Some("conv-1"), CallKind::Session);
        // What a cancelled provider answers with: a `Done` and nothing else.
        tx.send(done_with(None)).await.unwrap();

        let payload = match sse.next().await {
            Some(Ok(bytes)) => String::from_utf8_lossy(&bytes).to_string(),
            other => panic!("expected one terminal frame, got {other:?}"),
        };
        assert!(payload.contains("cancelled"), "{payload}");
        drop(replacement);
    }

    /// A cancellation that lands *while* the stream is waiting for the provider
    /// is still a cancellation. Until now the flag was read before the wait, so
    /// a `Done` that arrived after the replacement had already begun was drawn
    /// with the stale `cancelled = false` and handed over as a finished `stop`.
    #[tokio::test]
    async fn a_turn_cancelled_while_waiting_for_the_next_event_is_not_a_stop() {
        use std::task::{Context, Poll, Waker};

        let (tx, rx) = mpsc::channel(4);
        let turns = Arc::new(RelayTurns::new());
        let turn = turns.begin(Some("conv-1"), CallKind::Session);
        let mut sse = Box::pin(sse_stream(rx, turn, blazer_common::llm::TurnState::new()));

        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);

        // Half an answer is already out when the replacement starts.
        tx.send(StreamEvent::Token {
            content: "Voy a revisar el módulo y".into(),
        })
        .await
        .unwrap();
        let first = match sse.as_mut().poll_next(&mut cx) {
            Poll::Ready(Some(Ok(bytes))) => String::from_utf8_lossy(&bytes).to_string(),
            other => panic!("expected the first chunk, got {other:?}"),
        };
        assert!(first.contains("Voy a revisar"), "{first}");

        // The stream parks in `rx.recv().await`, which is where a call spends
        // its time, and only then does the replacement take the conversation.
        assert!(
            matches!(sse.as_mut().poll_next(&mut cx), Poll::Pending),
            "the stream should be waiting for the provider"
        );
        let replacement = turns.begin(Some("conv-1"), CallKind::Session);
        // What the cancelled provider answers with: a `Done` and nothing else.
        tx.send(done_with(None)).await.unwrap();

        let payload = match sse.as_mut().poll_next(&mut cx) {
            Poll::Ready(Some(Ok(bytes))) => String::from_utf8_lossy(&bytes).to_string(),
            other => panic!("expected one terminal frame, got {other:?}"),
        };
        assert!(payload.contains("\"error\""), "{payload}");
        assert!(payload.contains("cancelled"), "{payload}");
        assert!(
            !payload.contains("\"finish_reason\":\"stop\""),
            "a cancelled turn must not end as a finished answer: {payload}"
        );
        drop(replacement);
    }

    #[tokio::test]
    async fn a_provider_stream_that_ends_without_an_ending_says_so() {
        use futures::StreamExt;

        let (tx, rx) = mpsc::channel(4);
        let turns = Arc::new(RelayTurns::new());
        let turn = turns.begin(Some("conv-1"), CallKind::Session);
        let mut sse = Box::pin(sse_stream(rx, turn, blazer_common::llm::TurnState::new()));
        tx.send(StreamEvent::Token { content: "Blur Cam y".into() })
            .await
            .unwrap();
        drop(tx);

        let mut frames = Vec::new();
        while let Some(Ok(bytes)) = sse.next().await {
            frames.push(String::from_utf8_lossy(&bytes).to_string());
        }
        let last = frames.last().unwrap_or_else(|| panic!("no frames: {frames:?}"));
        assert!(last.contains("\"error\""), "{frames:?}");
        assert!(last.contains("without an ending"), "{frames:?}");
    }

    /// A provider that never stops talking: it keeps emitting tokens until its
    /// cancel token fires. The shape of a local model filling its slot.
    #[derive(Default)]
    struct EndlessProvider {
        token: Mutex<Option<CancellationToken>>,
        emitted: Arc<AtomicUsize>,
    }

    impl EndlessProvider {
        fn token(&self) -> CancellationToken {
            self.token
                .lock()
                .unwrap()
                .clone()
                .expect("the provider was asked at least once")
        }

        fn emitted(&self) -> usize {
            self.emitted.load(Ordering::SeqCst)
        }
    }

    impl blazer_common::llm::LlmProvider for EndlessProvider {
        fn health(
            &self,
        ) -> Pin<Box<dyn std::future::Future<Output = anyhow::Result<LlmHealth>> + Send + '_>>
        {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            _input: ChatInput,
            cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            *self.token.lock().unwrap() = Some(cancel.clone());
            let emitted = self.emitted.clone();
            let (tx, rx) = mpsc::channel(4);
            tokio::spawn(async move {
                loop {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let token = StreamEvent::Token {
                        content: "sigo hablando ".into(),
                    };
                    if tx.send(token).await.is_err() {
                        break;
                    }
                    emitted.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            });
            rx
        }
    }

    fn endless_input() -> ChatInput {
        ChatInput::default()
    }

    fn relay_limits() -> StreamLimits {
        StreamLimits::default()
    }

    /// `P18`, 29-11: stopping an answer closed the socket and left the provider
    /// generating, holding its llama.cpp slot. Dropping the stream a surface
    /// reads is now what ends the call behind it.
    #[tokio::test]
    async fn dropping_the_stream_stops_the_provider_generating() {
        use futures::StreamExt;

        let provider = Arc::new(EndlessProvider::default());
        let turns = Arc::new(RelayTurns::new());
        let turn = turns.begin(Some("conv-1"), CallKind::Session);
        let rx = stream_with_retry(
            provider.clone(),
            endless_input(),
            relay_limits(),
            turn.cancel_token(),
        )
        .await;
        let mut sse = Box::pin(sse_stream(rx, turn, blazer_common::llm::TurnState::new()));

        sse.next().await.expect("the first frame arrives");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!provider.token().is_cancelled(), "generating before the stop");
        let before = provider.emitted();

        // The surface stopped: the body goes away.
        drop(sse);

        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            provider.token().is_cancelled(),
            "the provider's call is cancelled, not just the socket"
        );
        let after = provider.emitted();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            provider.emitted(),
            after,
            "the provider stopped emitting (was {before}, then {after})"
        );
    }

    /// The same stop, seen by the provider's own socket.
    ///
    /// The test above reads the token a fake provider exposes; that is the
    /// relay's intention, not the disconnect. On llama.cpp only the disconnect
    /// frees the slot (`P18`, 29-11), so this runs the real
    /// `OpenAiCompatClient` against a fake llama.cpp that counts its open
    /// answer streams, and drops the SSE body the surface was reading.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_surface_hanging_up_closes_the_connection_to_the_provider() {
        use blazer_common::fake_llama::{client_for, FakeLlama};
        use blazer_common::llm::LlmProvider;
        use futures::StreamExt;

        let fake = FakeLlama::start().await;
        let provider: Arc<dyn LlmProvider> = Arc::new(client_for(&fake, None));
        let turns = Arc::new(RelayTurns::new());
        let turn = turns.begin(Some("conv-1"), CallKind::Session);
        let rx = tokio::time::timeout(
            Duration::from_secs(15),
            stream_with_retry(
                provider,
                endless_input(),
                relay_limits(),
                turn.cancel_token(),
            ),
        )
        .await
        .expect("the relay must reach the provider");
        let mut sse = Box::pin(sse_stream(rx, turn, blazer_common::llm::TurnState::new()));
        tokio::time::timeout(Duration::from_secs(15), sse.next())
            .await
            .expect("a frame must arrive")
            .expect("the first frame arrives");
        assert_eq!(fake.open_streams(), 1, "the provider is being read");
        assert_eq!(fake.closed(), 0, "nothing closed while it answers");

        // The surface stopped, or the tab went away: the body is dropped.
        drop(sse);

        assert!(
            fake.wait_for_closed(1, Duration::from_secs(10)).await,
            "the provider must see the disconnect, not just the token: open={}, closed={}",
            fake.open_streams(),
            fake.closed()
        );
        assert_eq!(fake.open_streams(), 0, "the llama.cpp slot is free");
    }

    /// Two answers in one conversation: the second must close the first's
    /// connection *at the provider*, and never leave two generations filling
    /// two slots — the expensive failure this exists for.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_second_answer_in_the_same_conversation_closes_the_first_connection() {
        use blazer_common::fake_llama::{client_for, FakeLlama};
        use blazer_common::llm::LlmProvider;
        use futures::StreamExt;

        let fake = FakeLlama::start().await;
        let provider: Arc<dyn LlmProvider> = Arc::new(client_for(&fake, None));
        let turns = Arc::new(RelayTurns::new());

        let first = turns.begin(Some("conv-1"), CallKind::Session);
        let rx = tokio::time::timeout(
            Duration::from_secs(15),
            stream_with_retry(
                provider.clone(),
                endless_input(),
                relay_limits(),
                first.cancel_token(),
            ),
        )
        .await
        .expect("the relay must reach the provider");
        let mut first_frames = Box::pin(sse_stream(rx, first, blazer_common::llm::TurnState::new()));
        tokio::time::timeout(Duration::from_secs(15), first_frames.next())
            .await
            .expect("a frame must arrive")
            .expect("the first frame arrives");
        assert!(
            fake.wait_for_open(1, Duration::from_secs(10)).await,
            "the first answer is being generated"
        );

        // The same conversation answers again — a steer, a new turn, a resend.
        let second = turns.begin(Some("conv-1"), CallKind::Session);
        let rx = tokio::time::timeout(
            Duration::from_secs(15),
            stream_with_retry(
                provider,
                endless_input(),
                relay_limits(),
                second.cancel_token(),
            ),
        )
        .await
        .expect("the relay must reach the provider again");
        let mut second_frames = Box::pin(sse_stream(rx, second, blazer_common::llm::TurnState::new()));
        tokio::time::timeout(Duration::from_secs(15), second_frames.next())
            .await
            .expect("a frame must arrive")
            .expect("the second frame arrives");

        assert!(
            fake.wait_for_closed(1, Duration::from_secs(10)).await,
            "the answer the second one displaced must be cut at the provider: \
             open={}, opened={}, closed={}",
            fake.open_streams(),
            fake.opened(),
            fake.closed()
        );
        // One generation live, not two: the new answer keeps its own stream.
        assert_eq!(fake.opened(), 2, "both answers reached the provider");
        assert_eq!(
            fake.open_streams(),
            1,
            "only the new answer is still holding a slot"
        );
        drop(first_frames);
        drop(second_frames);
    }

    /// A one-shot that names the conversation is not a second answer: at the
    /// provider's socket, neither call closes the other.
    ///
    /// 03-12 cut a live turn because the title and the recap travel with the
    /// conversation's own `blazer_session_id`. The token-level test above reads
    /// the relay's map; this reads the two sockets.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_auxiliary_call_and_a_turn_keep_both_connections_open() {
        use blazer_common::fake_llama::{client_for, FakeLlama};
        use blazer_common::llm::LlmProvider;
        use futures::StreamExt;

        let fake = FakeLlama::start().await;
        let provider: Arc<dyn LlmProvider> = Arc::new(client_for(&fake, None));
        let turns = Arc::new(RelayTurns::new());

        let session = turns.begin(Some("conv-1"), CallKind::Session);
        let rx = tokio::time::timeout(
            Duration::from_secs(15),
            stream_with_retry(
                provider.clone(),
                endless_input(),
                relay_limits(),
                session.cancel_token(),
            ),
        )
        .await
        .expect("the relay must reach the provider");
        let mut turn_frames = Box::pin(sse_stream(rx, session, blazer_common::llm::TurnState::new()));
        tokio::time::timeout(Duration::from_secs(15), turn_frames.next())
            .await
            .expect("a frame must arrive")
            .expect("the turn answers");

        let aux = turns.begin(Some("conv-1"), CallKind::Aux);
        let rx = tokio::time::timeout(
            Duration::from_secs(15),
            stream_with_retry(provider, endless_input(), relay_limits(), aux.cancel_token()),
        )
        .await
        .expect("the relay must reach the provider for the one-shot");
        let mut aux_frames = Box::pin(sse_stream(rx, aux, blazer_common::llm::TurnState::new()));
        tokio::time::timeout(Duration::from_secs(15), aux_frames.next())
            .await
            .expect("a frame must arrive")
            .expect("the title answers");

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            fake.open_streams(),
            2,
            "both calls are still generating, neither displaced the other"
        );
        assert_eq!(fake.closed(), 0, "nothing was cut");
    }

    /// A one-shot that names the conversation is not a second answer to it.
    ///
    /// 03-12: the title and the recap travel to the relay with the
    /// conversation's own `blazer_session_id`, and `RelayTurns` cancelled the
    /// live call of that conversation — so the title cut the turn the person
    /// was waiting for, or the turn cut the title, and one of the two ended
    /// with nothing at all.
    #[tokio::test]
    async fn an_auxiliary_call_and_a_turn_share_a_conversation_and_both_finish() {
        use futures::StreamExt;

        let turns = Arc::new(RelayTurns::new());

        let (turn_tx, turn_rx) = mpsc::channel(4);
        let session = turns.begin(Some("conv-1"), CallKind::Session);
        let session_token = session.cancel_token();
        let mut turn_frames = Box::pin(sse_stream(turn_rx, session, blazer_common::llm::TurnState::new()));

        let (aux_tx, aux_rx) = mpsc::channel(4);
        let aux = turns.begin(Some("conv-1"), CallKind::Aux);
        let aux_token = aux.cancel_token();
        let mut aux_frames = Box::pin(sse_stream(aux_rx, aux, blazer_common::llm::TurnState::new()));

        assert!(
            !session_token.is_cancelled(),
            "a title does not displace the turn it belongs to"
        );
        assert!(!aux_token.is_cancelled(), "and is not displaced either");
        assert_eq!(turns.live(), 1, "a one-shot takes no place in the map");

        // Both answer: the turn with fewer words, the title its own.
        turn_tx
            .send(StreamEvent::Token {
                content: "sigo".into(),
            })
            .await
            .unwrap();
        turn_tx.send(done_with(Some("stop"))).await.unwrap();
        aux_tx
            .send(StreamEvent::Token {
                content: "un título".into(),
            })
            .await
            .unwrap();
        aux_tx.send(done_with(Some("stop"))).await.unwrap();

        let mut collected = String::new();
        while let Some(Ok(bytes)) = turn_frames.next().await {
            collected.push_str(&String::from_utf8_lossy(&bytes));
        }
        let mut collected_aux = String::new();
        while let Some(Ok(bytes)) = aux_frames.next().await {
            collected_aux.push_str(&String::from_utf8_lossy(&bytes));
        }
        assert!(collected.contains("sigo"), "the turn answered: {collected}");
        assert!(
            collected.contains("\"finish_reason\":\"stop\""),
            "the turn finished on its own ending: {collected}"
        );
        assert!(
            collected_aux.contains("un título"),
            "the title answered: {collected_aux}"
        );
        assert!(
            collected_aux.contains("\"finish_reason\":\"stop\""),
            "and finished too: {collected_aux}"
        );
        // Neither ended because the other took its place: a displaced call says
        // so in its own terminal frame, and neither of these does. (Both turns
        // are dropped now, which cancels what is left of them by design.)
        for frames in [&collected, &collected_aux] {
            assert!(
                !frames.contains("cancelled"),
                "nobody was displaced: {frames}"
            );
        }
    }

    /// And the other direction: a new turn still ends the previous answer of
    /// its conversation, and the aux call running beside it survives.
    #[tokio::test]
    async fn a_new_turn_displaces_the_previous_one_and_leaves_the_aux_call_alone() {
        let turns = Arc::new(RelayTurns::new());
        let first = turns.begin(Some("conv-1"), CallKind::Session);
        let first_token = first.cancel_token();
        let aux = turns.begin(Some("conv-1"), CallKind::Aux);
        let aux_token = aux.cancel_token();

        let second = turns.begin(Some("conv-1"), CallKind::Session);
        assert!(
            first_token.is_cancelled(),
            "the answer it replaces is cancelled"
        );
        assert!(
            !aux_token.is_cancelled(),
            "the one-shot that named the same conversation is untouched"
        );
        assert!(!second.cancel_token().is_cancelled(), "the new one runs");
        assert_eq!(turns.live(), 1, "one turn per conversation");

        drop(first);
        drop(second);
        drop(aux);
        assert_eq!(turns.live(), 0);
    }

    /// A sub-agent's turn is a conversation of its own (lote 140): it takes a
    /// place in the map, so a second turn of THAT conversation displaces the
    /// first, and a one-shot naming the same conversation is still left alone.
    #[tokio::test]
    async fn a_background_turn_is_a_conversation_of_its_own() {
        let turns = Arc::new(RelayTurns::new());
        let first = turns.begin(Some("sub-1"), CallKind::Background);
        let first_token = first.cancel_token();
        let aux = turns.begin(Some("sub-1"), CallKind::Aux);
        let aux_token = aux.cancel_token();
        assert_eq!(turns.live(), 1, "a sub-agent's turn holds its conversation");

        let second = turns.begin(Some("sub-1"), CallKind::Background);
        assert!(
            first_token.is_cancelled(),
            "the turn it replaces is cancelled"
        );
        assert!(!aux_token.is_cancelled(), "the one-shot is untouched");
        assert!(!second.cancel_token().is_cancelled(), "the new one runs");

        drop(first);
        drop(second);
        drop(aux);
        assert_eq!(turns.live(), 0);
    }

    /// A second answer in the same conversation means the first one is stale:
    /// it is cancelled as the new one starts, so two generations never write to
    /// one session and the slot is free for the next.
    #[tokio::test]
    async fn a_second_answer_in_the_same_conversation_cancels_the_first() {
        let turns = Arc::new(RelayTurns::new());
        let first = turns.begin(Some("conv-1"), CallKind::Session);
        let first_token = first.cancel_token();
        assert!(!first_token.is_cancelled());

        let second = turns.begin(Some("conv-1"), CallKind::Session);
        assert!(
            first_token.is_cancelled(),
            "the answer it replaces is cancelled"
        );
        assert!(!second.cancel_token().is_cancelled(), "the new one runs");
        assert_eq!(turns.live(), 1, "one call per conversation");

        // Another conversation is nobody's business.
        let other = turns.begin(Some("conv-2"), CallKind::Session);
        assert!(!second.cancel_token().is_cancelled());
        assert_eq!(turns.live(), 2);

        drop(second);
        assert_eq!(turns.live(), 1, "a finished call leaves the map");
        drop(first);
        drop(other);
        assert_eq!(turns.live(), 0);
    }

    #[test]
    fn openai_tools_to_native_parses_function_and_flat_shapes() {
        let tools = vec![
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a file",
                    "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
                }
            }),
            // Tolerated flat shape without the "function" wrapper.
            serde_json::json!({
                "name": "bash",
                "description": "Run a command",
                "parameters": {"type": "object"}
            }),
            // Nameless entries are dropped.
            serde_json::json!({"type": "function", "function": {"description": "no name"}}),
        ];

        let native = openai_tools_to_native(&tools);
        assert_eq!(native.len(), 2);
        assert_eq!(native[0].name, "read_file");
        assert_eq!(native[0].description, "Read a file");
        assert_eq!(native[0].parameters["properties"]["path"]["type"], "string");
        assert_eq!(native[1].name, "bash");
        assert_eq!(native[1].parameters["type"], "object");
    }

    #[test]
    fn openai_tools_to_native_defaults_missing_fields() {
        let tools = vec![serde_json::json!({"name": "glob"})];
        let native = openai_tools_to_native(&tools);
        assert_eq!(native.len(), 1);
        assert_eq!(native[0].description, "");
        assert_eq!(
            native[0].parameters,
            serde_json::json!({"type": "object", "properties": {}})
        );
    }

    fn tool_call(id: &str, name: &str, arguments: serde_json::Value) -> NativeToolCall {
        NativeToolCall {
            id: id.into(),
            name: name.into(),
            arguments,
        }
    }

    // Decision of 03-12: with the ChatGPT subscription the bar shows the
    // plan's use. In server mode the windows the provider sends reach the TUI
    // through the relay, on a frame of its own.
    #[test]
    fn the_subscription_windows_travel_as_their_own_frame() {
        let mut state = SseState::default();
        let windows = vec![
            blazer_common::usage::UsageWindow {
                label: "5h".to_string(),
                used_percent: 12.0,
                window_minutes: 300,
                resets_at_unix: Some(1_764_000_000),
            },
            blazer_common::usage::UsageWindow {
                label: "sem".to_string(),
                used_percent: 40.0,
                window_minutes: 10080,
                resets_at_unix: None,
            },
        ];
        let frame = match sse_payload_for_event(
            Some(StreamEvent::Usage(windows.clone())),
            &mut state,
        ) {
            SsePayload::Chunk(frame) => frame,
            SsePayload::Terminal(_) => panic!("the windows do not end the answer"),
            SsePayload::Skip => panic!("the windows must reach the client"),
        };
        assert!(frame.starts_with("event: blazer-usage\n"), "{frame}");
        assert!(frame.ends_with("\n\n"), "an SSE frame ends with a blank line: {frame}");
        let data = frame
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .expect("the frame carries its data");
        let read: Vec<blazer_common::usage::UsageWindow> =
            serde_json::from_str(data).expect("the client reads the same shape it writes");
        assert_eq!(read, windows);
    }

    #[test]
    fn sse_stream_with_tool_calls_emits_chunks_and_tool_calls_finish_reason() {
        let mut state = SseState::default();

        // Token chunk — same shape as before native support.
        let chunk = match sse_payload_for_event(
            Some(StreamEvent::Token {
                content: "hi".into(),
            }),
            &mut state,
        ) {
            SsePayload::Chunk(c) => c,
            SsePayload::Terminal(_) => panic!("token must be a plain chunk"),
            SsePayload::Skip => panic!("this event must put something on the wire"),
        };
        assert!(chunk.contains("\"delta\":{\"content\":\"hi\"}"));
        assert!(!state.had_tool_calls);

        // ToolCalls chunk: indexed OpenAI deltas with stringified arguments.
        let chunk = match sse_payload_for_event(
            Some(StreamEvent::ToolCalls(vec![
                tool_call("call_1", "read_file", serde_json::json!({"path": "/a"})),
                tool_call(
                    "call_2",
                    "bash",
                    serde_json::Value::String("not json{".into()),
                ),
            ])),
            &mut state,
        ) {
            SsePayload::Chunk(c) => c,
            SsePayload::Terminal(_) => panic!("tool calls must be a plain chunk"),
            SsePayload::Skip => panic!("this event must put something on the wire"),
        };
        let payload: serde_json::Value =
            serde_json::from_str(chunk.trim_start_matches("data:").trim()).unwrap();
        let deltas = &payload["choices"][0]["delta"]["tool_calls"];
        assert_eq!(deltas[0]["index"], 0);
        assert_eq!(deltas[0]["id"], "call_1");
        assert_eq!(deltas[0]["type"], "function");
        assert_eq!(deltas[0]["function"]["name"], "read_file");
        // Arguments travel as a STRING (OpenAI wire format).
        assert_eq!(deltas[0]["function"]["arguments"], "{\"path\":\"/a\"}");
        assert_eq!(deltas[1]["index"], 1);
        // Raw-string arguments round-trip unescaped.
        assert_eq!(deltas[1]["function"]["arguments"], "not json{");
        assert!(state.had_tool_calls);

        // Terminal chunk: finish_reason flips to tool_calls, usage included.
        let terminal = match sse_payload_for_event(
            Some(StreamEvent::Done {
                tokens_predicted: 7,
                tokens_evaluated: 42,
                duration_ms: 1,
                finish_reason: None,
            }),
            &mut state,
        ) {
            SsePayload::Terminal(c) => c,
            SsePayload::Chunk(_) => panic!("done must be terminal"),
            SsePayload::Skip => panic!("this event must put something on the wire"),
        };
        assert!(terminal.contains("\"finish_reason\":\"tool_calls\""));
        assert!(terminal.contains("\"prompt_tokens\":42"));
        assert!(terminal.ends_with("data: [DONE]\n\n"));
    }

    #[test]
    fn sse_stream_without_tool_calls_ends_on_stop() {
        let mut state = SseState::default();
        text_chunk(&mut state, "hola");
        let terminal = match sse_payload_for_event(
            Some(StreamEvent::Done {
                tokens_predicted: 1,
                tokens_evaluated: 2,
                duration_ms: 0,
                finish_reason: None,
            }),
            &mut state,
        ) {
            SsePayload::Terminal(c) => c,
            SsePayload::Chunk(_) => panic!("done must be terminal"),
            SsePayload::Skip => panic!("this event must put something on the wire"),
        };
        assert!(terminal.contains("\"finish_reason\":\"stop\""));
        // A channel that closes without a `Done` never said how it ended, so
        // the frame says that instead of a bare [DONE].
        match sse_payload_for_event(None, &mut state) {
            SsePayload::Terminal(c) => assert!(c.contains("\"error\""), "{c}"),
            SsePayload::Chunk(_) => panic!("closed stream must be terminal"),
            SsePayload::Skip => panic!("this event must put something on the wire"),
        }
    }

    // ── The native history the TUI hands over, and the provider's own end ───

    fn split_request(json: serde_json::Value) -> (String, Vec<ChatMessage>) {
        let request: OpenAiChatRequest = serde_json::from_value(json).unwrap();
        split_messages(request.messages)
    }

    /// Audio and video a client sends inline reach the provider as the same
    /// parts. The relay used to read only text and images: the recording
    /// vanished without a word and the model answered the instruction next to
    /// it as if nobody had spoken.
    #[tokio::test]
    async fn inline_audio_and_video_reach_the_provider() {
        let (base_url, upstream) = spawn_upstream(UPSTREAM_LENGTH_SSE).await;
        let (system, messages) = split_request(serde_json::json!({
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "escucha"},
                {"type": "input_audio", "input_audio": {"data": "UklGRg==", "format": "wav"}},
                {"type": "video_url", "video_url": {"url": "data:video/mp4;base64,ZnR5cA=="}}
            ]}]
        }));
        let provider = blazer_common::llm::create_provider(blazer_common::llm::ProviderConfig {
            base_url,
            model_name: Some("test-model".into()),
            audio_supported: true,
            video_supported: true,
            ..Default::default()
        });
        let mut rx = stream_with_retry(
            provider,
            ChatInput {
                system,
                messages,
                ..Default::default()
            },
            relay_backstop(StreamLimits::CLOUD),
            CancellationToken::new(),
        )
        .await;
        while rx.recv().await.is_some() {}

        let body: serde_json::Value =
            serde_json::from_str(&upstream.await.expect("upstream task panicked")).unwrap();
        let parts = body["messages"][0]["content"].as_array().expect("parts");
        let part = |kind: &str| {
            parts
                .iter()
                .find(|part| part["type"] == kind)
                .unwrap_or_else(|| panic!("no {kind} in {body}"))
        };
        assert_eq!(part("text")["text"], "escucha");
        assert_eq!(
            part("input_audio")["input_audio"],
            serde_json::json!({"data": "UklGRg==", "format": "wav"})
        );
        assert_eq!(
            part("video_url")["video_url"]["url"],
            "data:video/mp4;base64,ZnR5cA=="
        );
    }

    /// An attachment's path is read from THIS machine's disk, so a video that
    /// is not inline must never become one: the caller would be naming a file
    /// of the server's. The model is told instead.
    #[test]
    fn a_video_that_is_not_inline_never_becomes_a_path() {
        for url in ["/etc/hostname", "file:///etc/hostname", "https://example.com/a.mp4"] {
            let (_, turns) = split_request(serde_json::json!({
                "messages": [{"role": "user", "content": [
                    {"type": "video_url", "video_url": {"url": url}}
                ]}]
            }));
            assert!(turns[0].images.is_empty(), "{url}");
            assert!(turns[0].content.contains("video"), "{url}: {}", turns[0].content);
        }
    }

    /// Other Chat Completions clients spell "no calls" as an explicit null, and
    /// a call's id may be null too. Neither may reject the request.
    #[test]
    fn explicit_nulls_in_tool_fields_do_not_reject_the_request() {
        let (_, turns) = split_request(serde_json::json!({
            "messages": [
                {"role": "user", "content": "hola"},
                {"role": "assistant", "content": "hola", "tool_calls": null, "tool_call_id": null},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": null, "type": "function", "function": {"name": "bash", "arguments": null}}
                ]}
            ]
        }));
        assert_eq!(turns.len(), 3);
        assert!(turns[1].tool_calls.is_none());
        let calls = turns[2].tool_calls.as_ref().expect("the call survives");
        assert_eq!(calls[0].name, "bash");
        assert_eq!(calls[0].arguments, serde_json::json!({}));
    }

    /// A server-mode turn carries the whole native exchange: an assistant that
    /// replied with text and a call, the result answering it, an assistant that
    /// called twice with no text at all, and both results. Every one of those
    /// has to reach the provider, or the call a result answers is not there and
    /// the provider refuses the request.
    #[test]
    fn the_relay_keeps_native_tool_calls_and_their_results() {
        let (system, turns) = split_request(serde_json::json!({
            "messages": [
                {"role": "system", "content": "eres un agente"},
                {"role": "user", "content": "mira /a"},
                {"role": "assistant", "content": "voy", "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "read_file", "arguments": "{\"path\":\"/a\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "AAA"},
                {"role": "assistant", "content": null,
                 "reasoning_content": "dos cosas a la vez",
                 "tool_calls": [
                    {"id": "call_2", "type": "function",
                     "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}},
                    {"id": "call_3", "type": "function",
                     "function": {"name": "glob", "arguments": "{\"pattern\":\"*.rs\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_2", "content": "b.rs"},
                {"role": "tool", "tool_call_id": "call_3", "content": "c.rs"}
            ]
        }));

        assert_eq!(system, "eres un agente");
        assert_eq!(turns.len(), 6, "no message may be dropped: {turns:#?}");
        assert_eq!(turns[0].role, "user");

        // Assistant with text AND a call: both survive.
        assert_eq!(turns[1].role, "assistant");
        assert_eq!(turns[1].content, "voy");
        let calls = turns[1].tool_calls.as_ref().expect("the call must survive");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, serde_json::json!({"path": "/a"}));

        // The result answering it, keyed by the same id.
        assert_eq!(turns[2].role, "tool");
        assert_eq!(turns[2].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(turns[2].content, "AAA");

        // Assistant with NO content: not discarded, and its reasoning still
        // rides on it.
        assert_eq!(turns[3].role, "assistant");
        assert_eq!(turns[3].content, "");
        let calls = turns[3]
            .tool_calls
            .as_ref()
            .expect("a call-only assistant is a real turn");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_2");
        assert_eq!(calls[0].name, "bash");
        assert_eq!(calls[0].arguments, serde_json::json!({"command": "ls"}));
        assert_eq!(calls[1].id, "call_3");
        assert_eq!(calls[1].name, "glob");
        assert_eq!(calls[1].arguments, serde_json::json!({"pattern": "*.rs"}));
        assert_eq!(
            turns[3].reasoning_trace,
            Some(blazer_common::llm::ReasoningTrace::Plain {
                text: "dos cosas a la vez".into()
            })
        );

        assert_eq!(turns[4].tool_call_id.as_deref(), Some("call_2"));
        assert_eq!(turns[4].content, "b.rs");
        assert_eq!(turns[5].tool_call_id.as_deref(), Some("call_3"));
        assert_eq!(turns[5].content, "c.rs");
    }

    // ── End to end: what the TUI sends is what the provider gets ────────────

    /// Upstream SSE fixture: one token, then the provider's own end.
    const UPSTREAM_LENGTH_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n"
    );

    /// A one-shot OpenAI-compatible upstream: answers any probe with a 404 and
    /// the first POST with `sse`, resolving to the body of that POST.
    async fn spawn_upstream(sse: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut captured = String::new();
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 8192];
                let head_end = loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) => break buf.len(),
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                        }
                        Err(_) => break buf.len(),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse().ok())
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + length {
                    match socket.read(&mut chunk).await {
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(_) => break,
                    }
                }
                if !head.starts_with("POST") {
                    socket
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .await
                        .unwrap();
                    let _ = socket.shutdown().await;
                    continue;
                }
                captured =
                    String::from_utf8_lossy(&buf[head_end..(head_end + length).min(buf.len())])
                        .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{sse}"
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                let _ = socket.shutdown().await;
                break;
            }
            captured
        });
        (format!("http://{addr}"), handle)
    }

    /// The whole path of this module, with a real HTTP client in the middle: a
    /// server-mode request with native tool calls becomes the provider's
    /// request (calls attached, results answering them), and the provider's
    /// own `length` comes back out to the client.
    #[tokio::test]
    async fn a_native_turn_reaches_the_provider_whole_and_its_length_comes_back() {
        let (base_url, upstream) = spawn_upstream(UPSTREAM_LENGTH_SSE).await;
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [
                {"role": "user", "content": "mira /a"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "read_file", "arguments": "{\"path\":\"/a\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "AAA"}
            ],
            "tools": [{"type": "function", "function": {
                "name": "read_file", "description": "Read a file",
                "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
            }}]
        }))
        .unwrap();
        let (system, messages) = split_messages(request.messages);
        let input = ChatInput {
            system,
            messages,
            tools: request.tools.as_deref().map(openai_tools_to_native),
            ..Default::default()
        };

        let provider: Arc<dyn blazer_common::llm::LlmProvider> =
            blazer_common::llm::create_provider(blazer_common::llm::ProviderConfig {
                base_url,
                model_name: Some("test-model".into()),
                ..Default::default()
            });
        let mut rx = stream_with_retry(
            provider,
            input,
            relay_backstop(StreamLimits::CLOUD),
            CancellationToken::new(),
        )
        .await;

        let mut terminal = String::new();
        let mut state = SseState::default();
        while let Some(event) = rx.recv().await {
            match sse_payload_for_event(Some(event), &mut state) {
                SsePayload::Chunk(_) | SsePayload::Skip => {}
                SsePayload::Terminal(frame) => {
                    terminal = frame;
                    break;
                }
            }
        }

        // What the provider received.
        let body: serde_json::Value =
            serde_json::from_str(&upstream.await.expect("upstream task panicked")).unwrap();
        let sent = body["messages"].as_array().expect("messages array");
        assert_eq!(sent.len(), 3, "user + assistant + tool: {body}");
        assert_eq!(sent[1]["role"], "assistant");
        assert_eq!(sent[1]["tool_calls"][0]["id"], "call_1");
        assert_eq!(sent[1]["tool_calls"][0]["function"]["name"], "read_file");
        assert_eq!(
            sent[1]["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"/a\"}"
        );
        assert_eq!(sent[2]["role"], "tool");
        assert_eq!(sent[2]["tool_call_id"], "call_1");
        assert_eq!(sent[2]["content"], "AAA");
        assert_eq!(body["tools"][0]["function"]["name"], "read_file");

        // What came back: the provider's word, not the relay's guess.
        assert!(
            terminal.contains("\"finish_reason\":\"length\""),
            "the provider said length and the client must hear it: {terminal}"
        );
    }

    // ── The reasoning a relayed turn must not lose between two tool calls ───

    /// What the relay answers a server-mode turn with after it reasoned and
    /// called a tool: the item on its own frame, then the call.
    const RELAY_ANSWER_WITH_AN_ITEM: &str = concat!(
        "event: blazer-reasoning\ndata: [{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"**Planning**\"}],\"encrypted_content\":\"sealed-blob\"}]\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"/a\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );

    /// A whole Responses answer: one text delta and the provider's end.
    const RESPONSES_ONE_TEXT_DELTA: &str = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );

    /// The client a TUI in server mode builds
    /// (`server_relay_provider_config`): OpenAI-compatible, pointed at a relay,
    /// which is what allows Blazer's own fields on the wire.
    fn relay_client(base_url: String) -> blazer_common::llm::OpenAiCompatClient {
        let mut config = blazer_common::llm::ProviderConfig {
            base_url,
            model_name: Some("test-model".into()),
            ..Default::default()
        };
        config.blazer_relay = true;
        blazer_common::llm::OpenAiCompatClient::new(config)
    }

    /// The whole round trip of the reasoning, in one test, because the ORDER is
    /// the contract: an item that arrives out of place is refused upstream, so
    /// what has to be true is not that the item is there but where.
    ///
    /// 1. the relay-compatible client reads the frame and stores the item as
    ///    the turn's trace;
    /// 2. the next call hands it back in Blazer's own body field, tied to the
    ///    call it produced;
    /// 3. the relay turns that into the native item of the message it belongs
    ///    to, and `build_input` replays it exactly before that call.
    #[tokio::test]
    async fn a_relayed_turns_reasoning_comes_back_before_its_call() {
        let (relay_base, _first) = spawn_upstream(RELAY_ANSWER_WITH_AN_ITEM).await;
        let client = relay_client(relay_base);
        let asking = ChatInput {
            messages: vec![ChatMessage::text("user", "mira /a")],
            ..Default::default()
        };
        let mut rx = client.stream_completion(asking, CancellationToken::new());
        let mut trace = None;
        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::Reasoning(found) => trace = Some(found),
                StreamEvent::Done { .. } | StreamEvent::Error { .. } => break,
                _ => {}
            }
        }
        let trace = trace.unwrap_or_else(|| panic!("the item must reach the turn as a trace"));

        // 2. The next call of the same turn, through the same kind of client.
        let (relay_base, second) = spawn_upstream(UPSTREAM_LENGTH_SSE).await;
        let client = relay_client(relay_base);
        let mut assistant = ChatMessage::assistant_tool_calls(
            "",
            vec![NativeToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "/a"}),
            }],
        );
        assistant.reasoning_trace = Some(trace);
        let asking = ChatInput {
            messages: vec![
                ChatMessage::text("user", "mira /a"),
                assistant,
                ChatMessage::tool_result("call_1", "AAA"),
            ],
            ..Default::default()
        };
        let mut rx = client.stream_completion(asking, CancellationToken::new());
        while rx.recv().await.is_some() {}
        let body: serde_json::Value =
            serde_json::from_str(&second.await.expect("the fake relay captured the call")).unwrap();
        assert_eq!(
            body["blazer_reasoning_items"]["call_1"][0]["encrypted_content"], "sealed-blob",
            "the item has to travel back, tied to its call: {body}"
        );

        // 3. What the relay then asks the real provider for.
        let request: OpenAiChatRequest =
            serde_json::from_value(body).expect("the request the relay receives parses");
        let groups = request.blazer_reasoning_items.clone();
        let (system, mut messages) = split_messages(request.messages);
        attach_native_reasoning(&mut messages, groups);

        let (upstream_base, upstream) = spawn_upstream(RESPONSES_ONE_TEXT_DELTA).await;
        let provider = blazer_common::llm::create_provider(blazer_common::llm::ProviderConfig {
            provider: blazer_common::llm::ProviderKind::OpenAiResponses,
            base_url: upstream_base,
            model_name: Some("gpt-6.2-sol".into()),
            ..Default::default()
        });
        let mut rx = provider.stream_completion(
            ChatInput {
                system,
                messages,
                ..Default::default()
            },
            CancellationToken::new(),
        );
        while rx.recv().await.is_some() {}
        let sent: serde_json::Value =
            serde_json::from_str(&upstream.await.expect("the fake provider captured the call"))
                .unwrap();
        let items = sent["input"].as_array().expect("input is a list");

        // The COMPLETE sequence, because the provider checks the order.
        let expected = serde_json::json!([
            {"role": "user", "content": [{"type": "input_text", "text": "mira /a"}]},
            {"type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "**Planning**"}], "encrypted_content": "sealed-blob"},
            {"type": "function_call", "call_id": "call_1", "name": "read_file", "arguments": "{\"path\":\"/a\"}"},
            {"type": "function_call_output", "call_id": "call_1", "output": "AAA"},
        ]);
        assert_eq!(
            serde_json::Value::Array(items.clone()),
            expected,
            "the reasoning goes back where it came from: {sent}"
        );
        // And once: an item replayed twice is a rejected request.
        assert_eq!(
            items
                .iter()
                .filter(|item| item["type"] == "reasoning")
                .count(),
            1,
            "{sent}"
        );
        // Blazer's own field is a means of transport, not a provider parameter:
        // what it carried is now the item above, in the provider's own shape.
        assert!(
            sent.get("blazer_reasoning_items").is_none(),
            "the relayed key must not travel upstream: {sent}"
        );
    }

    /// The intake guard: an item the provider could not verify is not an item.
    /// A third-party Chat Completions client can put anything under this key,
    /// and a blob-less shell in `input` is a refused request.
    #[test]
    fn a_group_without_a_sealed_item_is_not_a_trace() {
        let mut turns = vec![
            ChatMessage::text("user", "mira /a"),
            ChatMessage::assistant_tool_calls(
                "",
                vec![NativeToolCall {
                    id: "call_1".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({"path": "/a"}),
                }],
            ),
        ];
        let mut groups = HashMap::new();
        groups.insert(
            "call_1".to_string(),
            vec![serde_json::json!({"type": "reasoning", "id": "rs_1", "summary": []})],
        );
        attach_native_reasoning(&mut turns, Some(groups));
        assert_eq!(
            turns[1].reasoning_trace, None,
            "a shell is not something to replay"
        );

        // And a group whose call is not in the history is dropped rather than
        // attached to whatever came last: the provider pairs them by position.
        let mut orphan = HashMap::new();
        orphan.insert(
            "call_9".to_string(),
            vec![serde_json::json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "x"})],
        );
        attach_native_reasoning(&mut turns, Some(orphan));
        assert_eq!(turns[1].reasoning_trace, None, "no call, no place to go");
    }

    /// Arguments are a JSON *string* on this wire, and the model is free to
    /// emit something that is not JSON. Nothing is dropped: the raw text is
    /// kept, exactly as the way back stringifies it.
    #[test]
    fn arguments_that_are_not_json_survive_as_raw_text() {
        let (_, turns) = split_request(serde_json::json!({
            "messages": [
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "bash", "arguments": "not json{"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "?"}
            ]
        }));

        let calls = turns[0].tool_calls.as_ref().expect("the call survives");
        assert_eq!(
            calls[0].arguments,
            serde_json::Value::String("not json{".into())
        );
        // And the way back out leaves it unescaped, as it arrived.
        let wire = native_call_to_openai_tool_call(&calls[0]);
        assert_eq!(wire["function"]["arguments"], "not json{");
    }

    /// `finish_reason` is the provider's word, not the relay's guess. The TUI
    /// reads it to decide what to do with a truncated answer (`length`), and
    /// nothing on this wire ever said it.
    #[test]
    fn the_provider_finish_reason_reaches_the_terminal_chunk() {
        let terminal_for = |provider: Option<String>, calls: bool| {
            let mut state = SseState::default();
            state.had_tool_calls = calls;
            // Something was answered: this test is about the ending, not about
            // an empty call (which now says so instead of a `stop`).
            state.answer_emitted = true;
            let SsePayload::Terminal(frame) = sse_payload_for_event(
                Some(StreamEvent::Done {
                    tokens_predicted: 1,
                    tokens_evaluated: 2,
                    duration_ms: 0,
                    finish_reason: provider,
                }),
                &mut state,
            ) else {
                panic!("done must be terminal");
            };
            first_frame(&frame)["choices"][0]["finish_reason"]
                .as_str()
                .unwrap()
                .to_string()
        };

        let reason = |text: &str| Some(text.to_string());
        assert_eq!(terminal_for(reason("length"), false), "length");
        assert_eq!(terminal_for(reason("length"), true), "length");
        assert_eq!(terminal_for(None, false), "stop");
        assert_eq!(terminal_for(None, true), "tool_calls");
        // A provider that said "stop" while emitting calls is the one case
        // where the relay's knowledge wins: the TUI decides by this value.
        assert_eq!(terminal_for(reason("stop"), true), "tool_calls");
        assert_eq!(terminal_for(reason("stop"), false), "stop");
    }

    #[tokio::test]
    async fn the_provider_finish_reason_reaches_the_aggregated_completion() {
        let body_for = |provider: Option<String>, tool_calls: bool| async move {
            let (tx, rx) = mpsc::channel(8);
            if tool_calls {
                tx.send(StreamEvent::ToolCalls(vec![tool_call(
                    "call_1",
                    "read_file",
                    serde_json::json!({"path": "/a"}),
                )]))
                .await
                .unwrap();
            } else {
                // Something was answered; an empty body says so on its own.
                tx.send(StreamEvent::Token {
                    content: "hola".into(),
                })
                .await
                .unwrap();
            }
            tx.send(StreamEvent::Done {
                tokens_predicted: 1,
                tokens_evaluated: 2,
                duration_ms: 0,
                finish_reason: provider,
            })
            .await
            .unwrap();
            drop(tx);

            let response = aggregate_completion(rx).await;
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            body["choices"][0]["finish_reason"]
                .as_str()
                .unwrap()
                .to_string()
        };

        assert_eq!(body_for(Some("length".to_string()), false).await, "length");
        assert_eq!(body_for(None, false).await, "stop");
        assert_eq!(body_for(None, true).await, "tool_calls");
        assert_eq!(body_for(Some("stop".to_string()), true).await, "tool_calls");
    }

    fn first_frame(terminal: &str) -> serde_json::Value {
        let data = terminal
            .split("\n\n")
            .next()
            .expect("a terminal frame has at least one line")
            .trim_start_matches("data:");
        serde_json::from_str(data).unwrap_or_else(|error| {
            panic!("terminal frame is not JSON ({error}): {terminal}");
        })
    }

    #[test]
    fn the_cache_split_reaches_the_terminal_chunk_on_this_wire() {
        // The split is remembered, not repeated: it does not get a frame of
        // its own, it rides the terminal chunk's `usage` — which is where the
        // client on the other side of this wire reads it from (llm.rs,
        // `openai_compat_usage_counts`).
        let mut state = SseState::default();
        let SsePayload::Skip = sse_payload_for_event(
            Some(StreamEvent::CacheUsage {
                read: Some(26_816),
                written: Some(512),
            }),
            &mut state,
        ) else {
            panic!("the split must not invent a frame of its own");
        };
        text_chunk(&mut state, "hola");
        let SsePayload::Terminal(terminal) = sse_payload_for_event(
            Some(StreamEvent::Done {
                tokens_predicted: 200,
                tokens_evaluated: 27_391,
                duration_ms: 1,
                finish_reason: None,
            }),
            &mut state,
        ) else {
            panic!("done must be terminal");
        };
        let payload = first_frame(&terminal);
        assert_eq!(payload["usage"]["prompt_tokens"], 27_391);
        let details = &payload["usage"]["prompt_tokens_details"];
        assert_eq!(details["cached_tokens"], 26_816);
        assert_eq!(details["created_cache_tokens"], 512);
    }

    #[test]
    fn a_stream_that_never_reports_a_cache_split_stays_silent_about_it() {
        // Absent is not zero. If silence were rendered as a cached count of
        // 0, the client would bill a fully fresh prompt and print the result
        // as exact — a confident wrong number instead of an honest bound.
        let mut state = SseState::default();
        let SsePayload::Terminal(terminal) = sse_payload_for_event(
            Some(StreamEvent::Done {
                tokens_predicted: 1,
                tokens_evaluated: 2,
                duration_ms: 0,
                finish_reason: None,
            }),
            &mut state,
        ) else {
            panic!("done must be terminal");
        };
        let payload = first_frame(&terminal);
        assert!(
            payload["usage"].get("prompt_tokens_details").is_none(),
            "{payload}"
        );
    }

    #[tokio::test]
    async fn the_cache_split_reaches_the_aggregated_usage_too() {
        // `stream: false` answers with one JSON body instead of frames; a
        // client that asked for no stream must not be billed differently.
        let (tx, rx) = mpsc::channel(8);
        tx.send(StreamEvent::Token {
            content: "hola".into(),
        })
        .await
        .unwrap();
        tx.send(StreamEvent::CacheUsage {
            read: Some(26_816),
            written: None,
        })
        .await
        .unwrap();
        tx.send(StreamEvent::Done {
            tokens_predicted: 200,
            tokens_evaluated: 27_391,
            duration_ms: 1,
            finish_reason: None,
        })
        .await
        .unwrap();
        drop(tx);

        let response = aggregate_completion(rx).await;
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["usage"]["prompt_tokens"], 27_391);
        let details = &body["usage"]["prompt_tokens_details"];
        assert_eq!(details["cached_tokens"], 26_816);
        // No write was reported: absent, not zero.
        assert!(details.get("created_cache_tokens").is_none(), "{details}");
    }

    #[test]
    fn reasoning_reaches_the_client_by_exactly_one_route() {
        // The reasoning is ALREADY on its way to the client: the upstream
        // Chat Completions client wraps it in `<think>` tokens (llm.rs, where
        // `plain_reasoning` accumulates and `reasoning_open` opens the tag at
        // the same time), and the relay forwards those as `delta.content`.
        //
        // Emitting `delta.reasoning_content` as well sends it twice. A client
        // of this relay — the TUI in server mode — reads `reasoning_content`
        // with that same OpenAI-compatible client, which wraps it in `<think>`
        // again, so the user sees the thinking rendered twice, once nested.
        //
        // So the trace stays off this wire. It is not lost; it is already
        // inline. This test asserts the ONE route, which is what the previous
        // version of it missed by checking the new delta in isolation.
        let mut state = SseState::default();
        assert!(
            matches!(
                sse_payload_for_event(
                    Some(StreamEvent::Reasoning(
                        blazer_common::llm::ReasoningTrace::Plain {
                            text: "check the cache first".into(),
                        }
                    )),
                    &mut state,
                ),
                SsePayload::Skip
            ),
            "plain reasoning already travels inline as <think> content; a \
             reasoning_content delta would be the second copy"
        );
    }

    /// An encrypted reasoning item has no Chat Completions field and cannot be
    /// written as text: flattening a sealed blob into prose is what destroys
    /// it. It rides a frame of its own — the same instrument as `blazer-usage`
    /// — so the client can keep it and hand it back on the next call. Without
    /// it a server-mode turn forgets everything it thought between two tool
    /// calls, which is the quality hole this frame closes.
    #[test]
    fn an_encrypted_reasoning_item_travels_on_a_frame_of_its_own() {
        let item = serde_json::json!({
            "type": "reasoning",
            "id": "rs_1",
            "summary": [{"type": "summary_text", "text": "**Planning**"}],
            "encrypted_content": "sealed-blob",
        });
        let mut state = SseState::default();
        let SsePayload::Chunk(frame) = sse_payload_for_event(
            Some(StreamEvent::Reasoning(
                blazer_common::llm::ReasoningTrace::Encrypted {
                    items: vec![item.clone()],
                },
            )),
            &mut state,
        ) else {
            panic!("an encrypted item has a route of its own");
        };

        assert!(
            frame.starts_with("event: blazer-reasoning\ndata: "),
            "the client needs an event it can recognise: {frame}"
        );
        let data = frame
            .trim_start_matches("event: blazer-reasoning\ndata: ")
            .trim_end_matches("\n\n");
        let sent: Vec<serde_json::Value> = serde_json::from_str(data)
            .unwrap_or_else(|e| panic!("the frame is JSON ({e}): {frame}"));
        assert_eq!(
            sent,
            vec![item],
            "the item must arrive exactly as the provider emitted it: {frame}"
        );

        // A blob-less item is the shell of one, not one: the provider would
        // refuse it and the client would store something unreplayable.
        assert!(
            matches!(
                sse_payload_for_event(
                    Some(StreamEvent::Reasoning(
                        blazer_common::llm::ReasoningTrace::Encrypted {
                            items: vec![serde_json::json!({
                                "type": "reasoning",
                                "id": "rs_2",
                                "summary": [],
                            })],
                        }
                    )),
                    &mut SseState::default(),
                ),
                SsePayload::Skip
            ),
            "only a sealed item is worth a frame"
        );
    }

    #[test]
    fn non_plain_reasoning_stays_off_the_relay_wire() {
        // Signed Anthropic blocks cannot be expressed as Chat Completions text
        // — flattening them is how the signature gets dropped. They stay
        // silent here. (An encrypted Responses item is a different case: it
        // has a frame of its own, see above.)
        let mut state = SseState::default();
        match sse_payload_for_event(
            Some(StreamEvent::Reasoning(
                blazer_common::llm::ReasoningTrace::Signed { blocks: Vec::new() },
            )),
            &mut state,
        ) {
            SsePayload::Skip => {}
            SsePayload::Chunk(c) => {
                panic!("non-plain reasoning must stay silent, got a chunk: {c}")
            }
            SsePayload::Terminal(c) => {
                panic!("non-plain reasoning must stay silent, got a terminal: {c}")
            }
        }
    }

    /// The whole server-mode display path, against a fake subscription
    /// provider: what the upstream calls a reasoning SUMMARY has to reach the
    /// client as `delta.content`, wrapped in the tags that client renders as a
    /// thinking block, exactly once.
    ///
    /// This is where 3-12's "no se ve nada del razonamiento" was NOT lost — the
    /// relay does forward it. The loss was one hop earlier, in the TUI, which
    /// did not send the effort (`relay_turn_provider_config`,
    /// `blazer-client/src/tui/app_llm_config.rs`). The test is here so the next
    /// person can tell the two halves apart: this one keeps the relay honest,
    /// and it fails loudly if anyone "improves" the trace into a
    /// `reasoning_content` delta, which would render the thinking twice.
    #[tokio::test]
    async fn a_provider_summary_reaches_the_client_inline_and_once() {
        // Frames copied from the shape a real capture has against
        // `chatgpt.com/backend-api/codex/responses`: one `…summary_part.added`
        // per part, one `…summary_text.delta` per part, then the answer.
        const SSE: &str = concat!(
            "data: {\"type\":\"response.reasoning_summary_part.added\",\"summary_index\":0,\"part\":{\"type\":\"summary_text\",\"text\":\"\"}}\n\n",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"**Planning the parse**\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Voy a leerlo.\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
        );
        let (base, request) = spawn_responses_server(SSE).await;
        let provider = blazer_common::llm::create_provider(blazer_common::llm::ProviderConfig {
            provider: blazer_common::llm::ProviderKind::OpenAiResponses,
            base_url: base,
            model_name: Some("gpt-6.2-sol".into()),
            ..Default::default()
        });
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hola")],
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };

        let mut rx = provider.stream_completion(input, CancellationToken::new());
        let mut frames = String::new();
        let mut state = SseState::default();
        while let Some(event) = rx.recv().await {
            match sse_payload_for_event(Some(event), &mut state) {
                SsePayload::Chunk(chunk) => frames.push_str(&chunk),
                SsePayload::Terminal(chunk) => {
                    frames.push_str(&chunk);
                    break;
                }
                SsePayload::Skip => {}
            }
        }

        // The asking side is the start of the chain: without `summary: "auto"`
        // the provider sends no summary at all, and nothing downstream can put
        // one on screen.
        let sent: serde_json::Value = serde_json::from_str(&request.await.unwrap()).unwrap();
        assert_eq!(sent["reasoning"]["summary"], "auto", "{sent}");
        assert_eq!(sent["reasoning"]["effort"], "high", "{sent}");

        // The visible side: the summary rides `delta.content`, inside the tags
        // the client's thinking parser reads, before the answer begins. Those
        // tags are assembled from pieces so this file does not spell the
        // sequence out as one literal.
        let open_tag = format!("content\":\"{}", ["<", "think", ">"].concat());
        let opened = frames
            .find(&open_tag)
            .unwrap_or_else(|| panic!("the summary must open a thinking block: {frames}"));
        let summary = frames
            .find(r#"content":"**Planning the parse**""#)
            .unwrap_or_else(|| panic!("the summary must ride delta.content: {frames}"));
        let answered = frames
            .find("Voy a leerlo.")
            .unwrap_or_else(|| panic!("the answer must still arrive: {frames}"));
        assert!(
            opened < summary && summary < answered,
            "thinking, then the summary, then the answer: {frames}"
        );
        assert_eq!(
            frames.matches("**Planning the parse**").count(),
            1,
            "the summary must appear exactly once: {frames}"
        );
        assert!(
            !frames.contains("reasoning_content"),
            "the inline copy is the only route: {frames}"
        );
    }

    /// Drain a provider stream into the bytes the relay puts on the wire.
    async fn relay_frames(mut rx: mpsc::Receiver<StreamEvent>) -> String {
        let mut frames = String::new();
        let mut state = SseState::default();
        while let Some(event) = rx.recv().await {
            match sse_payload_for_event(Some(event), &mut state) {
                SsePayload::Chunk(chunk) => frames.push_str(&chunk),
                SsePayload::Terminal(chunk) => {
                    frames.push_str(&chunk);
                    break;
                }
                SsePayload::Skip => {}
            }
        }
        frames
    }

    /// The frame reached from a REAL provider: what ChatGPT calls a reasoning
    /// item (summary for the person, sealed blob for the next call) comes out
    /// of the subscription client and has to reach the client whole.
    ///
    /// The summary keeps its single inline copy; the blob goes on its own
    /// frame. One route per reader: a person reads the thinking block, the
    /// next request reads the item.
    #[tokio::test]
    async fn a_provider_encrypted_item_reaches_the_client_on_its_own_frame() {
        const SSE: &str = concat!(
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"**Planning**\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"**Planning**\"}],\"encrypted_content\":\"sealed-blob\"},\"output_index\":0}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Voy a leerlo.\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
        );
        let (base, request) = spawn_responses_server(SSE).await;
        let provider = blazer_common::llm::create_provider(blazer_common::llm::ProviderConfig {
            provider: blazer_common::llm::ProviderKind::OpenAiResponses,
            base_url: base,
            model_name: Some("gpt-6.2-sol".into()),
            ..Default::default()
        });
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hola")],
            ..Default::default()
        };
        let frames =
            relay_frames(provider.stream_completion(input, CancellationToken::new())).await;
        let _ = request.await;

        let data = frames
            .split("event: blazer-reasoning\ndata: ")
            .nth(1)
            .and_then(|rest| rest.split("\n\n").next())
            .unwrap_or_else(|| panic!("the item must ride its own frame: {frames}"));
        let sent: Vec<serde_json::Value> = serde_json::from_str(data).expect("the frame is JSON");
        assert_eq!(sent.len(), 1, "{frames}");
        assert_eq!(sent[0]["id"], "rs_1");
        assert_eq!(sent[0]["encrypted_content"], "sealed-blob");
        assert_eq!(
            frames.matches("event: blazer-reasoning").count(),
            1,
            "one frame per response: {frames}"
        );
        // And the text route is untouched: the summary is painted once, as
        // before, and the answer still arrives.
        assert_eq!(
            frames.matches("\"content\":\"**Planning**\"").count(),
            1,
            "the summary must not be painted twice: {frames}"
        );
        assert!(frames.contains("Voy a leerlo."), "{frames}");
    }

    /// A fake Responses upstream on a loopback socket: it answers the one
    /// request with `sse` and hands the request body back, so a test can read
    /// what the client asked for as well as what came out.
    async fn spawn_responses_server(sse: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                if read == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..read]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let len = text
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length: ")
                                .or_else(|| line.strip_prefix("Content-Length: "))
                        })
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if text.len() >= head_end + 4 + len {
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                            sse.len(),
                            sse
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                        let _ = socket.flush().await;
                        return text[head_end + 4..].to_string();
                    }
                }
            }
            String::new()
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn relay_lifts_reasoning_content_from_incoming_assistant_messages() {
        // A client that preserved a prior turn's reasoning sends it back as
        // `reasoning_content`; the relay hands it upstream on that same
        // message, as a Plain trace, and never touches the text.
        let (system, turns) = split_messages(vec![
            OpenAiChatMessage {
                role: "user".into(),
                content: Some(OpenAiContent::Text("hi".into())),
                reasoning_content: None,
                tool_calls: None,
                tool_call_id: None,
            },
            OpenAiChatMessage {
                role: "assistant".into(),
                content: Some(OpenAiContent::Text("hello".into())),
                reasoning_content: Some("the plan is to check the cache".into()),
                tool_calls: None,
                tool_call_id: None,
            },
        ]);
        assert_eq!(system, "");
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[1].reasoning_trace,
            Some(blazer_common::llm::ReasoningTrace::Plain {
                text: "the plan is to check the cache".into()
            })
        );
        assert_eq!(turns[1].content, "hello");
    }

    #[test]
    fn relay_without_reasoning_content_builds_untraced_messages() {
        let (_, turns) = split_messages(vec![OpenAiChatMessage {
            role: "assistant".into(),
            content: Some(OpenAiContent::Text("hello".into())),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
        }]);
        assert_eq!(turns.len(), 1);
        assert!(turns[0].reasoning_trace.is_none());
    }

    #[test]
    fn relay_request_parses_sampling_overrides() {
        // Fields the relay used to drop now deserialize into the request…
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hi"}],
            "temperature": 0.7,
            "top_p": 0.9,
            "top_k": 40,
            "presence_penalty": 0.5,
            "min_p": 0.05,
            "max_tokens": 512,
            "chat_template_kwargs": {"enable_thinking": false}
        }))
        .unwrap();
        assert_eq!(request.temperature, Some(0.7));
        assert_eq!(request.top_p, Some(0.9));
        assert_eq!(request.top_k, Some(40));
        assert_eq!(request.presence_penalty, Some(0.5));
        assert_eq!(request.min_p, Some(0.05));
        assert_eq!(request.max_tokens, Some(512));
        assert_eq!(
            request.chat_template_kwargs,
            Some(serde_json::json!({"enable_thinking": false}))
        );

        // …and stay absent (not zeroed) when the client omits them.
        let bare: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
        assert_eq!(bare.temperature, None);
        assert_eq!(bare.max_tokens, None);
        assert_eq!(bare.chat_template_kwargs, None);
    }

    /// `reasoning_effort` arrives as an unrecognised key like any other, and
    /// used to travel only in the opaque `extra_body` — which the provider
    /// layer treats as managed and refuses to pass through. So a caller asking
    /// a reasoning model for `max` got whatever the model defaults to, with
    /// nothing anywhere saying the request had been ignored.
    #[test]
    fn relay_request_forwards_effort_as_a_typed_field() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hard problem"}],
            "reasoning_effort": "max"
        }))
        .unwrap();
        assert_eq!(request.extra["reasoning_effort"], serde_json::json!("max"));

        assert_eq!(
            effort_from_request_extra(&request.extra).as_deref(),
            Some("max")
        );
    }

    /// A blank effort is not an effort: it must not become an empty string on
    /// the wire.
    #[test]
    fn a_blank_effort_is_not_forwarded() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hi"}],
            "reasoning_effort": "  "
        }))
        .unwrap();
        assert_eq!(effort_from_request_extra(&request.extra), None);
    }

    #[test]
    fn apply_request_options_fills_only_supported_unset_fields() {
        let mut input = ChatInput::default();
        let opts = serde_json::json!({
            "temperature": 0.3,
            "top_p": 0.8,
            "top_k": 20,
            "presence_penalty": 0.1,
            "min_p": 0.02,
            "max_tokens": 256,
            "chat_template_kwargs": {"enable_thinking": true},
            // Unsupported keys are dropped, not carried anywhere.
            "reasoning": {"effort": "high"},
            "someVendorExtra": true
        });
        let opts = opts.as_object().unwrap().clone();
        apply_request_options_to_chat_input(&mut input, &opts);

        assert_eq!(input.temperature, Some(0.3));
        assert_eq!(input.top_p, Some(0.8));
        assert_eq!(input.top_k, Some(20));
        assert_eq!(input.presence_penalty, Some(0.1));
        assert_eq!(input.min_p, Some(0.02));
        assert_eq!(input.max_tokens, Some(256));
        assert_eq!(
            input.chat_template_kwargs,
            Some(serde_json::json!({"enable_thinking": true}))
        );
    }

    #[test]
    fn apply_request_options_never_overrides_explicit_request_params() {
        // Last-wins chain: the TOML layer fills gaps, the request (TUI, last
        // writer) keeps what it set.
        let mut input = ChatInput {
            temperature: Some(0.9),
            max_tokens: Some(64),
            ..Default::default()
        };
        let opts = serde_json::json!({
            "temperature": 0.3,
            "max_tokens": 256,
            "top_p": 0.8
        });
        let opts = opts.as_object().unwrap().clone();
        apply_request_options_to_chat_input(&mut input, &opts);

        assert_eq!(input.temperature, Some(0.9)); // request wins over TOML
        assert_eq!(input.max_tokens, Some(64)); // request wins over TOML
        assert_eq!(input.top_p, Some(0.8)); // TOML fills the gap
    }

    #[test]
    fn relay_request_flatten_captures_only_undeclared_keys() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hi"}],
            "stream": false,
            "tools": [],
            "temperature": 0.7,
            "chat_template_kwargs": {"enable_thinking": false},
            // Undeclared → raw passthrough:
            "seed": 42,
            "frequency_penalty": 0.1,
            "vendor": {"nested": true}
        }))
        .unwrap();

        // Declared keys keep their typed path and are NOT in extra.
        assert_eq!(request.temperature, Some(0.7));
        assert_eq!(request.stream, Some(false));
        for declared in [
            "messages",
            "model",
            "tools",
            "tool_choice",
            "stream",
            "temperature",
            "top_p",
            "top_k",
            "presence_penalty",
            "min_p",
            "max_tokens",
            "chat_template_kwargs",
        ] {
            assert!(
                !request.extra.contains_key(declared),
                "'{declared}' must not leak into extra"
            );
        }
        assert_eq!(request.extra.get("seed"), Some(&serde_json::json!(42)));
        assert_eq!(
            request.extra.get("frequency_penalty"),
            Some(&serde_json::json!(0.1))
        );
        assert_eq!(
            request.extra.get("vendor"),
            Some(&serde_json::json!({"nested": true}))
        );
    }

    /// The whole path of the two Blazer fields: they arrive typed, they reach
    /// the slot scheduler as a session and a call kind, and they do NOT travel
    /// upstream. If they fell into `extra` the provider would receive
    /// `blazer_session_id` as an unknown parameter.
    #[test]
    fn the_blazer_slot_fields_never_become_part_of_the_upstream_body() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hola"}],
            "provider_id": "local",
            "blazer_session_id": "sess-42",
            "blazer_call_kind": "aux",
        }))
        .expect("a Blazer client's request parses");
        assert_eq!(
            request.blazer_session_id.as_deref(),
            Some("sess-42"),
            "the session id is typed, so it never falls into `extra`"
        );
        for key in ["blazer_session_id", "blazer_call_kind"] {
            assert!(
                !request.extra.contains_key(key),
                "'{key}' must never reach the provider's body: {:?}",
                request.extra
            );
        }

        let (session, kind) = blazer_slot_fields(&request);
        assert_eq!(session.as_deref(), Some("sess-42"));
        assert_eq!(kind, CallKind::Aux);
    }

    /// The parent a sub-agent names is Blazer's field too: typed, so it never
    /// falls into `extra` and never reaches the provider.
    #[test]
    fn the_parent_session_is_a_typed_blazer_field_and_not_an_upstream_key() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hola"}],
            "provider_id": "local",
            "blazer_session_id": "sub-1",
            "blazer_session_parent": "parent-1",
        }))
        .expect("a Blazer client's request parses");
        assert_eq!(
            request.blazer_session_parent.as_deref(),
            Some("parent-1"),
            "typed, so the provider never sees it"
        );
        assert!(
            !request.extra.contains_key("blazer_session_parent"),
            "the parent must not travel upstream: {:?}",
            request.extra
        );
        // ...but it must reach the provider's cache key, or a relayed child
        // looks like a brand-new conversation and re-reads the whole prefix.
        assert_eq!(parent_session(&request).as_deref(), Some("parent-1"));
    }

    /// A request from anything that is not Blazer's own client carries no
    /// parent, and that is not an error.
    #[test]
    fn a_request_without_a_parent_is_a_top_level_conversation() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hola"}],
        }))
        .expect("parses");
        assert_eq!(request.blazer_session_parent, None);
    }

    /// A request from anything that is not Blazer's own client: no session, and
    /// treated as a conversation — never demoted to the aux slot, where its
    /// cache would be thrown away.
    #[test]
    fn a_request_without_blazer_fields_is_a_conversation() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hola"}],
        }))
        .expect("a plain OpenAI request parses");
        let (session, kind) = blazer_slot_fields(&request);
        assert_eq!(session, None);
        assert_eq!(kind, CallKind::Session);
    }

    /// A blank session and an unknown kind degrade rather than error: an older
    /// or buggier caller must still get its answer.
    #[test]
    fn blank_blazer_slot_fields_degrade_quietly() {
        let request: OpenAiChatRequest = serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hola"}],
            "blazer_session_id": "   ",
            "blazer_call_kind": "something-else",
        }))
        .unwrap();
        let (session, kind) = blazer_slot_fields(&request);
        assert_eq!(session, None);
        assert_eq!(kind, CallKind::Session);
    }

    /// A provider with no agent slots and no aux slot reserves nothing, so its
    /// requests must stay exactly what they were: the wiring that builds the
    /// wrapper answers "nothing to pin" in that case.
    #[test]
    fn a_provider_without_slots_reserves_nothing() {
        let bare = crate::slots::SlotConfig::new(Vec::new(), None);
        assert!(bare.is_empty(), "an unconfigured provider pins nothing");
        let declared = crate::slots::SlotConfig::new(vec![0, 1], Some(2));
        assert!(!declared.is_empty());
    }

    /// The scheduler the relay uses is the MANAGER's, so a conversation's next
    /// turn meets the same bookkeeping. A scheduler built inside this function
    /// would be brand new on every request and remember nothing.
    #[tokio::test]
    async fn the_relay_asks_the_manager_for_one_scheduler_per_provider() {
        use std::sync::Mutex;
        static ENV: Mutex<()> = Mutex::new(());
        let _guard = ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let providers_path = std::env::temp_dir().join(format!(
            "blazer-relay-slots-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let previous = std::env::var("BLAZER_PROVIDERS_FILE").ok();
        std::env::set_var("BLAZER_PROVIDERS_FILE", &providers_path);

        let mut config = crate::config::Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = crate::config::LlmConfig {
            base_url: "http://127.0.0.1:9/v1".into(),
            model_name: Some("inkling".into()),
            agent_slots: vec![0, 1],
            aux_slot: Some(2),
            ..Default::default()
        };
        provider.label = Some("Local".into());
        config.providers.insert("local".into(), provider);

        let manager = crate::backend::BackendManager::new(&config).unwrap();
        let first = manager
            .slot_scheduler("local", &config.providers["local"])
            .await
            .expect("slots were declared");
        let second = manager
            .slot_scheduler("local", &config.providers["local"])
            .await
            .expect("the same provider, the same slots");
        assert!(
            Arc::ptr_eq(&first, &second),
            "one scheduler per provider, kept across requests"
        );

        // A provider that reserved nothing gets none, and the relay then sends
        // the request untouched.
        let bare = crate::config::LlmConfig::default();
        assert!(manager.slot_scheduler("bare", &bare).await.is_none());

        match previous {
            Some(value) => std::env::set_var("BLAZER_PROVIDERS_FILE", value),
            None => std::env::remove_var("BLAZER_PROVIDERS_FILE"),
        }
        let _ = std::fs::remove_file(providers_path);
    }

    #[test]
    fn compose_extra_body_layers_request_keys_over_toml_options() {
        let opts = serde_json::json!({"temperature": 0.3, "seed": 1, "max_tokens": 256});
        let opts = opts.as_object().unwrap().clone();
        let mut request_extra = serde_json::Map::new();
        request_extra.insert("seed".into(), serde_json::json!(99));

        let composed = compose_extra_body(&opts, request_extra).unwrap();
        assert_eq!(composed["temperature"], serde_json::json!(0.3)); // TOML base kept
        assert_eq!(composed["seed"], serde_json::json!(99)); // request wins
        assert_eq!(composed["max_tokens"], serde_json::json!(256));

        // Both layers empty → None: a plain request produces the exact same
        // body as before passthrough existed.
        assert!(compose_extra_body(&serde_json::Map::new(), serde_json::Map::new()).is_none());
    }

    // ── Stream limits: the relay never waits forever on what is behind it ───

    use blazer_common::llm::{LlmHealth, LlmProvider};
    use blazer_common::stream_guard::StreamLimits;
    use std::future::Future;
    use std::pin::Pin;
    use std::time::Duration;

    /// A provider that opens its channel and then goes quiet (optionally after
    /// one token), holding the sender so the channel never closes — exactly a
    /// stalled upstream.
    struct StalledProvider {
        first_token: Option<&'static str>,
    }

    impl LlmProvider for StalledProvider {
        fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            _input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            let (tx, rx) = mpsc::channel(8);
            let first_token = self.first_token;
            tokio::spawn(async move {
                if let Some(text) = first_token {
                    let _ = tx
                        .send(StreamEvent::Token {
                            content: text.into(),
                        })
                        .await;
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
                drop(tx);
            });
            rx
        }
    }

    fn ms_limits() -> StreamLimits {
        StreamLimits {
            first_byte: Duration::from_millis(150),
            silence: Duration::from_millis(150),
        }
    }

    async fn next(rx: &mut mpsc::Receiver<StreamEvent>) -> Option<StreamEvent> {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("the relay hung waiting for its provider")
    }

    #[tokio::test]
    async fn a_provider_that_never_answers_ends_with_a_first_byte_error() {
        let provider: Arc<dyn LlmProvider> = Arc::new(StalledProvider { first_token: None });
        let mut rx = stream_with_retry(
            provider,
            ChatInput::default(),
            ms_limits(),
            CancellationToken::new(),
        )
        .await;
        match next(&mut rx).await {
            Some(StreamEvent::Error { message }) => {
                assert!(message.contains("first-byte"), "{message}")
            }
            other => panic!("expected the first-byte error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_provider_that_stalls_mid_answer_ends_with_a_silence_error_after_its_text() {
        let provider: Arc<dyn LlmProvider> = Arc::new(StalledProvider {
            first_token: Some("hola"),
        });
        let mut rx = stream_with_retry(
            provider,
            ChatInput::default(),
            ms_limits(),
            CancellationToken::new(),
        )
        .await;
        assert!(matches!(
            next(&mut rx).await,
            Some(StreamEvent::Token { .. })
        ));
        match next(&mut rx).await {
            Some(StreamEvent::Error { message }) => {
                assert!(message.contains("silent"), "{message}")
            }
            other => panic!("expected the silence error, got {other:?}"),
        }
    }

    /// ChatGPT sends the window frame (`x-codex-*`) before the provider has
    /// decided anything, so a failed attempt's FIRST event is `Usage`. The
    /// relay only looked at that first event, classified it as no error at
    /// all, and handed the failure through: nothing from ChatGPT was ever
    /// retried, not even a 502. Codex retries the stream (up to five attempts,
    /// `model-provider-info/src/lib.rs:74-75`).
    struct UsageThenFailingProvider {
        attempts: Arc<AtomicUsize>,
    }

    impl LlmProvider for UsageThenFailingProvider {
        fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            _input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamEvent::Usage(vec![blazer_common::usage::UsageWindow {
                        label: "5h".into(),
                        used_percent: 12.0,
                        window_minutes: 300,
                        resets_at_unix: None,
                    }]))
                    .await;
                if attempt == 0 {
                    let _ = tx
                        .send(StreamEvent::Error {
                            message: blazer_common::stream_guard::stream_error_message(
                                "The server had an error while processing your request \
                                 (server_error)",
                            ),
                        })
                        .await;
                } else {
                    let _ = tx
                        .send(StreamEvent::Token {
                            content: "hola".into(),
                        })
                        .await;
                    let _ = tx
                        .send(StreamEvent::Done {
                            tokens_predicted: 1,
                            tokens_evaluated: 3,
                            duration_ms: 1,
                            finish_reason: Some("stop".into()),
                        })
                        .await;
                }
            });
            rx
        }
    }

    #[tokio::test]
    async fn a_leading_usage_event_does_not_hide_a_transient_failure_from_the_retry() {
        let provider = Arc::new(UsageThenFailingProvider {
            attempts: Arc::new(AtomicUsize::new(0)),
        });
        let attempts = provider.attempts.clone();
        let provider: Arc<dyn LlmProvider> = provider;
        let mut rx = stream_with_retry(
            provider,
            ChatInput::default(),
            relay_limits(),
            CancellationToken::new(),
        )
        .await;

        let mut tokens = String::new();
        let mut usage_before_the_answer = 0;
        let mut errored = None;
        while let Some(event) = next(&mut rx).await {
            match event {
                StreamEvent::Usage(windows) => {
                    assert_eq!(windows.len(), 1, "the window frame still travels");
                    usage_before_the_answer += 1;
                }
                StreamEvent::Token { content } => tokens.push_str(&content),
                StreamEvent::Error { message } => errored = Some(message),
                _ => {}
            }
        }

        assert_eq!(
            attempts.load(Ordering::SeqCst),
            2,
            "the transient failure behind the usage frame was retried"
        );
        assert_eq!(errored, None, "the second attempt answered");
        assert_eq!(tokens, "hola", "the answer that arrived is the one kept");
        assert_eq!(
            usage_before_the_answer, 1,
            "the usage frame of the failed attempt is not lost"
        );
    }

    #[test]
    fn a_stall_reaches_the_client_as_an_error_frame_the_client_can_read() {
        let mut state = SseState::default();
        let SsePayload::Terminal(frame) = sse_payload_for_event(
            Some(StreamEvent::Error {
                message: "no response from the provider within 5 min (first-byte limit)".into(),
            }),
            &mut state,
        ) else {
            panic!("an error ends the stream");
        };
        assert!(frame.contains("\"error\""), "{frame}");
        assert!(frame.contains("first-byte limit"), "{frame}");
    }

    #[test]
    fn the_relay_backstop_is_looser_than_the_client_deadline() {
        // The clients see keep-alive comments the relay cannot; their own
        // deadline is the precise one, so the relay's must never fire first on
        // a provider that is merely quiet on the wire.
        let limits = StreamLimits::CLOUD;
        let backstop = relay_backstop(limits);
        assert!(backstop.first_byte > limits.first_byte);
        assert!(backstop.silence > limits.silence);
    }

    // ── What the relay books ────────────────────────────────────────────────

    fn done(predicted: usize, evaluated: usize) -> StreamEvent {
        StreamEvent::Done {
            tokens_predicted: predicted,
            tokens_evaluated: evaluated,
            duration_ms: 900,
            finish_reason: None,
        }
    }

    #[test]
    fn the_meter_takes_the_providers_own_numbers() {
        let mut meter = CallMeter::default();
        meter.observe(&StreamEvent::Token {
            content: "hola".into(),
        });
        meter.observe(&StreamEvent::CacheUsage {
            read: Some(2_000),
            written: Some(10),
        });
        meter.observe(&done(200, 27_391));
        let line = meter
            .into_line(
                "sess-7".into(),
                None,
                Some("ana".into()),
                "prima".into(),
                "mimo".into(),
                std::time::Duration::from_millis(5),
            )
            .expect("a finished call is booked");
        assert_eq!(
            line.user.as_deref(),
            Some("ana"),
            "the line names the account whose token made the request"
        );
        assert_eq!((line.input_tokens, line.output_tokens), (27_391, 200));
        assert_eq!(line.cached_input_tokens, Some(2_000));
        assert_eq!(line.cache_write_tokens, Some(10));
        assert_eq!(
            line.latency_ms,
            Some(900),
            "the provider's duration wins over the wall clock"
        );
    }

    /// No `Done` means nobody said what the call spent (it failed first). A
    /// zero in the book would read as a free call, so nothing is written.
    #[test]
    fn a_call_that_never_finished_is_not_booked() {
        let mut meter = CallMeter::default();
        meter.observe(&StreamEvent::Token {
            content: "hola".into(),
        });
        meter.observe(&StreamEvent::Error {
            message: "upstream died".into(),
        });
        assert!(meter
            .into_line(
                "sess-7".into(),
                None,
                None,
                "p".into(),
                "m".into(),
                std::time::Duration::from_millis(5)
            )
            .is_none());
    }

    /// A provider that says nothing about the cache leaves it unknown: absent
    /// prices as a maximum, zero would price as free.
    #[test]
    fn a_provider_that_says_nothing_about_the_cache_leaves_it_unknown() {
        let mut meter = CallMeter::default();
        meter.observe(&done(10, 1000));
        let line = meter
            .into_line(
                "sess-7".into(),
                None,
                None,
                "local".into(),
                "ornith".into(),
                std::time::Duration::from_millis(5),
            )
            .expect("booked");
        assert_eq!(line.cached_input_tokens, None);
        assert_eq!(line.cache_write_tokens, None);
    }

    /// The whole path with a real drain in the middle: a provider stream goes in
    /// one end and comes out the other unchanged, and the call lands in the
    /// ledger once with its parent.
    #[tokio::test]
    async fn a_streamed_call_is_booked_once_with_the_parent_it_named() {
        // The ledger switch is process-wide, and so is this lock: another
        // module's test must not deactivate it mid-write.
        let _guard = blazer_common::ledger::activation_lock().lock().await;

        let dir = tempfile::tempdir().unwrap();
        blazer_common::ledger::activate(dir.path());
        let (tx, rx) = mpsc::channel(8);
        tx.send(StreamEvent::Token {
            content: "hola".into(),
        })
        .await
        .unwrap();
        tx.send(StreamEvent::CacheUsage {
            read: Some(2_000),
            written: None,
        })
        .await
        .unwrap();
        tx.send(done(200, 27_391)).await.unwrap();
        drop(tx);

        let mut booked = booked_stream(
            rx,
            Some("sub-1".into()),
            Some("parent-1".into()),
            Some("ana".into()),
            "prima".into(),
            "mimo".into(),
            None,
        );
        // What the drain sees: exactly the same events, in order.
        let mut seen = Vec::new();
        while let Some(event) = booked.recv().await {
            seen.push(match event {
                StreamEvent::Token { content } => format!("token:{content}"),
                StreamEvent::CacheUsage { .. } => "cache".to_string(),
                StreamEvent::Done { .. } => "done".to_string(),
                other => format!("{other:?}"),
            });
        }
        assert_eq!(seen, vec!["token:hola", "cache", "done"]);

        // The book gets it once, when the stream has been drained.
        let mut entries = Vec::new();
        for _ in 0..50 {
            entries = blazer_common::ledger::Ledger::new(dir.path()).read_all();
            if !entries.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        blazer_common::ledger::deactivate();
        assert_eq!(entries.len(), 1, "one call, one line: {entries:?}");
        let entry = &entries[0];
        assert_eq!(entry.surface, "tui");
        assert_eq!(entry.session_id, "sub-1");
        assert_eq!(entry.parent_session.as_deref(), Some("parent-1"));
        assert!(entry.subagent);
        assert_eq!((entry.input_tokens, entry.output_tokens), (27_391, 200));
    }

    /// A request that names no conversation cannot be attributed, so it is not
    /// booked — and the events still flow, exactly as before.
    #[tokio::test]
    async fn a_stream_without_a_session_is_passed_through_and_not_booked() {
        let _guard = blazer_common::ledger::activation_lock().lock().await;

        let dir = tempfile::tempdir().unwrap();
        blazer_common::ledger::activate(dir.path());
        let (tx, rx) = mpsc::channel(8);
        tx.send(done(10, 100)).await.unwrap();
        drop(tx);

        let mut passed = booked_stream(rx, None, None, None, "p".into(), "m".into(), None);
        while passed.recv().await.is_some() {}
        // Give the task the same chance as above before looking.
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let entries = blazer_common::ledger::Ledger::new(dir.path()).read_all();
        blazer_common::ledger::deactivate();
        assert!(entries.is_empty(), "{entries:?}");
    }

    /// `provider_id` is a typed routing field, not an opaque key that would
    /// travel to the upstream provider in `extra`.
    #[test]
    fn a_request_with_provider_id_keeps_it_typed_out_of_extra() {
        let request: OpenAiChatRequest = serde_json::from_str(
            r#"{"messages":[{"role":"user","content":"hi"}],"model":"m","provider_id":"p"}"#,
        )
        .unwrap();
        assert_eq!(request.model.as_deref(), Some("m"));
        assert_eq!(request.provider_id.as_deref(), Some("p"));
        assert!(!request.extra.contains_key("provider_id"));
    }

    // ── A spent subscription, as a class and an hour ─────────────────────────
    //
    // 03-12: relay.rs forwarded the provider's 429 as `{"error":{"message":…}}`
    // and nothing else. The TUI had to recognise the class from the prose, and
    // the hour only survived because `responses.rs` wrote it into the text as
    // `[reset_at=… window=…]` for it to read back (lote 64). Both facts now
    // travel as fields: `type: "usage_limit_reached"`, `resets_at` /
    // `resets_in_seconds`, and the window.

    /// A one-shot upstream that answers a POST with `status` and `body`, and
    /// counts the POSTs it received: a retried call is a second one.
    async fn spawn_refusing_upstream(
        status: &'static str,
        headers: String,
        body: &'static str,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let posts = Arc::new(AtomicUsize::new(0));
        let counted = posts.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut raw: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(head_end) = text.find("\r\n\r\n") {
                        let length: usize = text
                            .lines()
                            .find_map(|line| {
                                let line = line.to_ascii_lowercase();
                                line.strip_prefix("content-length:")
                                    .and_then(|value| value.trim().parse().ok())
                            })
                            .unwrap_or(0);
                        if raw.len() >= head_end + 4 + length {
                            break;
                        }
                    }
                }
                if String::from_utf8_lossy(&raw).starts_with("POST") {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let response = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
                let _ = socket.shutdown().await;
            }
        });
        (format!("http://{addr}"), posts, handle)
    }

    fn subscription_provider(base_url: String) -> Arc<dyn blazer_common::llm::LlmProvider> {
        blazer_common::llm::create_provider(blazer_common::llm::ProviderConfig {
            provider: blazer_common::llm::ProviderKind::OpenAiResponses,
            base_url,
            model_name: Some("gpt-6.2-sol".into()),
            ..Default::default()
        })
    }

    /// The hour, as the person reads it: the local `HH:MM` of an epoch.
    fn hour_of(at: i64) -> String {
        use chrono::TimeZone as _;
        chrono::Local
            .timestamp_opt(at, 0)
            .single()
            .expect("a real instant")
            .format("%H:%M")
            .to_string()
    }

    /// A 429 `usage_limit_reached` from a fake ChatGPT upstream, through the
    /// relay's own retry loop and its SSE writer, read back the way the TUI
    /// reads a frame (`stream_guard::stream_error_in_frame`). The class and the
    /// hour have to arrive as fields, the call must not be retried, and the
    /// notice the person sees must name the hour and the window.
    #[tokio::test]
    async fn a_spent_subscription_reaches_the_client_with_its_class_and_its_hour() {
        use futures::StreamExt;

        // The body without `resets_in_seconds`: what the Responses client can
        // only say from the response's own window headers, which it appends to
        // the refusal as Blazer's `[reset_at=… window=…]` marker.
        const BODY: &str = r#"{"error":{"type":"usage_limit_reached","message":"You have hit your ChatGPT usage limit","plan_type":"plus"}}"#;
        const RESET_AT: i64 = 1_764_000_000;
        let (base, posts, upstream) = spawn_refusing_upstream(
            "429 Too Many Requests",
            format!(concat!(
                "x-codex-primary-used-percent: 100\r\n",
                "x-codex-primary-window-minutes: 300\r\n",
                "x-codex-primary-reset-at: {}\r\n",
            ), RESET_AT),
            BODY,
        )
        .await;

        let turns = Arc::new(RelayTurns::new());
        let turn = turns.begin(Some("conv-1"), CallKind::Session);
        let rx = stream_with_retry(
            subscription_provider(base),
            ChatInput {
                messages: vec![ChatMessage::text("user", "hola")],
                ..Default::default()
            },
            relay_limits(),
            turn.cancel_token(),
        )
        .await;
        let mut sse = Box::pin(sse_stream(rx, turn, blazer_common::llm::TurnState::new()));
        let mut frames = String::new();
        while let Some(Ok(bytes)) = sse.next().await {
            frames.push_str(&String::from_utf8_lossy(&bytes));
        }
        upstream.abort();

        assert_eq!(
            posts.load(Ordering::SeqCst),
            1,
            "a spent window is not a passing rate limit: no second POST\n{frames}"
        );

        // What the TUI reads: the error frame, with the class and the hour on
        // the object rather than guessed from the prose.
        let data = frames
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .find(|payload| payload.contains("\"error\""))
            .unwrap_or_else(|| panic!("no error frame: {frames}"));
        let frame: serde_json::Value = serde_json::from_str(data).expect("the frame is JSON");
        let error = &frame["error"];
        assert_eq!(error["type"], "usage_limit_reached", "{frame}");
        assert_eq!(error["resets_at"], RESET_AT, "{frame}");
        assert_eq!(error["window_minutes"], 300, "{frame}");

        let detail = blazer_common::stream_guard::stream_error_in_frame(None, &frame)
            .expect("the frame is an error");
        let kind = blazer_common::provider_error::classify(None, &detail);
        assert_eq!(
            kind,
            blazer_common::provider_error::ProviderErrorKind::SubscriptionLimit,
            "the wire said which class it is: {detail}"
        );
        assert!(
            !blazer_common::provider_error::is_retryable(kind),
            "waiting does not refill a window: {detail}"
        );
        let notice = blazer_common::provider_error::subscription_limit_notice(kind, &detail)
            .unwrap_or_else(|| panic!("a spent subscription has a notice: {detail}"));
        assert!(
            notice.contains(&hour_of(RESET_AT)),
            "the notice names the hour it comes back: {notice}"
        );
        assert!(
            notice.contains("5 h") && notice.contains("5-hour"),
            "and the window it belongs to: {notice}"
        );
    }

    /// Every other class keeps the shapeless error it always had. A rate limit
    /// is a wait, and dressing it as a spent window would stop the retry that
    /// fixes it.
    #[test]
    fn an_ordinary_rate_limit_is_not_dressed_as_a_spent_window() {
        let message = "HTTP 429 (rate limit / quota): slow down";
        let object = relay_error_object(message);
        assert_eq!(object["message"], message);
        assert!(
            object.get("type").is_none(),
            "no class is invented for a plain 429: {object}"
        );
        assert!(object.get("resets_at").is_none(), "{object}");
        assert_eq!(
            object.as_object().map(|map| map.len()),
            Some(1),
            "only the message travels: {object}"
        );
    }

    /// The other wording: the body says `resets_in_seconds`, which is what the
    /// notice reads first. Same shape on the wire, no window headers needed.
    #[tokio::test]
    async fn a_spent_subscription_that_says_its_seconds_still_carries_the_hour() {
        use futures::StreamExt;

        const BODY: &str = r#"{"error":{"type":"usage_limit_reached","message":"You have hit your ChatGPT usage limit","resets_in_seconds":1800}}"#;
        let (base, posts, upstream) =
            spawn_refusing_upstream("429 Too Many Requests", String::new(), BODY).await;

        let turns = Arc::new(RelayTurns::new());
        let turn = turns.begin(Some("conv-2"), CallKind::Session);
        let rx = stream_with_retry(
            subscription_provider(base),
            ChatInput {
                messages: vec![ChatMessage::text("user", "hola")],
                ..Default::default()
            },
            relay_limits(),
            turn.cancel_token(),
        )
        .await;
        let mut sse = Box::pin(sse_stream(rx, turn, blazer_common::llm::TurnState::new()));
        let mut frames = String::new();
        while let Some(Ok(bytes)) = sse.next().await {
            frames.push_str(&String::from_utf8_lossy(&bytes));
        }
        upstream.abort();
        assert_eq!(posts.load(Ordering::SeqCst), 1, "{frames}");

        let data = frames
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .find(|payload| payload.contains("\"error\""))
            .unwrap_or_else(|| panic!("no error frame: {frames}"));
        let frame: serde_json::Value = serde_json::from_str(data).expect("the frame is JSON");
        assert_eq!(frame["error"]["type"], "usage_limit_reached", "{frame}");
        assert_eq!(frame["error"]["resets_in_seconds"], 1800, "{frame}");

        let detail = blazer_common::stream_guard::stream_error_in_frame(None, &frame)
            .expect("the frame is an error");
        let kind = blazer_common::provider_error::classify(None, &detail);
        // The clock is the test's, so the hour is checkable.
        let now = chrono::Local::now();
        let notice = blazer_common::provider_error::subscription_limit_notice_at(kind, &detail, now)
            .unwrap_or_else(|| panic!("a spent subscription has a notice: {detail}"));
        let at = hour_of(now.timestamp() + 1800);
        assert!(notice.contains(&at), "the hour the body gave: {notice}");
    }


    // ── What the relay says about the cache it could not keep (lote 88) ─────
    //
    // A TUI in server mode does not book its calls: the relay does
    // (`billed_by_relay`). And the relay never wrote a `cache` note, so a
    // server-mode session's lines in the book said how much was cached and
    // nothing about WHY — which is exactly the question the 04-12 session left
    // open (cache pinned at 9 600 while the input grew). The note is computed on
    // this side now, where the provider's own request is: the same
    // `blazer_common::cache_diag` the client uses, so the two can be compared.

    fn relay_input(messages: Vec<ChatMessage>) -> ChatInput {
        ChatInput {
            system: "You are Blazer.".into(),
            tools: Some(vec![blazer_common::llm::NativeToolDef {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: serde_json::json!({"type": "object", "properties": {}}),
            }]),
            messages,
            ..Default::default()
        }
    }

    #[test]
    fn the_second_call_of_a_conversation_says_where_its_prefix_stood() {
        // A conversation of this test's own: the memory is per process.
        let session = "relay-cache-note-1";
        let first = relay_input(vec![ChatMessage::text("user", "mira /a")]);
        assert!(
            relay_cache_note(Some(session), &first).is_none(),
            "the first call of a conversation has nothing to compare with"
        );

        let mut grown = first.clone();
        grown
            .messages
            .push(ChatMessage::assistant_tool_calls(
                "",
                vec![blazer_common::llm::NativeToolCall {
                    id: "call_1".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({"path": "/a"}),
                }],
            ));
        grown
            .messages
            .push(ChatMessage::tool_result("call_1", "AAA"));
        let note = relay_cache_note(Some(session), &grown).expect("a second call has one");
        assert_eq!(
            note.divergence, None,
            "a turn that only grows keeps its prefix: {note:?}"
        );
        assert_eq!((note.shared_messages, note.total_messages), (1, 3));
        assert!(note.gap_ms.is_some(), "and it knows how long the gap was");

        // An OLD message rewritten is the other story, and the one worth a
        // warning: the prefix broke under us.
        let mut rewritten = grown.clone();
        rewritten.messages[0] = ChatMessage::text("user", "mira /b");
        let note = relay_cache_note(Some(session), &rewritten).expect("still a second call");
        assert_eq!(
            note.divergence,
            Some(blazer_common::cache_diag::Divergence::Message {
                index: 0,
                role: "user".into(),
                change: blazer_common::cache_diag::MessageChange::Changed,
            }),
            "the note names the item and the field that moved: {note:?}"
        );

        // A different conversation is not a continuation of this one.
        assert!(relay_cache_note(Some("relay-cache-note-2"), &rewritten).is_none());
        // And a request that names no conversation has nothing to say.
        assert!(relay_cache_note(None, &rewritten).is_none());
        assert!(relay_cache_note(Some("   "), &rewritten).is_none());
    }

    /// The other half of that line, and the half only the provider can give: a
    /// server-mode session books the diagnosis it was answered with, so `jq`
    /// over the server's book says `type`, `reason` and the two counts.
    #[tokio::test]
    async fn a_relayed_calls_line_in_the_book_carries_the_providers_diagnosis() {
        let _guard = blazer_common::ledger::activation_lock().lock().await;
        let dir = tempfile::tempdir().unwrap();
        blazer_common::ledger::activate(dir.path());

        let diagnosis = blazer_common::cache_diag::ProviderCacheDiagnostics {
            kind: "cache_miss".into(),
            reason: Some("tools_changed".into()),
            cache_missed_tokens: Some(5_629),
            comparison_reusable_tokens: Some(5_629),
            cache_write_tokens: Some(4_096),
        };
        // The order a real Responses stream arrives in: the diagnosis with the
        // terminal snapshot, then the split, then `Done`.
        let (tx, rx) = mpsc::channel(8);
        tx.send(StreamEvent::CacheDiagnostics(diagnosis.clone()))
            .await
            .unwrap();
        tx.send(StreamEvent::CacheUsage {
            read: Some(0),
            written: None,
        })
        .await
        .unwrap();
        tx.send(done(10, 29_734)).await.unwrap();
        drop(tx);
        let mut passed = booked_stream(
            rx,
            Some("relay-booked-diagnosis".into()),
            None,
            None,
            "chatgpt".into(),
            "gpt-6.2-sol".into(),
            None,
        );
        while passed.recv().await.is_some() {}
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let entries: Vec<_> = blazer_common::ledger::Ledger::new(dir.path())
            .read_all()
            .into_iter()
            .filter(|entry| entry.session_id == "relay-booked-diagnosis")
            .collect();
        blazer_common::ledger::deactivate();
        assert_eq!(entries.len(), 1, "one call, one line: {entries:?}");
        assert_eq!(
            entries[0].cache_diagnostics.as_ref(),
            Some(&diagnosis),
            "the provider's own account of the miss is booked, not only logged"
        );
    }

    /// The line the server books for a relayed call carries the note: that is
    /// what makes the next session's `ledger` answer «why».
    #[tokio::test]
    async fn a_relayed_calls_line_in_the_book_carries_its_cache_note() {
        let _guard = blazer_common::ledger::activation_lock().lock().await;
        let dir = tempfile::tempdir().unwrap();
        blazer_common::ledger::activate(dir.path());

        let note = blazer_common::cache_diag::CacheNote {
            shared_messages: 25,
            total_messages: 27,
            divergence: None,
            gap_ms: Some(2_559),
        };
        let (tx, rx) = mpsc::channel(8);
        tx.send(done(34, 29_734)).await.unwrap();
        drop(tx);
        let mut passed = booked_stream(
            rx,
            Some("relay-booked-note".into()),
            None,
            None,
            "chatgpt".into(),
            "gpt-6.2-sol".into(),
            Some(note.clone()),
        );
        while passed.recv().await.is_some() {}
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let entries: Vec<_> = blazer_common::ledger::Ledger::new(dir.path())
            .read_all()
            .into_iter()
            .filter(|entry| entry.session_id == "relay-booked-note")
            .collect();
        blazer_common::ledger::deactivate();
        assert_eq!(entries.len(), 1, "one call, one line: {entries:?}");
        assert_eq!(
            entries[0].cache.as_ref(),
            Some(&note),
            "the line says where the prefix stood, not only how much was cached"
        );
        assert_eq!(
            blazer_common::cache_diag::describe(entries[0].cache.as_ref().unwrap()),
            "prefix intact; 25/27 messages shared with the previous call"
        );
    }

    // ── The prefix a turn's calls share (lote 88) ───────────────────────────
    //
    // The cache of `gpt-6.2-sol` stayed at 9 600 tokens while the input of one
    // turn grew from 20 951 to 29 734 (session 921a140e, 04-12): the provider
    // only ever reused the head of the request. A provider caches by PREFIX, so
    // either our request stops matching the previous call's after that point,
    // or it does not and the provider dropped it. This is the half that is ours
    // to prove: the input of call N has to be the exact prefix of call N+1's,
    // item by item and byte by byte.

    /// The tool list a turn sends: one function, in the OpenAI shape the TUI
    /// puts on the fence.
    fn read_file_tool() -> serde_json::Value {
        serde_json::json!([{
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file",
                "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
            }
        }])
    }

    /// One call of one turn, all the way down the real path: the body a TUI in
    /// server mode puts on the fence, translated exactly as
    /// `relay_chat_completions` translates it (`split_messages` +
    /// `attach_native_reasoning`), handed to the Responses client, and captured
    /// off the socket that client wrote to.
    async fn provider_body_of(body: serde_json::Value) -> serde_json::Value {
        let request: OpenAiChatRequest =
            serde_json::from_value(body).expect("the relay's own request shape parses");
        let groups = request.blazer_reasoning_items.clone();
        let (system, mut messages) = split_messages(request.messages);
        attach_native_reasoning(&mut messages, groups);
        let input = ChatInput {
            system,
            messages,
            tools: request.tools.as_deref().map(openai_tools_to_native),
            session_id: request.blazer_session_id.clone(),
            ..Default::default()
        };
        let (upstream_base, upstream) = spawn_upstream(RESPONSES_ONE_TEXT_DELTA).await;
        let provider = blazer_common::llm::create_provider(blazer_common::llm::ProviderConfig {
            provider: blazer_common::llm::ProviderKind::OpenAiResponses,
            base_url: upstream_base,
            model_name: Some("gpt-6.2-sol".into()),
            ..Default::default()
        });
        let mut rx = provider.stream_completion(input, CancellationToken::new());
        while rx.recv().await.is_some() {}
        serde_json::from_str(&upstream.await.expect("the fake provider captured the call"))
            .expect("the body is JSON")
    }

    /// Where `now` stops being `previous` + something, said as item index and
    /// field — the whole point of the test being able to run unattended.
    fn prefix_mismatch(previous: &serde_json::Value, now: &serde_json::Value) -> Option<String> {
        for field in ["instructions", "tools", "prompt_cache_key", "model", "store"] {
            if previous.get(field) != now.get(field) {
                return Some(format!("`{field}` changed between the two calls"));
            }
        }
        let before = previous["input"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let after = now["input"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        for (index, item) in before.iter().enumerate() {
            let Some(now_item) = after.get(index) else {
                return Some(format!(
                    "item {index} is gone: the earlier call sent {} items and this one {}",
                    before.len(),
                    after.len()
                ));
            };
            if item == now_item {
                continue;
            }
            let keys: std::collections::BTreeSet<&str> = item
                .as_object()
                .map(|map| map.keys().map(String::as_str).collect::<Vec<&str>>())
                .unwrap_or_default()
                .into_iter()
                .chain(
                    now_item
                        .as_object()
                        .map(|map| map.keys().map(String::as_str).collect::<Vec<&str>>())
                        .unwrap_or_default(),
                )
                .collect();
            let changed: Vec<&str> = keys
                .into_iter()
                .filter(|key| item.get(*key) != now_item.get(*key))
                .collect();
            let kind = item
                .get("type")
                .and_then(serde_json::Value::as_str)
                .or_else(|| item.get("role").and_then(serde_json::Value::as_str))
                .unwrap_or("?");
            return Some(format!(
                "item {index} (`{kind}`) differs in {}: was {} and is now {}",
                changed.join(", "),
                item,
                now_item
            ));
        }
        None
    }

    /// The one a turn never gets to skip: what call N sent has to be what call
    /// N+1 starts with, or the provider has nothing to reuse.
    #[tokio::test]
    async fn a_turns_own_prefix_is_stable_from_one_call_to_the_next() {
        let system = "You are Blazer. Read before you write.";
        let sealed = serde_json::json!([{
            "type": "reasoning",
            "id": "rs_1",
            "summary": [{"type": "summary_text", "text": "**Planning**"}],
            "encrypted_content": "sealed-blob-1"
        }]);
        let call_1 = serde_json::json!({
            "id": "call_1", "type": "function",
            "function": {"name": "read_file", "arguments": "{\"path\":\"/a\"}"}
        });
        let call_2 = serde_json::json!({
            "id": "call_2", "type": "function",
            "function": {"name": "read_file", "arguments": "{\"path\":\"/b\"}"}
        });
        let first = serde_json::json!({
            "model": "gpt-6.2-sol",
            "blazer_session_id": "conv-88",
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": "lee /a y /b"}
            ],
            "tools": read_file_tool(),
        });
        // What the TUI sends on the second call of the same turn: the same
        // history plus the answer and its result, with the sealed items the
        // relay handed over under their call id.
        let second = serde_json::json!({
            "model": "gpt-6.2-sol",
            "blazer_session_id": "conv-88",
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": "lee /a y /b"},
                {"role": "assistant", "content": null, "tool_calls": [call_1]},
                {"role": "tool", "tool_call_id": "call_1", "content": "AAA"}
            ],
            "tools": read_file_tool(),
            "blazer_reasoning_items": {"call_1": sealed},
        });
        let third = serde_json::json!({
            "model": "gpt-6.2-sol",
            "blazer_session_id": "conv-88",
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": "lee /a y /b"},
                {"role": "assistant", "content": null, "tool_calls": [call_1]},
                {"role": "tool", "tool_call_id": "call_1", "content": "AAA"},
                {"role": "assistant", "content": null, "tool_calls": [call_2]},
                {"role": "tool", "tool_call_id": "call_2", "content": "BBB"}
            ],
            "tools": read_file_tool(),
            "blazer_reasoning_items": {
                "call_1": sealed,
                "call_2": [{
                    "type": "reasoning", "id": "rs_2",
                    "summary": [], "encrypted_content": "sealed-blob-2"
                }]
            },
        });

        let bodies = vec![
            provider_body_of(first).await,
            provider_body_of(second).await,
            provider_body_of(third).await,
        ];
        for (index, pair) in bodies.windows(2).enumerate() {
            if let Some(where_it_diverges) = prefix_mismatch(&pair[0], &pair[1]) {
                panic!(
                    "call {}'s input is not a prefix of call {}'s, so the provider has nothing \
                     to reuse past that point: {where_it_diverges}\n earlier: {}\n later: {}",
                    index + 1,
                    index + 2,
                    pair[0],
                    pair[1]
                );
            }
        }
        // And the shape this test exists to keep: the sealed item of every
        // answer is on the wire of the call after it, ahead of its own call.
        assert_eq!(
            bodies[1]["input"][1],
            sealed[0],
            "the first answer's reasoning goes back ahead of its call: {}",
            bodies[1]
        );
        assert_eq!(bodies[1]["input"][2]["type"], "function_call");
        assert_eq!(bodies[1]["input"][3]["type"], "function_call_output");
        // The second call's answer joins the same way, behind its own items.
        assert_eq!(bodies[2]["input"][4]["type"], "reasoning");
        assert_eq!(bodies[2]["input"][5]["type"], "function_call");
        assert_eq!(bodies[2]["input"][6]["type"], "function_call_output");
        assert_eq!(bodies[2]["input"].as_array().map(Vec::len), Some(7));
    }

}
