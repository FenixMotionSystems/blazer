//! `POST /v1/messages` — the Anthropic Messages format, spoken AROUND the
//! relay's one path (`relay::run_relay_call`): same provider and model
//! resolution, retries, spending ledger, cache note, cancellation on
//! disconnect and 128 MB body limit as `/v1/chat/completions`. This module
//! only translates the request in and the answer out.
//!
//! The model is named the way the relay has always named it:
//! `provider/model`. A pair that does not resolve is an error, never another
//! model in its place. The credential is the account's token — as a bearer,
//! or as `x-api-key`, which the auth middleware accepts only on these routes.

use std::convert::Infallible;
use std::sync::Arc;

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use blazer_common::llm::{
    CallKind, ChatInput, ChatMessage, ImageAttachment, NativeToolCall, NativeToolDef,
    ReasoningTrace, SignedThinkingBlock, StreamEvent,
};
use blazer_common::provider_error::{classify, ProviderErrorKind};
use futures::{stream, Stream};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tracing::warn;

use crate::relay::{
    resolve_pair, run_relay_call, splice_attempt, turn_state_cell_for, RelayCall,
    RelayCallRequest, RelayResolveError, ThinkSplitter,
};
use crate::AppState;

/// The error body every refusal on this format speaks: Anthropic's own
/// `{"type":"error","error":{"type":…,"message":…}}` shape.
pub(crate) fn error_body(kind: &str, message: &str) -> Value {
    json!({
        "type": "error",
        "error": { "type": kind, "message": message }
    })
}

fn refusal(status: StatusCode, kind: &str, message: &str) -> Response {
    (status, Json(error_body(kind, message))).into_response()
}

/// The HTTP answer for a provider that refused before the stream began.
fn provider_refusal(message: &str) -> Response {
    match classify(None, message) {
        ProviderErrorKind::RateLimit
        | ProviderErrorKind::SubscriptionLimit
        | ProviderErrorKind::KeyLimit => {
            refusal(StatusCode::TOO_MANY_REQUESTS, "rate_limit_error", message)
        }
        _ => refusal(StatusCode::BAD_GATEWAY, "api_error", message),
    }
}

/// A route that did not resolve: the caller named a pair that does not
/// exist, which Anthropic answers 404, or the backend itself is broken.
fn resolve_refusal(error: RelayResolveError) -> Response {
    if error.names_a_missing_pair {
        refusal(StatusCode::NOT_FOUND, "not_found_error", &error.message)
    } else {
        refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "api_error",
            &format!("backend unavailable: {}", error.message),
        )
    }
}

/// The request once translated: everything `run_relay_call` needs, plus the
/// model name to echo back in the answer.
struct MessagesRequest {
    model: Option<String>,
    system: String,
    messages: Vec<ChatMessage>,
    tools: Option<Vec<NativeToolDef>>,
    tool_choice: Option<Value>,
    stream: bool,
    temperature: Option<f32>,
    top_p: Option<f32>,
    top_k: Option<u32>,
    max_tokens: Option<u32>,
    session_id: Option<String>,
    session_parent: Option<String>,
    call_kind: CallKind,
    turn_state_token: Option<String>,
}

/// `POST /v1/messages`.
pub async fn relay_messages(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let json: Value = match serde_json::from_slice(&body) {
        Ok(json) => json,
        Err(error) => {
            return refusal(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                &format!("the request body is not valid JSON: {error}"),
            )
        }
    };
    let request = match translate(&json) {
        Ok(request) => request,
        Err(message) => return refusal(StatusCode::BAD_REQUEST, "invalid_request_error", &message),
    };
    if request.model.is_none() {
        return refusal(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "the request names no model: send it as `provider/model`, the way the relay names them",
        );
    }
    if request.system.trim().is_empty() && request.messages.is_empty() {
        return refusal(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "no messages",
        );
    }
    let model = request.model.clone();
    let stream_output = request.stream;
    let call = match run_relay_call(&state, &headers, relay_request(request)).await {
        Ok(call) => call,
        Err(error) => return resolve_refusal(error),
    };
    if stream_output {
        streaming_response(call, model).await
    } else {
        aggregate_response(call, model).await
    }
}

/// `POST /v1/messages/count_tokens`.
///
/// The count is an ESTIMATE — the same chars-and-words heuristic `/status`
/// falls back to — computed locally, without calling any model. The docs say
/// so; a client that needs the provider's exact count must ask the provider.
pub async fn count_tokens(
    State(state): State<Arc<AppState>>,
    _headers: HeaderMap,
    body: Bytes,
) -> Response {
    let json: Value = match serde_json::from_slice(&body) {
        Ok(json) => json,
        Err(error) => {
            return refusal(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                &format!("the request body is not valid JSON: {error}"),
            )
        }
    };
    let request = match translate(&json) {
        Ok(request) => request,
        Err(message) => return refusal(StatusCode::BAD_REQUEST, "invalid_request_error", &message),
    };
    if request.model.is_none() {
        return refusal(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "the request names no model: send it as `provider/model`",
        );
    }
    // The pair is validated even though no call is made: a count for a model
    // that does not resolve would be a number for nothing.
    if let Err(error) =
        resolve_pair(&state, None, request.model.as_deref()).await
    {
        return resolve_refusal(error);
    }
    let mut text = String::new();
    text.push_str(&request.system);
    for message in &request.messages {
        text.push_str(&message.content);
        for call in message.tool_calls.iter().flatten() {
            text.push_str(&call.name);
            text.push_str(&call.arguments.to_string());
        }
    }
    for tool in request.tools.iter().flatten() {
        text.push_str(&tool.name);
        text.push_str(&tool.description);
        text.push_str(&tool.parameters.to_string());
    }
    let tokens = blazer_core::compaction::estimate_tokens(&text);
    (StatusCode::OK, Json(json!({ "input_tokens": tokens }))).into_response()
}

fn relay_request(request: MessagesRequest) -> RelayCallRequest {
    RelayCallRequest {
        provider_id: None,
        model: request.model,
        session_id: request.session_id,
        session_parent: request.session_parent,
        book_as: Some("api:/v1/messages"),
        call_kind: request.call_kind,
        turn_state: turn_state_cell_for(request.turn_state_token.as_deref()),
        input: ChatInput {
            system: request.system,
            messages: request.messages,
            tools: request.tools,
            tool_choice: request.tool_choice,
            temperature: request.temperature,
            top_p: request.top_p,
            top_k: request.top_k,
            max_tokens: request.max_tokens,
            ..Default::default()
        },
        // Nothing rides the raw passthrough layer on this format: its keys
        // are Anthropic's, not the provider's, and forwarding them upstream
        // would be worse than dropping them.
        extra: Default::default(),
    }
}

// ── Request translation ──────────────────────────────────────────────────────

/// Translate the Anthropic request into the relay's provider-agnostic parts.
///
/// `Err` carries the sentence the refusal speaks, and it always NAMES what
/// could not be translated: nothing is dropped silently. Keys this format
/// does not declare (`metadata`, `thinking`, …) are accepted and
/// ignored — they are Anthropic's, not the provider's, so they never travel
/// upstream.
fn translate(body: &Value) -> Result<MessagesRequest, String> {
    // Ignored, the answer would run past where the caller asked it to stop.
    if body
        .get("stop_sequences")
        .and_then(Value::as_array)
        .is_some_and(|stops| !stops.is_empty())
    {
        return Err("`stop_sequences` cannot be relayed: leave it out".to_string());
    }
    Ok(MessagesRequest {
        model: text_field(body, "model"),
        system: translate_system(body.get("system"))?,
        messages: translate_messages(body.get("messages"))?,
        tools: translate_tools(body.get("tools"))?,
        tool_choice: translate_tool_choice(body.get("tool_choice"))?,
        stream: body
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        temperature: body
            .get("temperature")
            .and_then(Value::as_f64)
            .map(|v| v as f32),
        top_p: body.get("top_p").and_then(Value::as_f64).map(|v| v as f32),
        top_k: body.get("top_k").and_then(Value::as_u64).map(|v| v as u32),
        max_tokens: body
            .get("max_tokens")
            .and_then(Value::as_u64)
            .map(|v| v as u32),
        session_id: text_field(body, "blazer_session_id"),
        session_parent: text_field(body, "blazer_session_parent"),
        call_kind: CallKind::parse(body.get("blazer_call_kind").and_then(Value::as_str)),
        turn_state_token: text_field(body, "blazer_turn_state"),
    })
}

/// A trimmed string field; blank reads as absent.
fn text_field(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn translate_system(system: Option<&Value>) -> Result<String, String> {
    match system {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(Value::Array(blocks)) => {
            let mut parts = Vec::new();
            for block in blocks {
                let kind = block
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if kind != "text" {
                    return Err(format!(
                        "system block type '{kind}' cannot be translated: only text blocks are accepted in `system`"
                    ));
                }
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    // `cache_control` and friends ride along inside the block
                    // and are read past, never forwarded.
                    parts.push(text.to_string());
                }
            }
            Ok(parts.join("\n\n"))
        }
        Some(_) => Err("`system` must be a string or a list of text blocks".to_string()),
    }
}

fn translate_messages(messages: Option<&Value>) -> Result<Vec<ChatMessage>, String> {
    match messages {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(messages)) => {
            let mut turns = Vec::new();
            for (position, message) in messages.iter().enumerate() {
                let role = message
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if role != "user" && role != "assistant" {
                    return Err(format!(
                        "message {position} has role '{role}': only 'user' and 'assistant' are accepted"
                    ));
                }
                match message.get("content") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(text)) => {
                        turns.push(ChatMessage::text(role, text.clone()));
                    }
                    Some(Value::Array(blocks)) => {
                        translate_blocks(role, blocks, position, &mut turns)?;
                    }
                    Some(_) => {
                        return Err(format!(
                            "message {position}: content must be a string or a list of blocks"
                        ))
                    }
                }
            }
            Ok(turns)
        }
        Some(_) => Err("`messages` must be a list".to_string()),
    }
}

/// Push the accumulated text (and images) of a user turn out as one message.
fn flush_user_text(
    text_parts: &mut Vec<String>,
    images: &mut Vec<ImageAttachment>,
    turns: &mut Vec<ChatMessage>,
) {
    if text_parts.is_empty() && images.is_empty() {
        return;
    }
    let content = text_parts.join("\n");
    let message = if images.is_empty() {
        ChatMessage::text("user", content)
    } else {
        ChatMessage::with_images("user", content, std::mem::take(images))
    };
    turns.push(message);
    text_parts.clear();
}

/// A base64 image block as an attachment.
fn inline_image(block: &Value, position: usize) -> Result<ImageAttachment, String> {
    let source = block.get("source").cloned().unwrap_or(Value::Null);
    let field = |name: &str| source.get(name).and_then(Value::as_str);
    let source_type = field("type").unwrap_or_default();
    if source_type != "base64" {
        return Err(format!(
            "message {position}: image source type '{source_type}' cannot be relayed: only base64 inline images are accepted (the relay does not fetch URLs)"
        ));
    }
    let media_type = field("media_type").unwrap_or("image/png");
    let data = field("data").unwrap_or_default();
    if data.is_empty() {
        return Err(format!("message {position}: image block carries no data"));
    }
    Ok(ImageAttachment {
        path: format!("data:{media_type};base64,{data}"),
        mime_type: media_type.to_string(),
    })
}

fn translate_blocks(
    role: &str,
    blocks: &[Value],
    position: usize,
    turns: &mut Vec<ChatMessage>,
) -> Result<(), String> {
    let mut text_parts: Vec<String> = Vec::new();
    let mut images: Vec<ImageAttachment> = Vec::new();
    // A tool result is text on this side, so its images go in one user turn
    // after ALL the results: between two of them it would break the pairing.
    let mut result_images: Vec<ImageAttachment> = Vec::new();
    let mut calls: Vec<NativeToolCall> = Vec::new();
    let mut thinking: Vec<SignedThinkingBlock> = Vec::new();

    for block in blocks {
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match (role, kind) {
            (_, "text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    text_parts.push(text.to_string());
                }
            }
            ("user", "image") => images.push(inline_image(block, position)?),
            ("assistant", "tool_use") => {
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if name.is_empty() {
                    return Err(format!("message {position}: tool_use block without a name"));
                }
                calls.push(NativeToolCall {
                    id: block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    name,
                    arguments: block.get("input").cloned().unwrap_or(json!({})),
                });
            }
            ("user", "tool_result") => {
                // A result answers the call before it, so nothing may come in
                // between: the text of this message waits for all of them.
                let content = match block.get("content") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Array(parts)) => {
                        let mut texts = Vec::new();
                        for part in parts {
                            let part_kind = part
                                .get("type")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            match part_kind {
                                "text" => {
                                    if let Some(text) =
                                        part.get("text").and_then(Value::as_str)
                                    {
                                        texts.push(text.to_string());
                                    }
                                }
                                "image" => {
                                    result_images.push(inline_image(part, position)?);
                                    texts.push("[image: see the message after the tool results]".to_string());
                                }
                                // Said to the model, not only to the log: it
                                // must not believe it has read it.
                                other => texts.push(format!(
                                    "[a '{other}' block was here; it could not be relayed]"
                                )),
                            }
                        }
                        texts.join("\n")
                    }
                    Some(_) => {
                        return Err(format!(
                            "message {position}: tool_result content must be a string or a list of blocks"
                        ))
                    }
                };
                // `is_error` has no place in a ChatMessage: accepted and not
                // forwarded (documented).
                turns.push(ChatMessage::tool_result(
                    block
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    content,
                ));
            }
            ("assistant", "thinking") => {
                thinking.push(SignedThinkingBlock {
                    thinking: block
                        .get("thinking")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    signature: block
                        .get("signature")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    redacted_data: None,
                });
            }
            ("assistant", "redacted_thinking") => {
                thinking.push(SignedThinkingBlock {
                    thinking: String::new(),
                    signature: String::new(),
                    redacted_data: Some(
                        block
                            .get("data")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    ),
                });
            }
            (_, other) => {
                return Err(format!(
                    "message {position}: content block type '{other}' cannot be translated for role '{role}'"
                ))
            }
        }
    }

    if role == "assistant" {
        let content = text_parts.join("\n");
        let mut message = if calls.is_empty() {
            ChatMessage::text("assistant", content)
        } else {
            ChatMessage::assistant_tool_calls(content, calls)
        };
        message.reasoning_trace = thinking_trace(thinking);
        // An assistant turn with nothing in it is not a turn.
        if message.content.is_empty()
            && message.tool_calls.is_none()
            && message.reasoning_trace.is_none()
        {
            return Ok(());
        }
        turns.push(message);
    } else {
        result_images.append(&mut images);
        flush_user_text(&mut text_parts, &mut result_images, turns);
    }
    Ok(())
}

/// The reasoning trace an assistant turn carries back upstream.
///
/// Signed blocks are replayed verbatim — the signature is cryptographic. A
/// block without one cannot be replayed as signed (a signature is never
/// invented), so a turn whose thinking arrived unsigned flattens to plain
/// text and says so in the log.
fn thinking_trace(blocks: Vec<SignedThinkingBlock>) -> Option<ReasoningTrace> {
    if blocks.is_empty() {
        return None;
    }
    let all_signed = blocks
        .iter()
        .all(|block| !block.signature.is_empty() || block.redacted_data.is_some());
    if all_signed {
        return Some(ReasoningTrace::Signed { blocks });
    }
    let text = blocks
        .iter()
        .map(|block| block.thinking.as_str())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if text.is_empty() {
        warn!("anthropic relay: thinking blocks without signatures and without text are not replayed");
        return None;
    }
    warn!("anthropic relay: thinking blocks arrived without signatures; they are replayed as plain text (a signature is never invented)");
    Some(ReasoningTrace::Plain { text })
}

fn translate_tools(tools: Option<&Value>) -> Result<Option<Vec<NativeToolDef>>, String> {
    match tools {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(tools)) => {
            let mut defs = Vec::new();
            for tool in tools {
                let kind = tool
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("custom");
                if kind != "custom" {
                    return Err(format!(
                        "tool type '{kind}' is hosted by the provider and cannot be relayed: send it as a client-side tool definition (type 'custom')"
                    ));
                }
                let name = tool
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if name.is_empty() {
                    return Err("tool definition without a name".to_string());
                }
                defs.push(NativeToolDef {
                    name,
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    parameters: blazer_common::llm::wire_parameters(
                        tool.get("input_schema")
                            .cloned()
                            .unwrap_or(json!({"type": "object", "properties": {}})),
                    ),
                });
            }
            Ok((!defs.is_empty()).then_some(defs))
        }
        Some(_) => Err("`tools` must be a list".to_string()),
    }
}

/// Anthropic names the directive as an object; the provider layer reads the
/// OpenAI shape, so it is translated here.
fn translate_tool_choice(choice: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(choice) = choice else {
        return Ok(None);
    };
    if choice.is_null() {
        return Ok(None);
    }
    if let Some(text) = choice.as_str() {
        return match text {
            "auto" => Ok(Some(json!("auto"))),
            "any" => Ok(Some(json!("required"))),
            other => Err(format!(
                "tool_choice '{other}' cannot be translated: expected 'auto', 'any' or an object"
            )),
        };
    }
    let kind = choice
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "auto" => Ok(Some(json!("auto"))),
        "any" => Ok(Some(json!("required"))),
        "tool" => {
            let name = choice
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if name.is_empty() {
                return Err("tool_choice of type 'tool' needs a name".to_string());
            }
            Ok(Some(json!({"type": "function", "function": {"name": name}})))
        }
        other => Err(format!(
            "tool_choice type '{other}' cannot be translated: expected 'auto', 'any' or 'tool'"
        )),
    }
}

// ── Answer translation: the shared ending rule ───────────────────────────────

/// How an answer ends, in this format's words.
enum Ending {
    /// Ends normally with this `stop_reason`.
    Stop(String),
    /// Cannot be presented as finished: an error goes out instead.
    Error(String),
}

/// The one rule for how a provider's ending becomes an Anthropic ending,
/// shared by the streaming and the aggregated path so the two cannot drift.
///
/// Mirrors the chat wire's rule: a cancelled call is never a finished
/// `stop`, and an answer that never started is never a silent `end_turn`.
fn ending(
    emitted: bool,
    had_tool_calls: bool,
    cancelled: bool,
    provider_reason: Option<&str>,
) -> Ending {
    if cancelled {
        return Ending::Error(
            "the call was cancelled before the provider answered: another answer for this \
             conversation started, or the surface stopped it"
                .to_string(),
        );
    }
    if had_tool_calls {
        return Ending::Stop("tool_use".to_string());
    }
    let reason = provider_reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty());
    match reason {
        Some("length") | Some("max_tokens") | Some("max_output_tokens") => {
            Ending::Stop("max_tokens".to_string())
        }
        Some("content_filter") => Ending::Stop("refusal".to_string()),
        Some("stop") | Some("end_turn") if emitted => Ending::Stop("end_turn".to_string()),
        None if emitted => Ending::Stop("end_turn".to_string()),
        Some("interrupted") => Ending::Error(
            "the provider interrupted the answer: what was streamed is cut, not finished"
                .to_string(),
        ),
        Some(other) if emitted => Ending::Error(format!(
            "the provider ended the answer with a stop reason this format cannot express: {other}"
        )),
        Some(other) => Ending::Error(format!(
            "the provider ended the answer with nothing: no text, no reasoning and no tool call (finish reason: {other})"
        )),
        None => Ending::Error(
            "the provider ended the answer with nothing: no text, no reasoning and no tool call (finish reason not given)"
                .to_string(),
        ),
    }
}

/// The usage object, in Anthropic's accounting: `input_tokens` counts the
/// FRESH tokens only — the cache read travels in its own field — while the
/// provider's total includes it, so it is subtracted.
fn usage_object(cached: Option<u64>, cache_written: Option<u64>, evaluated: usize, predicted: usize) -> Value {
    let read = cached.unwrap_or(0);
    let mut usage = json!({
        "input_tokens": (evaluated as u64).saturating_sub(read),
        "output_tokens": predicted,
    });
    if let Some(read) = cached {
        usage["cache_read_input_tokens"] = json!(read);
    }
    if let Some(written) = cache_written {
        usage["cache_creation_input_tokens"] = json!(written);
    }
    usage
}

// ── Answer translation: streaming ────────────────────────────────────────────

/// One SSE frame, in the shape Anthropic's streams use.
fn frame(event: &str, payload: Value) -> String {
    format!("event: {event}\ndata: {payload}\n\n")
}

fn error_frame(message: &str) -> String {
    frame(
        "error",
        json!({"type": "error", "error": {"type": "api_error", "message": message}}),
    )
}

/// The block kind currently open on the wire.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Thinking,
    Text,
}

/// What the streamed answer has said so far.
#[derive(Default)]
struct StreamState {
    next_index: u64,
    open: Option<BlockKind>,
    think: ThinkSplitter,
    /// Any thinking or text reached the client.
    emitted: bool,
    had_tool_calls: bool,
    cancelled: bool,
    cached: Option<u64>,
    cache_written: Option<u64>,
}

impl StreamState {
    /// Deliver one segment of thinking or answer text, opening and closing
    /// content blocks as the mode changes.
    fn deliver(&mut self, thinking: bool, text: &str) -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        self.emitted = true;
        let want = if thinking {
            BlockKind::Thinking
        } else {
            BlockKind::Text
        };
        let mut frames = Vec::new();
        if self.open != Some(want) {
            if self.open.is_some() {
                frames.push(self.close_block());
            }
            frames.push(self.open_block(want));
        }
        let index = self.next_index - 1;
        let delta = if thinking {
            json!({"type": "thinking_delta", "thinking": text})
        } else {
            json!({"type": "text_delta", "text": text})
        };
        frames.push(frame(
            "content_block_delta",
            json!({"type": "content_block_delta", "index": index, "delta": delta}),
        ));
        frames
    }

    fn open_block(&mut self, kind: BlockKind) -> String {
        let index = self.next_index;
        self.next_index += 1;
        self.open = Some(kind);
        let block = match kind {
            BlockKind::Thinking => json!({"type": "thinking", "thinking": ""}),
            BlockKind::Text => json!({"type": "text", "text": ""}),
        };
        frame(
            "content_block_start",
            json!({"type": "content_block_start", "index": index, "content_block": block}),
        )
    }

    fn close_block(&mut self) -> String {
        let index = self.next_index - 1;
        self.open = None;
        frame(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": index}),
        )
    }

    /// Flush a held-back tag tail and close whatever block is open.
    fn finish_blocks(&mut self) -> Vec<String> {
        let mut frames = Vec::new();
        for (thinking, text) in self.think.finish() {
            frames.extend(self.deliver(thinking, &text));
        }
        if self.open.is_some() {
            frames.push(self.close_block());
        }
        frames
    }
}

/// Map one provider event to its frames; the bool says the stream ends here.
fn event_frames(event: Option<StreamEvent>, state: &mut StreamState) -> (Vec<String>, bool) {
    match event {
        Some(StreamEvent::Token { content }) => {
            let mut frames = Vec::new();
            for (thinking, text) in state.think.push(&content) {
                frames.extend(state.deliver(thinking, &text));
            }
            (frames, false)
        }
        Some(StreamEvent::Reasoning(trace)) => (reasoning_frames(trace, state), false),
        // The finished calls go out whole: the fragments would make a client
        // concatenate the arguments twice, and a tool_use block cannot open
        // before its id exists.
        Some(StreamEvent::ToolCallDelta { .. }) => (Vec::new(), false),
        Some(StreamEvent::ToolCalls(calls)) => {
            state.had_tool_calls = true;
            state.emitted = true;
            let mut frames = Vec::new();
            if state.open.is_some() {
                frames.push(state.close_block());
            }
            for call in &calls {
                let index = state.next_index;
                state.next_index += 1;
                frames.push(frame(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": index,
                        "content_block": {"type": "tool_use", "id": call.id, "name": call.name, "input": {}}
                    }),
                ));
                let arguments = match &call.arguments {
                    Value::String(raw) => raw.clone(),
                    other => other.to_string(),
                };
                frames.push(frame(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": {"type": "input_json_delta", "partial_json": arguments}
                    }),
                ));
                frames.push(frame(
                    "content_block_stop",
                    json!({"type": "content_block_stop", "index": index}),
                ));
            }
            (frames, false)
        }
        Some(StreamEvent::CacheUsage { read, written }) => {
            state.cached = read;
            state.cache_written = written;
            (Vec::new(), false)
        }
        // The subscription's windows and the cache diagnosis are this side's
        // business, like on the chat wire.
        Some(StreamEvent::Usage(_)) | Some(StreamEvent::CacheDiagnostics(_)) => (Vec::new(), false),
        Some(StreamEvent::Done {
            tokens_predicted,
            tokens_evaluated,
            finish_reason,
            ..
        }) => {
            let mut frames = state.finish_blocks();
            match ending(
                state.emitted,
                state.had_tool_calls,
                state.cancelled,
                finish_reason.as_deref(),
            ) {
                Ending::Error(message) => {
                    frames.push(error_frame(&message));
                }
                Ending::Stop(reason) => {
                    frames.push(frame(
                        "message_delta",
                        json!({
                            "type": "message_delta",
                            "delta": {"stop_reason": reason, "stop_sequence": null},
                            "usage": usage_object(state.cached, state.cache_written, tokens_evaluated, tokens_predicted)
                        }),
                    ));
                    frames.push(frame("message_stop", json!({"type": "message_stop"})));
                }
            }
            (frames, true)
        }
        Some(StreamEvent::Error { message }) => (vec![error_frame(&message)], true),
        // The channel closed without a `Done`: the stream never said how it
        // ended, so it did not end.
        None => {
            let mut frames = state.finish_blocks();
            frames.push(error_frame(
                "the provider's stream ended without an ending (no message_stop): the answer is cut, not finished",
            ));
            (frames, true)
        }
    }
}

/// The frames a reasoning event produces on this wire.
///
/// The thinking TEXT already went out as thinking deltas through the token
/// stream (the provider clients wrap it in `<think>` tags), so only what the
/// text cannot carry is left: a signature, and only while its block is still
/// open. A signature is never invented — no open block, no signature.
fn reasoning_frames(trace: ReasoningTrace, state: &mut StreamState) -> Vec<String> {
    match trace {
        ReasoningTrace::Signed { blocks } => {
            if blocks.is_empty() {
                return Vec::new();
            }
            match state.open {
                Some(BlockKind::Thinking) if blocks.len() == 1 && !blocks[0].signature.is_empty() => {
                    let mut frames = vec![frame(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": state.next_index - 1,
                            "delta": {"type": "signature_delta", "signature": blocks[0].signature}
                        }),
                    )];
                    frames.push(state.close_block());
                    frames
                }
                _ => {
                    warn!(
                        "anthropic relay: {} signed thinking block(s) arrived with no open thinking block to attach to; the signature is not sent (documented limitation)",
                        blocks.len()
                    );
                    Vec::new()
                }
            }
        }
        // Already delivered as thinking deltas through the token stream.
        ReasoningTrace::Plain { .. } => Vec::new(),
        ReasoningTrace::Encrypted { items } => {
            if !items.is_empty() {
                warn!(
                    "anthropic relay: {} encrypted reasoning item(s) have no Anthropic block to ride; they are not sent (documented limitation)",
                    items.len()
                );
            }
            Vec::new()
        }
    }
}

/// The opening `message_start` frame.
///
/// Its usage reads zero on purpose: the relay learns the real counts only
/// when the provider finishes, and `message_delta` carries them. A client
/// that needs the input count before the answer ends cannot get it from any
/// relay that does not tokenize the prompt itself.
fn message_start(model: &str) -> String {
    frame(
        "message_start",
        json!({
            "type": "message_start",
            "message": {
                "id": format!("msg_{}", uuid::Uuid::new_v4().simple()),
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {"input_tokens": 0, "output_tokens": 0}
            }
        }),
    )
}

async fn streaming_response(call: RelayCall, model: Option<String>) -> Response {
    let RelayCall { rx, turn, .. } = call;
    // Peek at the first event: a provider that refused before saying anything
    // gets an HTTP error in this format's own shape, not a 200 stream that
    // opens with an error event.
    let mut rx = rx;
    let rx = match rx.recv().await {
        Some(StreamEvent::Error { message }) => {
            drop(turn);
            return provider_refusal(&message);
        }
        Some(event) => splice_attempt(vec![event], None, rx),
        None => {
            drop(turn);
            return provider_refusal(
                "the provider's stream ended without an ending: no answer at all",
            );
        }
    };
    let model = model.unwrap_or_default();
    let sse = anthropic_stream(rx, turn, model);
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

/// The SSE stream for one call, owning the turn so that the stream being
/// dropped — the client hanging up — cancels the provider call behind it.
fn anthropic_stream(
    rx: mpsc::Receiver<StreamEvent>,
    turn: crate::relay::RelayTurn,
    model: String,
) -> impl Stream<Item = Result<Bytes, Infallible>> {
    stream::unfold(
        (rx, turn, StreamState::default(), false, false, model),
        |(mut rx, turn, mut state, mut started, mut finished, model)| async move {
            loop {
                if finished {
                    return None;
                }
                let mut out: Vec<String> = Vec::new();
                if !started {
                    started = true;
                    out.push(message_start(&model));
                }
                let event = rx.recv().await;
                // Read after the wait, like the chat wire: a turn cancelled
                // while blocked on the provider still says so.
                state.cancelled = turn.cancel_token().is_cancelled();
                let (frames, done) = event_frames(event, &mut state);
                out.extend(frames);
                finished = done;
                if !out.is_empty() || finished {
                    let payload = out.concat();
                    return Some((
                        Ok::<Bytes, Infallible>(Bytes::from(payload)),
                        (rx, turn, state, started, finished, model),
                    ));
                }
                // This event puts nothing on the wire: draw the next one
                // rather than emitting an empty frame.
            }
        },
    )
}

// ── Answer translation: aggregated ───────────────────────────────────────────

/// The answer gathered for a non-streaming response.
#[derive(Default)]
struct Gathered {
    /// Thinking and text segments in arrival order: `(is_thinking, text)`.
    segments: Vec<(bool, String)>,
    tool_calls: Vec<NativeToolCall>,
    signatures: Vec<SignedThinkingBlock>,
    saw_signed: bool,
    emitted: bool,
    had_tool_calls: bool,
    cached: Option<u64>,
    cache_written: Option<u64>,
    evaluated: usize,
    predicted: usize,
    finish_reason: Option<String>,
    failed: Option<String>,
    /// The provider said how the call ended. Without it the channel simply
    /// closed, and a closed channel is a cut answer, not a finished one.
    saw_done: bool,
    cancelled: bool,
}

impl Gathered {
    fn push_segment(&mut self, segment: (bool, String)) {
        if segment.1.is_empty() {
            return;
        }
        self.emitted = true;
        self.segments.push(segment);
    }
}

async fn aggregate_response(call: RelayCall, model: Option<String>) -> Response {
    let RelayCall { mut rx, turn, .. } = call;
    let mut think = ThinkSplitter::new();
    let mut gathered = Gathered::default();
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content } => {
                for segment in think.push(&content) {
                    gathered.push_segment(segment);
                }
            }
            StreamEvent::Reasoning(trace) => match trace {
                ReasoningTrace::Signed { blocks } => {
                    gathered.saw_signed = true;
                    gathered.signatures = blocks;
                }
                // Already in the segments through the token stream.
                ReasoningTrace::Plain { .. } => {}
                ReasoningTrace::Encrypted { items } => {
                    if !items.is_empty() {
                        warn!(
                            "anthropic relay: {} encrypted reasoning item(s) have no Anthropic block to ride; they are not sent (documented limitation)",
                            items.len()
                        );
                    }
                }
            },
            StreamEvent::ToolCalls(calls) => {
                gathered.had_tool_calls = true;
                gathered.emitted = true;
                gathered.tool_calls.extend(calls);
            }
            StreamEvent::ToolCallDelta { .. } => {}
            StreamEvent::CacheUsage { read, written } => {
                gathered.cached = read;
                gathered.cache_written = written;
            }
            StreamEvent::Usage(_) | StreamEvent::CacheDiagnostics(_) => {}
            StreamEvent::Done {
                tokens_predicted,
                tokens_evaluated,
                finish_reason,
                ..
            } => {
                gathered.predicted = tokens_predicted;
                gathered.evaluated = tokens_evaluated;
                gathered.finish_reason = finish_reason;
                gathered.saw_done = true;
            }
            StreamEvent::Error { message } => gathered.failed = Some(message),
        }
    }
    gathered.cancelled = turn.cancel_token().is_cancelled();
    drop(turn);
    for segment in think.finish() {
        gathered.push_segment(segment);
    }

    if let Some(message) = gathered.failed {
        return provider_refusal(&message);
    }
    if !gathered.saw_done {
        return provider_refusal(
            "the provider's stream ended without an ending (no message_delta): the answer is cut, not finished",
        );
    }
    let reason = match ending(
        gathered.emitted,
        gathered.had_tool_calls,
        gathered.cancelled,
        gathered.finish_reason.as_deref(),
    ) {
        Ending::Stop(reason) => reason,
        Ending::Error(message) => return provider_refusal(&message),
    };

    // Content blocks in arrival order: consecutive segments of one kind merge
    // into one block, then the tool calls.
    let mut content: Vec<Value> = Vec::new();
    for (is_thinking, text) in &gathered.segments {
        let want = if *is_thinking { "thinking" } else { "text" };
        let merge = content
            .last()
            .is_some_and(|block| block["type"].as_str() == Some(want));
        if merge {
            let last = content.last_mut().expect("just checked");
            let key = if *is_thinking { "thinking" } else { "text" };
            let combined = format!("{}{}", last[key].as_str().unwrap_or_default(), text);
            last[key] = json!(combined);
        } else if *is_thinking {
            content.push(json!({"type": "thinking", "thinking": text}));
        } else {
            content.push(json!({"type": "text", "text": text}));
        }
    }
    // Signatures attach only when they line up one-to-one with the thinking
    // blocks; otherwise they are named in the log and not sent.
    let thinking_count = content
        .iter()
        .filter(|block| block["type"].as_str() == Some("thinking"))
        .count();
    if gathered.saw_signed && !gathered.signatures.is_empty() {
        if thinking_count == gathered.signatures.len() {
            let mut signatures = gathered.signatures.iter();
            for block in content
                .iter_mut()
                .filter(|block| block["type"].as_str() == Some("thinking"))
            {
                let signature = signatures.next().expect("counts matched");
                if let Some(data) = &signature.redacted_data {
                    *block = json!({"type": "redacted_thinking", "data": data});
                } else if !signature.signature.is_empty() {
                    block["signature"] = json!(signature.signature);
                }
            }
        } else {
            warn!(
                "anthropic relay: {} signed thinking block(s) for {thinking_count} thinking block(s) in the answer; the signatures are not attached (documented limitation)",
                gathered.signatures.len()
            );
        }
    }
    for call in &gathered.tool_calls {
        content.push(json!({
            "type": "tool_use",
            "id": call.id,
            "name": call.name,
            "input": call.arguments,
        }));
    }

    Json(json!({
        "id": format!("msg_{}", uuid::Uuid::new_v4().simple()),
        "type": "message",
        "role": "assistant",
        "model": model.unwrap_or_default(),
        "content": content,
        "stop_reason": reason,
        "stop_sequence": null,
        "usage": usage_object(gathered.cached, gathered.cache_written, gathered.evaluated, gathered.predicted),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_results_image_and_text_wait_for_every_result() {
        let request = translate(&json!({"model": "p/m", "messages": [
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "a", "name": "read", "input": {}},
                {"type": "tool_use", "id": "b", "name": "read", "input": {}}]},
            {"role": "user", "content": [
                {"type": "text", "text": "mira"},
                {"type": "tool_result", "tool_use_id": "a", "content": [
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}}]},
                {"type": "tool_result", "tool_use_id": "b", "content": [{"type": "document"}]}]}
        ]}))
        .unwrap();
        let roles: Vec<&str> = request.messages.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["assistant", "tool", "tool", "user"]);
        assert!(request.messages[1].content.contains("image"), "the model is told");
        assert!(request.messages[2].content.contains("'document'"), "and told what is missing");
        let last = format!("{:?}", request.messages[3]);
        assert!(last.contains("mira") && last.contains("data:image/png;base64,QUJD"), "{last}");
    }

    #[test]
    fn stop_sequences_are_refused_by_name() {
        let body = |stops: Value| json!({"model": "p/m", "messages": [], "stop_sequences": stops});
        let error = translate(&body(json!(["FIN"]))).err().expect("refused");
        assert!(error.contains("stop_sequences"), "{error}");
        assert!(translate(&body(json!([]))).is_ok(), "an empty list asks for nothing");
    }
    use crate::relay_test_support::{error_response, sse_response, spawn_upstream, TestServer};
    use axum::body::to_bytes;
    use axum::http::{HeaderValue, Request};
    use axum::{middleware, routing::post, Router};
    use tower::ServiceExt;

    /// One text answer in two chunks, with the provider's own usage.
    const TEXT_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hola \"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"mundo\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );

    /// Two tool calls in parallel, the second one's arguments split across
    /// two fragments.
    const TWO_CALLS_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"/a\\\"}\"}},{\"index\":1,\"id\":\"call_b\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"/b\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":15}}\n\n",
        "data: [DONE]\n\n",
    );

    /// Reasoning, then the answer: the provider client wraps the reasoning in
    /// `<think>` tokens, which is what the splitter reads back out.
    const REASONING_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Voy a mirar \"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"el archivo\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Listo\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    );

    /// A token, then an error frame inside the 200: the provider failed half
    /// way through the answer.
    const MID_STREAM_ERROR_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Algo \"},\"finish_reason\":null}]}\n\n",
        "data: {\"error\":{\"message\":\"upstream exploded\",\"type\":\"server_error\"}}\n\n",
    );

    /// The answer cut by the output limit.
    const LENGTH_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cortado\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n",
    );

    /// Usage with a cache read: 100 prompt tokens, 40 of them cached.
    const CACHED_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":4,\"prompt_tokens_details\":{\"cached_tokens\":40}}}\n\n",
        "data: [DONE]\n\n",
    );

    /// The smallest PNG `sniff_image_mime` accepts, base64'd.
    const TINY_PNG_B64: &str = "iVBORw0KGgoAAAAASUVORK5CYII=";

    fn bearer_headers(server: &TestServer) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {}", server.bearer)).expect("a header"),
        );
        headers
    }

    /// Call the handler directly, with a bearer credential.
    async fn call(server: &TestServer, body: Value) -> Response {
        relay_messages(
            State(Arc::clone(&server.state)),
            bearer_headers(server),
            Bytes::from(body.to_string()),
        )
        .await
    }

    async fn body_string(response: Response) -> String {
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the body reads");
        String::from_utf8_lossy(&bytes).to_string()
    }

    async fn body_json(response: Response) -> Value {
        serde_json::from_str(&body_string(response).await).expect("a JSON body")
    }

    /// The SSE frames of a streaming answer: `(event name, data)` in order.
    fn frames(raw: &str) -> Vec<(String, Value)> {
        raw.split("\n\n")
            .filter(|chunk| !chunk.trim().is_empty())
            .map(|chunk| {
                let mut event = String::new();
                let mut data = String::new();
                for line in chunk.lines() {
                    if let Some(rest) = line.strip_prefix("event: ") {
                        event = rest.to_string();
                    }
                    if let Some(rest) = line.strip_prefix("data: ") {
                        data = rest.to_string();
                    }
                }
                (
                    event,
                    serde_json::from_str(&data).unwrap_or(Value::Null),
                )
            })
            .collect()
    }

    fn event_names(frames: &[(String, Value)]) -> Vec<&str> {
        frames.iter().map(|(name, _)| name.as_str()).collect()
    }

    fn text_request(stream: bool) -> Value {
        json!({
            "model": "fake/fake-model",
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "hola"}],
            "stream": stream,
        })
    }

    #[tokio::test]
    async fn streaming_text_speaks_the_anthropic_sequence() {
        let upstream = spawn_upstream(vec![sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["content-type"].to_str().unwrap(),
            "text/event-stream"
        );
        let frames = frames(&body_string(response).await);

        // The exact sequence, because the sequence is the contract.
        assert_eq!(
            event_names(&frames),
            vec![
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ]
        );
        assert_eq!(frames[0].1["message"]["role"], "assistant");
        assert_eq!(frames[0].1["message"]["model"], "fake/fake-model");
        assert_eq!(frames[1].1["content_block"]["type"], "text");
        assert_eq!(frames[2].1["delta"]["type"], "text_delta");
        assert_eq!(frames[2].1["delta"]["text"], "Hola ");
        assert_eq!(frames[3].1["delta"]["text"], "mundo");
        assert_eq!(frames[5].1["delta"]["stop_reason"], "end_turn");
        assert_eq!(frames[5].1["usage"]["input_tokens"], 11);
        assert_eq!(frames[5].1["usage"]["output_tokens"], 2);

        // What the provider was asked: the resolved model and the turn.
        let sent = upstream.bodies();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["model"], "fake-model");
        assert!(
            sent[0].to_string().contains("hola"),
            "the user turn reaches the provider: {}",
            sent[0]
        );
    }

    #[tokio::test]
    async fn aggregate_text_returns_one_message() {
        let upstream = spawn_upstream(vec![sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        // No `stream` key: the format's default is a single JSON answer.
        let mut request = text_request(false);
        request.as_object_mut().unwrap().remove("stream");
        let response = call(&server, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;

        assert_eq!(body["type"], "message");
        assert_eq!(body["role"], "assistant");
        assert_eq!(body["model"], "fake/fake-model");
        assert_eq!(body["content"][0]["type"], "text");
        assert_eq!(body["content"][0]["text"], "Hola mundo");
        assert_eq!(body["stop_reason"], "end_turn");
        assert_eq!(body["usage"]["input_tokens"], 11);
        assert_eq!(body["usage"]["output_tokens"], 2);
    }

    #[tokio::test]
    async fn two_parallel_tool_calls_round_trip() {
        let upstream =
            spawn_upstream(vec![sse_response(TWO_CALLS_SSE), sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        // 1. The answer carries both calls as tool_use blocks.
        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "max_tokens": 64,
                "messages": [{"role": "user", "content": "mira /a y /b"}],
                "tools": [{"type": "custom", "name": "read_file", "description": "Read a file",
                           "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}}],
                "stream": true,
            }),
        )
        .await;
        let frames = frames(&body_string(response).await);
        let starts: Vec<&Value> = frames
            .iter()
            .filter(|(name, _)| name == "content_block_start")
            .map(|(_, data)| data)
            .collect();
        let tool_blocks: Vec<&&Value> = starts
            .iter()
            .filter(|data| data["content_block"]["type"] == "tool_use")
            .collect();
        assert_eq!(tool_blocks.len(), 2, "two calls, two blocks: {frames:?}");
        assert_eq!(tool_blocks[0]["content_block"]["id"], "call_a");
        assert_eq!(tool_blocks[1]["content_block"]["id"], "call_b");
        let deltas: Vec<&Value> = frames
            .iter()
            .filter(|(name, data)| name == "content_block_delta" && data["delta"]["type"] == "input_json_delta")
            .map(|(_, data)| data)
            .collect();
        assert_eq!(deltas.len(), 2);
        assert_eq!(deltas[0]["delta"]["partial_json"], "{\"path\":\"/a\"}");
        assert_eq!(deltas[1]["delta"]["partial_json"], "{\"path\":\"/b\"}");
        let last = frames.last().expect("a terminal frame");
        // message_delta precedes message_stop.
        let message_delta = frames
            .iter()
            .find(|(name, _)| name == "message_delta")
            .expect("a message_delta");
        assert_eq!(message_delta.1["delta"]["stop_reason"], "tool_use");
        assert_eq!(last.0, "message_stop");

        // 2. The client replays the calls and their results; the provider
        //    must receive them in its own shape.
        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "max_tokens": 64,
                "messages": [
                    {"role": "user", "content": "mira /a y /b"},
                    {"role": "assistant", "content": [
                        {"type": "tool_use", "id": "call_a", "name": "read_file", "input": {"path": "/a"}},
                        {"type": "tool_use", "id": "call_b", "name": "read_file", "input": {"path": "/b"}}
                    ]},
                    {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": "call_a", "content": "AAA"},
                        {"type": "tool_result", "tool_use_id": "call_b", "content": "BBB"}
                    ]}
                ],
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = body_json(response).await;

        let sent = upstream.bodies();
        assert_eq!(sent.len(), 2);
        let messages = sent[1]["messages"].as_array().expect("messages");
        let assistant = messages
            .iter()
            .find(|m| m["role"] == "assistant")
            .expect("the assistant turn reaches the provider");
        assert_eq!(assistant["tool_calls"][0]["id"], "call_a");
        assert_eq!(assistant["tool_calls"][1]["id"], "call_b");
        assert_eq!(
            assistant["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"/a\"}"
        );
        let results: Vec<&Value> = messages
            .iter()
            .filter(|m| m["role"] == "tool")
            .collect();
        assert_eq!(results.len(), 2, "both results travel: {messages:?}");
        assert_eq!(results[0]["tool_call_id"], "call_a");
        assert_eq!(results[0]["content"], "AAA");
        assert_eq!(results[1]["tool_call_id"], "call_b");
        assert_eq!(results[1]["content"], "BBB");
    }

    #[tokio::test]
    async fn an_image_block_reaches_the_upstream() {
        let upstream = spawn_upstream(vec![sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "max_tokens": 64,
                "messages": [{"role": "user", "content": [
                    {"type": "text", "text": "mira esto"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": TINY_PNG_B64}}
                ]}],
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = body_json(response).await;

        let sent = upstream.bodies();
        let parts = sent[0]["messages"][0]["content"]
            .as_array()
            .expect("content parts");
        let image = parts
            .iter()
            .find(|part| part["type"] == "image_url")
            .expect("the image travels as an image_url part");
        assert!(
            image["image_url"]["url"]
                .as_str()
                .unwrap_or_default()
                .starts_with("data:image/png;base64,"),
            "the inline image reaches the provider: {image}"
        );
    }

    #[tokio::test]
    async fn a_provider_error_before_the_stream_is_an_http_error() {
        let upstream =
            spawn_upstream(vec![error_response(500, "{\"error\":\"boom\"}")]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_ne!(
            response.headers()["content-type"].to_str().unwrap(),
            "text/event-stream",
            "a refusal before the stream is an HTTP error, not a 200 stream"
        );
        let body = body_json(response).await;
        assert_eq!(body["type"], "error");
        assert_eq!(body["error"]["type"], "api_error");
        assert!(
            !body["error"]["message"].as_str().unwrap_or_default().is_empty(),
            "the refusal says what happened: {body}"
        );
    }

    #[tokio::test]
    async fn a_provider_error_mid_stream_is_an_error_event() {
        let upstream = spawn_upstream(vec![sse_response(MID_STREAM_ERROR_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let frames = frames(&body_string(response).await);
        assert_eq!(
            event_names(&frames),
            vec![
                "message_start",
                "content_block_start",
                "content_block_delta",
                "error",
            ]
        );
        let error = frames.last().expect("the error frame");
        assert_eq!(error.1["type"], "error");
        assert!(
            error.1["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("upstream exploded"),
            "the provider's own words reach the client: {error:?}"
        );
    }

    #[tokio::test]
    async fn a_length_cut_maps_to_max_tokens() {
        let upstream =
            spawn_upstream(vec![sse_response(LENGTH_SSE), sse_response(LENGTH_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        let frames = frames(&body_string(response).await);
        let message_delta = frames
            .iter()
            .find(|(name, _)| name == "message_delta")
            .expect("a message_delta");
        assert_eq!(message_delta.1["delta"]["stop_reason"], "max_tokens");

        let response = call(&server, text_request(false)).await;
        let body = body_json(response).await;
        assert_eq!(body["stop_reason"], "max_tokens");
        assert_eq!(body["content"][0]["text"], "cortado");
    }

    #[tokio::test]
    async fn an_unknown_model_is_a_404_that_names_it() {
        let upstream = spawn_upstream(vec![]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(
            &server,
            json!({
                "model": "ghost/nada",
                "messages": [{"role": "user", "content": "hola"}],
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = body_json(response).await;
        assert_eq!(body["error"]["type"], "not_found_error");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("ghost"),
            "the refusal names the pair that did not resolve: {body}"
        );
        // Nothing reached any provider.
        assert!(upstream.bodies().is_empty());

        // No model at all is the caller's mistake, not a missing pair.
        let response = call(
            &server,
            json!({"messages": [{"role": "user", "content": "hola"}]}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert_eq!(body["error"]["type"], "invalid_request_error");
    }

    #[tokio::test]
    async fn a_hosted_tool_is_refused_by_name() {
        let upstream = spawn_upstream(vec![]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "messages": [{"role": "user", "content": "hola"}],
                "tools": [{"type": "web_search_20250305", "name": "web_search"}],
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert_eq!(body["error"]["type"], "invalid_request_error");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("web_search_20250305"),
            "the refusal names what cannot be translated: {body}"
        );
    }

    #[tokio::test]
    async fn an_image_url_source_is_refused() {
        let upstream = spawn_upstream(vec![]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "messages": [{"role": "user", "content": [
                    {"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}}
                ]}],
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("base64"),
            "the refusal says what is accepted instead: {body}"
        );
    }

    #[tokio::test]
    async fn cache_read_tokens_are_reported_apart_from_input_tokens() {
        let upstream = spawn_upstream(vec![sse_response(CACHED_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        let frames = frames(&body_string(response).await);
        let message_delta = frames
            .iter()
            .find(|(name, _)| name == "message_delta")
            .expect("a message_delta");
        // Anthropic counts input_tokens WITHOUT the cache read; the provider's
        // total (100) includes it, so the read (40) is subtracted and reported
        // in its own field.
        assert_eq!(message_delta.1["usage"]["input_tokens"], 60);
        assert_eq!(message_delta.1["usage"]["cache_read_input_tokens"], 40);
        assert_eq!(message_delta.1["usage"]["output_tokens"], 4);
    }

    #[tokio::test]
    async fn reasoning_arrives_as_thinking_blocks_before_the_text() {
        let upstream = spawn_upstream(vec![sse_response(REASONING_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        let frames = frames(&body_string(response).await);
        assert_eq!(
            event_names(&frames),
            vec![
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ]
        );
        assert_eq!(frames[1].1["content_block"]["type"], "thinking");
        assert_eq!(frames[2].1["delta"]["type"], "thinking_delta");
        assert_eq!(frames[2].1["delta"]["thinking"], "Voy a mirar ");
        assert_eq!(frames[3].1["delta"]["thinking"], "el archivo");
        assert_eq!(frames[5].1["content_block"]["type"], "text");
        assert_eq!(frames[6].1["delta"]["type"], "text_delta");
        assert_eq!(frames[6].1["delta"]["text"], "Listo");
        // No signature is invented for thinking that arrived without one.
        assert!(
            !frames
                .iter()
                .any(|(_, data)| data["delta"]["type"] == "signature_delta"),
            "a signature is never invented: {frames:?}"
        );
    }

    #[tokio::test]
    async fn count_tokens_estimates_without_calling_a_model() {
        let upstream = spawn_upstream(vec![]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = count_tokens(
            State(Arc::clone(&server.state)),
            bearer_headers(&server),
            Bytes::from(
                json!({
                    "model": "fake/fake-model",
                    "messages": [{"role": "user", "content": "hola, ¿cómo estás?"}]
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert!(
            body["input_tokens"].as_u64().unwrap_or(0) > 0,
            "a local estimate, never a model call: {body}"
        );
        assert!(
            upstream.bodies().is_empty(),
            "counting tokens calls no provider"
        );

        // The pair is still validated.
        let response = count_tokens(
            State(Arc::clone(&server.state)),
            bearer_headers(&server),
            Bytes::from(
                json!({
                    "model": "ghost/nada",
                    "messages": [{"role": "user", "content": "hola"}]
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    // ── The credential ────────────────────────────────────────────────────────

    /// The real middleware over the three relay routes, which is where the
    /// credential is actually checked.
    fn auth_router(server: &TestServer) -> Router {
        Router::new()
            .route("/v1/messages", post(relay_messages))
            .route(
                "/v1/responses",
                post(crate::relay_responses::relay_responses),
            )
            .route("/v1/chat/completions", post(|| async { "ok" }))
            .layer(middleware::from_fn_with_state(
                Arc::clone(&server.accounts),
                crate::api_auth::require_token,
            ))
            .with_state(Arc::clone(&server.state))
    }

    async fn post_router(app: Router, uri: &str, body: Value, headers: &[(&str, String)]) -> Response {
        let mut builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        for (name, value) in headers {
            builder = builder.header(*name, value);
        }
        let request = builder
            .body(axum::body::Body::from(body.to_string()))
            .expect("the request builds");
        app.oneshot(request).await.expect("the router answers")
    }

    #[tokio::test]
    async fn no_credential_is_refused_in_each_formats_own_shape() {
        let upstream = spawn_upstream(vec![]).await;
        let server = TestServer::start(&upstream.base_url).await;
        let app = auth_router(&server);

        let response = post_router(app.clone(), "/v1/messages", text_request(false), &[]).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = body_json(response).await;
        assert_eq!(body["type"], "error", "the Anthropic shape: {body}");
        assert_eq!(body["error"]["type"], "authentication_error");

        let response = post_router(
            app.clone(),
            "/v1/responses",
            json!({"model": "fake/fake-model", "input": "hola"}),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = body_json(response).await;
        assert!(
            body["error"]["message"].is_string(),
            "the OpenAI shape: {body}"
        );

        // And the route that has always been here keeps its bare status.
        let response = post_router(
            app,
            "/v1/chat/completions",
            json!({"model": "fake/fake-model", "messages": []}),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn x_api_key_is_accepted_only_on_the_messages_routes() {
        let upstream =
            spawn_upstream(vec![sse_response(TEXT_SSE), sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;
        let app = auth_router(&server);
        let key = ("x-api-key", server.api_key.clone());
        let bearer = ("authorization", format!("Bearer {}", server.bearer));

        // x-api-key opens /v1/messages…
        let response = post_router(app.clone(), "/v1/messages", text_request(false), &[key.clone()]).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "the same account check as a bearer, in the header Anthropic sends"
        );

        // …and the bearer still does.
        let response = post_router(app.clone(), "/v1/messages", text_request(false), &[bearer]).await;
        assert_eq!(response.status(), StatusCode::OK);

        // …but it is ignored everywhere else: no second door.
        let response = post_router(
            app.clone(),
            "/v1/responses",
            json!({"model": "fake/fake-model", "input": "hola"}),
            &[key.clone()],
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = post_router(
            app,
            "/v1/chat/completions",
            json!({"model": "fake/fake-model", "messages": []}),
            &[key],
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    // ── Translation units ─────────────────────────────────────────────────────

    #[test]
    fn tool_choice_is_translated_to_the_openai_shape() {
        let body = json!({
            "model": "fake/fake-model",
            "messages": [{"role": "user", "content": "hola"}],
            "tool_choice": {"type": "any"},
        });
        let request = translate(&body).expect("it translates");
        assert_eq!(request.tool_choice, Some(json!("required")));

        let body = json!({
            "model": "fake/fake-model",
            "messages": [{"role": "user", "content": "hola"}],
            "tool_choice": {"type": "tool", "name": "read_file"},
        });
        let request = translate(&body).expect("it translates");
        assert_eq!(
            request.tool_choice,
            Some(json!({"type": "function", "function": {"name": "read_file"}}))
        );

        let body = json!({
            "model": "fake/fake-model",
            "messages": [{"role": "user", "content": "hola"}],
            "tool_choice": {"type": "none"},
        });
        assert!(translate(&body).is_err(), "an unknown directive is named");
    }

    #[test]
    fn signed_thinking_is_kept_verbatim_and_unsigned_flattens_to_text() {
        let signed = json!({
            "model": "fake/fake-model",
            "messages": [
                {"role": "user", "content": "hola"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "pienso", "signature": "sig-1"}
                ]},
            ],
        });
        let request = translate(&signed).expect("it translates");
        match request.messages[1].reasoning_trace.as_ref() {
            Some(ReasoningTrace::Signed { blocks }) => {
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].signature, "sig-1");
                assert_eq!(blocks[0].thinking, "pienso");
            }
            other => panic!("signed thinking stays signed: {other:?}"),
        }

        let unsigned = json!({
            "model": "fake/fake-model",
            "messages": [
                {"role": "user", "content": "hola"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "pienso"}
                ]},
            ],
        });
        let request = translate(&unsigned).expect("it translates");
        match request.messages[1].reasoning_trace.as_ref() {
            Some(ReasoningTrace::Plain { text }) => assert_eq!(text, "pienso"),
            other => panic!("unsigned thinking flattens to plain text: {other:?}"),
        }
    }

    #[test]
    fn system_blocks_and_cache_control_are_accepted() {
        let body = json!({
            "model": "fake/fake-model",
            "system": [
                {"type": "text", "text": "Eres un asistente", "cache_control": {"type": "ephemeral"}},
                {"type": "text", "text": "Responde breve"}
            ],
            "messages": [{"role": "user", "content": "hola"}],
            "metadata": {"user_id": "someone"},
        });
        let request = translate(&body).expect("cache_control and metadata do not break it");
        assert_eq!(request.system, "Eres un asistente\n\nResponde breve");
    }
}
