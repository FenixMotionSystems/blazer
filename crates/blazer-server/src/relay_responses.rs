//! `POST /v1/responses` — the OpenAI Responses format, spoken AROUND the
//! relay's one path (`relay::run_relay_call`): same provider and model
//! resolution, retries, spending ledger, cache note, cancellation on
//! disconnect and 128 MB body limit as `/v1/chat/completions`. This module
//! only translates the request in and the answer out.
//!
//! The model is named the way the relay has always named it:
//! `provider/model`. A pair that does not resolve is an error, never another
//! model in its place. The credential is the account's bearer token.
//!
//! This relay stores nothing: `previous_response_id` and `store: true` are
//! refused with a sentence that says so, because a stored response is a
//! promise this server does not keep.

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
    ReasoningTrace, StreamEvent,
};
use blazer_common::provider_error::{classify, ProviderErrorKind};
use futures::{stream, Stream};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tracing::warn;

use crate::relay::{
    parse_tool_arguments_relayed, run_relay_call, splice_attempt, turn_state_cell_for, RelayCall,
    RelayCallRequest, RelayResolveError, RelayTurn, ThinkSplitter,
};
use crate::AppState;

/// The error body every refusal on this format speaks: OpenAI's own
/// `{"error":{"message":…,"type":…}}` shape.
pub(crate) fn error_body(kind: &str, message: &str) -> Value {
    json!({
        "error": { "message": message, "type": kind, "param": null, "code": null }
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
        _ => refusal(StatusCode::BAD_GATEWAY, "server_error", message),
    }
}

/// A route that did not resolve: the caller named a pair that does not
/// exist, or the backend itself is broken.
fn resolve_refusal(error: RelayResolveError) -> Response {
    if error.names_a_missing_pair {
        refusal(StatusCode::NOT_FOUND, "not_found_error", &error.message)
    } else {
        refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            &format!("backend unavailable: {}", error.message),
        )
    }
}

/// The request once translated: everything `run_relay_call` needs, plus the
/// model name to echo back in the answer.
struct ResponsesRequest {
    model: Option<String>,
    system: String,
    messages: Vec<ChatMessage>,
    tools: Option<Vec<NativeToolDef>>,
    tool_choice: Option<Value>,
    stream: bool,
    temperature: Option<f32>,
    top_p: Option<f32>,
    max_tokens: Option<u32>,
    reasoning_effort: Option<String>,
    session_id: Option<String>,
    session_parent: Option<String>,
    call_kind: CallKind,
    turn_state_token: Option<String>,
}

/// `POST /v1/responses`.
pub async fn relay_responses(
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
        return refusal(StatusCode::BAD_REQUEST, "invalid_request_error", "no input");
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

fn relay_request(request: ResponsesRequest) -> RelayCallRequest {
    RelayCallRequest {
        provider_id: None,
        model: request.model,
        session_id: request.session_id,
        session_parent: request.session_parent,
        book_as: Some("api:/v1/responses"),
        call_kind: request.call_kind,
        turn_state: turn_state_cell_for(request.turn_state_token.as_deref()),
        input: ChatInput {
            system: request.system,
            messages: request.messages,
            tools: request.tools,
            tool_choice: request.tool_choice,
            temperature: request.temperature,
            top_p: request.top_p,
            max_tokens: request.max_tokens,
            reasoning_effort: request.reasoning_effort,
            ..Default::default()
        },
        // Nothing rides the raw passthrough layer on this format: its keys
        // are Responses', not the provider's.
        extra: Default::default(),
    }
}

// ── Request translation ──────────────────────────────────────────────────────

/// Reasoning items waiting for the assistant turn they belong to.
///
/// Sealed items (with `encrypted_content`) are the replayable half and win
/// over plain summary text, the same preference the provider clients have.
#[derive(Default)]
struct PendingReasoning {
    sealed: Vec<Value>,
    plain: Vec<String>,
}

impl PendingReasoning {
    fn take_trace(&mut self) -> Option<ReasoningTrace> {
        if !self.sealed.is_empty() {
            return Some(ReasoningTrace::Encrypted {
                items: std::mem::take(&mut self.sealed),
            });
        }
        let text = std::mem::take(&mut self.plain).join("\n\n");
        (!text.is_empty()).then_some(ReasoningTrace::Plain { text })
    }

    fn is_empty(&self) -> bool {
        self.sealed.is_empty() && self.plain.is_empty()
    }
}

/// Translate the Responses request into the relay's provider-agnostic parts.
///
/// `Err` carries the sentence the refusal speaks, and it always NAMES what
/// could not be translated: nothing is dropped silently. Keys this format
/// does not declare (`metadata`, `text`, `parallel_tool_calls`, …) are
/// accepted and ignored — they are Responses', not the provider's, so they
/// never travel upstream.
fn translate(body: &Value) -> Result<ResponsesRequest, String> {
    // This relay stores nothing, and says so instead of pretending.
    if let Some(id) = body
        .get("previous_response_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return Err(format!(
            "previous_response_id '{id}' is not supported: this relay does not store responses; send the full `input` with every request"
        ));
    }
    if body.get("store").and_then(Value::as_bool) == Some(true) {
        return Err(
            "store: true is not supported: this relay does not store responses; send the full `input` with every request"
                .to_string(),
        );
    }

    // A caller that asked for JSON parses the answer as JSON: say no instead of
    // sending back prose.
    if let Some(kind) = body
        .pointer("/text/format/type")
        .and_then(Value::as_str)
        .filter(|kind| *kind != "text")
    {
        return Err(format!("text.format '{kind}' cannot be relayed: only 'text' is accepted"));
    }

    let mut system_parts: Vec<String> = Vec::new();
    if let Some(instructions) = body.get("instructions").and_then(Value::as_str) {
        if !instructions.trim().is_empty() {
            system_parts.push(instructions.to_string());
        }
    }
    let messages = translate_input(body.get("input"), &mut system_parts)?;

    let reasoning_effort = body
        .get("reasoning")
        .and_then(|reasoning| reasoning.get("effort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(str::to_string);

    Ok(ResponsesRequest {
        model: text_field(body, "model"),
        system: system_parts.join("\n\n"),
        messages,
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
        max_tokens: body
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .map(|v| v as u32),
        reasoning_effort,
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

/// What the model reads where an image could not travel.
const IMAGE_NOT_SENT: &str =
    "[image attached, but not inline (data:image/…;base64,…): it was not sent to the model]";

/// The images tool results carried, as one user turn after all of them.
fn flush_result_images(images: &mut Vec<ImageAttachment>, turns: &mut Vec<ChatMessage>) {
    if !images.is_empty() {
        turns.push(ChatMessage::with_images("user", "", std::mem::take(images)));
    }
}

fn translate_input(
    input: Option<&Value>,
    system_parts: &mut Vec<String>,
) -> Result<Vec<ChatMessage>, String> {
    match input {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(text)) => Ok(vec![ChatMessage::text("user", text.clone())]),
        Some(Value::Array(items)) => {
            let mut turns: Vec<ChatMessage> = Vec::new();
            let mut pending = PendingReasoning::default();
            let mut pending_calls: Vec<NativeToolCall> = Vec::new();
            let mut result_images: Vec<ImageAttachment> = Vec::new();
            for (position, item) in items.iter().enumerate() {
                let kind = item.get("type").and_then(Value::as_str);
                if kind != Some("function_call_output") {
                    flush_result_images(&mut result_images, &mut turns);
                }
                match kind {
                    // The bare {role, content} form is what this relay's own
                    // provider client builds, so it is accepted beside the
                    // canonical {type: "message", …}.
                    Some("message") => {
                        flush_calls(&mut pending_calls, &mut pending, &mut turns);
                        translate_message_item(item, position, system_parts, &mut turns, &mut pending)?;
                    }
                    None if item.get("role").is_some() => {
                        flush_calls(&mut pending_calls, &mut pending, &mut turns);
                        translate_message_item(item, position, system_parts, &mut turns, &mut pending)?;
                    }
                    None => {
                        return Err(format!(
                            "input item {position} has no type and no role: it cannot be translated"
                        ))
                    }
                    Some("function_call") => {
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_string();
                        if name.is_empty() {
                            return Err(format!(
                                "input item {position}: function_call without a name"
                            ));
                        }
                        let arguments = match item.get("arguments") {
                            Some(Value::String(raw)) => {
                                parse_tool_arguments_relayed(raw, &name)
                            }
                            Some(other) => other.clone(),
                            None => json!({}),
                        };
                        pending_calls.push(NativeToolCall {
                            id: item
                                .get("call_id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            name,
                            arguments,
                        });
                    }
                    Some("function_call_output") => {
                        flush_calls(&mut pending_calls, &mut pending, &mut turns);
                        let output = match item.get("output") {
                            Some(Value::String(text)) => text.clone(),
                            Some(Value::Array(parts)) => {
                                let mut texts = Vec::new();
                                for part in parts {
                                    let part_kind =
                                        part.get("type").and_then(Value::as_str).unwrap_or_default();
                                    match part_kind {
                                        "input_text" | "output_text" | "text" => {
                                            if let Some(text) =
                                                part.get("text").and_then(Value::as_str)
                                            {
                                                texts.push(text.to_string());
                                            }
                                        }
                                        "input_image" => match part
                                            .get("image_url")
                                            .and_then(Value::as_str)
                                            .and_then(inline_image)
                                        {
                                            Some(image) => {
                                                result_images.push(image);
                                                texts.push("[image: see the message after the tool results]".to_string());
                                            }
                                            None => texts.push(IMAGE_NOT_SENT.to_string()),
                                        },
                                        other => texts.push(format!(
                                            "[a '{other}' part was here; it could not be relayed]"
                                        )),
                                    }
                                }
                                texts.join("\n")
                            }
                            None | Some(Value::Null) => String::new(),
                            Some(other) => other.to_string(),
                        };
                        turns.push(ChatMessage::tool_result(
                            item.get("call_id")
                                .and_then(Value::as_str)
                                .unwrap_or_default(),
                            output,
                        ));
                    }
                    Some("reasoning") => {
                        let sealed = item
                            .get("encrypted_content")
                            .and_then(Value::as_str)
                            .filter(|blob| !blob.is_empty());
                        if sealed.is_some() {
                            // Verbatim: the blob is opaque, and re-serialising
                            // it is how it stops decrypting on the other side.
                            pending.sealed.push(item.clone());
                        } else {
                            // Summary-only item: the visible half, kept as
                            // plain text so the thinking still reaches the
                            // next turn. A shell with neither carries nothing.
                            let summary = item
                                .get("summary")
                                .and_then(Value::as_array)
                                .map(|parts| {
                                    parts
                                        .iter()
                                        .filter_map(|part| {
                                            part.get("text").and_then(Value::as_str)
                                        })
                                        .collect::<Vec<_>>()
                                        .join("\n\n")
                                })
                                .unwrap_or_default();
                            if !summary.trim().is_empty() {
                                pending.plain.push(summary);
                            }
                        }
                    }
                    Some(other) => {
                        return Err(format!(
                            "input item {position} of type '{other}' cannot be relayed: provider-hosted tools and built-in items are not supported"
                        ))
                    }
                }
            }
            flush_result_images(&mut result_images, &mut turns);
            flush_calls(&mut pending_calls, &mut pending, &mut turns);
            // Reasoning that arrived after its turn (this relay's own output
            // can put it there): it attaches to the last assistant turn.
            if !pending.is_empty() {
                let attached = turns
                    .iter_mut()
                    .rev()
                    .find(|message| message.role == "assistant")
                    .filter(|message| message.reasoning_trace.is_none())
                    .map(|message| message.reasoning_trace = pending.take_trace());
                if attached.is_none() && !pending.is_empty() {
                    warn!(
                        "responses relay: reasoning items with no assistant turn to attach to are not replayed"
                    );
                }
            }
            Ok(turns)
        }
        Some(_) => Err("`input` must be a string or a list of items".to_string()),
    }
}

/// Group the calls collected so far into the assistant turn that made them.
fn flush_calls(
    pending_calls: &mut Vec<NativeToolCall>,
    pending: &mut PendingReasoning,
    turns: &mut Vec<ChatMessage>,
) {
    if pending_calls.is_empty() {
        return;
    }
    let mut message = ChatMessage::assistant_tool_calls("", std::mem::take(pending_calls));
    message.reasoning_trace = pending.take_trace();
    turns.push(message);
}

fn translate_message_item(
    item: &Value,
    position: usize,
    system_parts: &mut Vec<String>,
    turns: &mut Vec<ChatMessage>,
    pending: &mut PendingReasoning,
) -> Result<(), String> {
    let role = item
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut text_parts: Vec<String> = Vec::new();
    let mut images: Vec<ImageAttachment> = Vec::new();
    match item.get("content") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) => text_parts.push(text.clone()),
        Some(Value::Array(parts)) => {
            for part in parts {
                let part_kind = part
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match part_kind {
                    "input_text" | "output_text" | "text" => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            text_parts.push(text.to_string());
                        }
                    }
                    "input_image" => {
                        let url = part
                            .get("image_url")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        match inline_image(url) {
                            Some(attachment) => images.push(attachment),
                            None => text_parts.push(
                                IMAGE_NOT_SENT.to_string(),
                            ),
                        }
                    }
                    other => {
                        return Err(format!(
                            "input item {position}: content part type '{other}' cannot be translated"
                        ))
                    }
                }
            }
        }
        Some(_) => {
            return Err(format!(
                "input item {position}: content must be a string or a list of parts"
            ))
        }
    }
    let text = text_parts.join("\n");
    match role {
        "system" | "developer" => {
            if !text.trim().is_empty() {
                system_parts.push(text);
            }
        }
        "user" => {
            let message = if images.is_empty() {
                ChatMessage::text("user", text)
            } else {
                ChatMessage::with_images("user", text, images)
            };
            turns.push(message);
        }
        "assistant" => {
            let mut message = if images.is_empty() {
                ChatMessage::text("assistant", text)
            } else {
                ChatMessage::with_images("assistant", text, images)
            };
            message.reasoning_trace = pending.take_trace();
            turns.push(message);
        }
        other => {
            return Err(format!(
                "input item {position}: role '{other}' cannot be translated"
            ))
        }
    }
    Ok(())
}

/// An inline image as an attachment. Only `data:`: an attachment's path is
/// read from this machine's disk, and a caller must not get to name one.
fn inline_image(url: &str) -> Option<ImageAttachment> {
    let (mime_type, _) = url.strip_prefix("data:")?.split_once(";base64,")?;
    mime_type
        .starts_with("image/")
        .then(|| ImageAttachment {
            path: url.to_string(),
            mime_type: mime_type.to_string(),
        })
}

fn translate_tools(tools: Option<&Value>) -> Result<Option<Vec<NativeToolDef>>, String> {
    match tools {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(tools)) => {
            let mut defs = Vec::new();
            for tool in tools {
                // The Responses shape is flat: {type: "function", name,
                // description, parameters}.
                let kind = tool.get("type").and_then(Value::as_str).unwrap_or("function");
                if kind != "function" {
                    return Err(format!(
                        "tool type '{kind}' is hosted by the provider and cannot be relayed: send it as a function tool"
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
                        tool.get("parameters")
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

/// The directive strings pass through; the object form is translated to the
/// OpenAI Chat Completions shape the provider layer reads.
fn translate_tool_choice(choice: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(choice) = choice else {
        return Ok(None);
    };
    if choice.is_null() {
        return Ok(None);
    }
    if let Some(text) = choice.as_str() {
        return match text {
            "none" | "auto" | "required" => Ok(Some(json!(text))),
            other => Err(format!(
                "tool_choice '{other}' cannot be translated: expected 'none', 'auto', 'required' or an object"
            )),
        };
    }
    let kind = choice
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "function" => {
            let name = choice
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if name.is_empty() {
                return Err("tool_choice of type 'function' needs a name".to_string());
            }
            Ok(Some(json!({"type": "function", "function": {"name": name}})))
        }
        other => Err(format!(
            "tool_choice type '{other}' cannot be translated: expected 'function'"
        )),
    }
}

// ── Answer translation: the shared ending rule ───────────────────────────────

/// How an answer ends, in this format's words.
enum Ending {
    Completed,
    /// Cut short, with the reason `incomplete_details` carries.
    Incomplete(String),
    /// Cannot be presented as an answer at all: `response.failed`.
    Failed(String),
}

/// The one rule for how a provider's ending becomes a Responses ending,
/// shared by the streaming and the aggregated path so the two cannot drift.
///
/// Mirrors the chat wire's rule: a cancelled call is never a finished
/// answer, and an answer that never started is never a silent completion.
fn ending(
    emitted: bool,
    had_tool_calls: bool,
    cancelled: bool,
    provider_reason: Option<&str>,
) -> Ending {
    if cancelled {
        return Ending::Failed(
            "the call was cancelled before the provider answered: another answer for this \
             conversation started, or the surface stopped it"
                .to_string(),
        );
    }
    let reason = provider_reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty());
    match reason {
        Some("length") | Some("max_tokens") | Some("max_output_tokens") => {
            Ending::Incomplete("max_output_tokens".to_string())
        }
        Some("content_filter") => Ending::Incomplete("content_filter".to_string()),
        Some("stop") | Some("tool_calls") | Some("end_turn") | None
            if had_tool_calls || emitted =>
        {
            Ending::Completed
        }
        Some("interrupted") => Ending::Failed(
            "the provider interrupted the answer: what was streamed is cut, not finished"
                .to_string(),
        ),
        Some(other) if had_tool_calls || emitted => Ending::Failed(format!(
            "the provider ended the answer with a reason this format cannot express: {other}"
        )),
        Some(other) => Ending::Failed(format!(
            "the provider ended the answer with nothing: no text, no reasoning and no tool call (finish reason: {other})"
        )),
        None => Ending::Failed(
            "the provider ended the answer with nothing: no text, no reasoning and no tool call (finish reason not given)"
                .to_string(),
        ),
    }
}

/// The usage object, in the Responses accounting: `input_tokens` is the
/// provider's total and the cache read rides inside `input_tokens_details`.
fn usage_object(cached: Option<u64>, evaluated: usize, predicted: usize) -> Value {
    let mut usage = json!({
        "input_tokens": evaluated,
        "output_tokens": predicted,
        "total_tokens": evaluated + predicted,
    });
    if let Some(read) = cached {
        usage["input_tokens_details"] = json!({"cached_tokens": read});
    }
    usage
}

// ── Answer translation: streaming ────────────────────────────────────────────

/// One SSE frame.
fn frame(event: &str, payload: Value) -> String {
    format!("event: {event}\ndata: {payload}\n\n")
}

/// What the streamed answer has said so far.
struct StreamState {
    response_id: String,
    message_id: String,
    next_index: u64,
    /// The message item currently open (text streams into it).
    message_open: bool,
    message_index: u64,
    message_text: String,
    think: ThinkSplitter,
    /// Thinking text accumulated from the token stream. It is NOT streamed
    /// as deltas: it is emitted as one reasoning item when the answer closes
    /// (see `own_reasoning_frames`).
    thinking_text: String,
    /// The output items, complete, for the terminal response object.
    items: Vec<Value>,
    emitted: bool,
    had_tool_calls: bool,
    cancelled: bool,
    cached: Option<u64>,
    /// Whether sealed reasoning items already went out; their summaries
    /// carry the same text the token stream delivered, so the relay's own
    /// reasoning item must not duplicate them.
    sealed_emitted: bool,
}

impl StreamState {
    fn new() -> Self {
        Self {
            response_id: format!("resp_{}", uuid::Uuid::new_v4().simple()),
            message_id: format!("msg_{}", uuid::Uuid::new_v4().simple()),
            next_index: 0,
            message_open: false,
            message_index: 0,
            message_text: String::new(),
            think: ThinkSplitter::new(),
            thinking_text: String::new(),
            items: Vec::new(),
            emitted: false,
            had_tool_calls: false,
            cancelled: false,
            cached: None,
            sealed_emitted: false,
        }
    }

    fn response_shell(&self, model: &str, status: &str) -> Value {
        json!({
            "id": self.response_id,
            "object": "response",
            "created_at": chrono::Utc::now().timestamp(),
            "status": status,
            "model": model,
            "output": [],
            "usage": null,
        })
    }

    /// Deliver one segment of answer text, opening the message item on the
    /// first one.
    fn deliver_text(&mut self, text: &str) -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        self.emitted = true;
        let mut frames = Vec::new();
        if !self.message_open {
            self.message_open = true;
            // Text after a tool call is another message, not the first again.
            if !self.message_text.is_empty() {
                self.message_text.clear();
                self.message_id = format!("msg_{}", uuid::Uuid::new_v4().simple());
            }
            self.message_index = self.next_index;
            self.next_index += 1;
            frames.push(frame(
                "response.output_item.added",
                json!({
                    "type": "response.output_item.added",
                    "output_index": self.message_index,
                    "item": {"id": self.message_id, "type": "message", "role": "assistant",
                             "status": "in_progress", "content": []}
                }),
            ));
            frames.push(frame(
                "response.content_part.added",
                json!({
                    "type": "response.content_part.added",
                    "item_id": self.message_id,
                    "output_index": self.message_index,
                    "content_index": 0,
                    "part": {"type": "output_text", "text": "", "annotations": []}
                }),
            ));
        }
        self.message_text.push_str(text);
        frames.push(frame(
            "response.output_text.delta",
            json!({
                "type": "response.output_text.delta",
                "item_id": self.message_id,
                "output_index": self.message_index,
                "content_index": 0,
                "delta": text
            }),
        ));
        frames
    }

    /// Close the open message item, if any.
    fn close_message(&mut self) -> Vec<String> {
        if !self.message_open {
            return Vec::new();
        }
        self.message_open = false;
        let item = json!({
            "id": self.message_id,
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": self.message_text, "annotations": []}]
        });
        self.items.push(item.clone());
        vec![
            frame(
                "response.output_text.done",
                json!({
                    "type": "response.output_text.done",
                    "item_id": self.message_id,
                    "output_index": self.message_index,
                    "content_index": 0,
                    "text": self.message_text
                }),
            ),
            frame(
                "response.content_part.done",
                json!({
                    "type": "response.content_part.done",
                    "item_id": self.message_id,
                    "output_index": self.message_index,
                    "content_index": 0,
                    "part": {"type": "output_text", "text": self.message_text, "annotations": []}
                }),
            ),
            frame(
                "response.output_item.done",
                json!({
                    "type": "response.output_item.done",
                    "output_index": self.message_index,
                    "item": item
                }),
            ),
        ]
    }
}

/// Map one provider event to its frames; the bool says the stream ends here.
fn event_frames(event: Option<StreamEvent>, state: &mut StreamState, model: &str) -> (Vec<String>, bool) {
    match event {
        Some(StreamEvent::Token { content }) => {
            let mut frames = Vec::new();
            for (is_thinking, text) in state.think.push(&content) {
                if is_thinking {
                    // Thinking is accumulated, not streamed: it becomes one
                    // reasoning item when the answer closes (or when sealed
                    // items arrive, which carry the same text). It still
                    // counts as an answer: a turn that only reasoned is not
                    // "nothing".
                    state.emitted = true;
                    state.thinking_text.push_str(&text);
                } else {
                    frames.extend(state.deliver_text(&text));
                }
            }
            (frames, false)
        }
        Some(StreamEvent::Reasoning(trace)) => (reasoning_frames(trace, state), false),
        Some(StreamEvent::ToolCallDelta { .. }) => (Vec::new(), false),
        Some(StreamEvent::ToolCalls(calls)) => {
            state.had_tool_calls = true;
            state.emitted = true;
            let mut frames = state.close_message();
            frames.extend(own_reasoning_frames(state));
            for call in &calls {
                let index = state.next_index;
                state.next_index += 1;
                let item_id = format!("fc_{}", uuid::Uuid::new_v4().simple());
                let arguments = match &call.arguments {
                    Value::String(raw) => raw.clone(),
                    other => other.to_string(),
                };
                frames.push(frame(
                    "response.output_item.added",
                    json!({
                        "type": "response.output_item.added",
                        "output_index": index,
                        "item": {"id": item_id, "type": "function_call", "status": "in_progress",
                                 "call_id": call.id, "name": call.name, "arguments": ""}
                    }),
                ));
                frames.push(frame(
                    "response.function_call_arguments.delta",
                    json!({
                        "type": "response.function_call_arguments.delta",
                        "item_id": item_id, "output_index": index, "delta": arguments
                    }),
                ));
                frames.push(frame(
                    "response.function_call_arguments.done",
                    json!({
                        "type": "response.function_call_arguments.done",
                        "item_id": item_id, "output_index": index, "arguments": arguments
                    }),
                ));
                let item = json!({
                    "id": item_id, "type": "function_call", "status": "completed",
                    "call_id": call.id, "name": call.name, "arguments": arguments
                });
                state.items.push(item.clone());
                frames.push(frame(
                    "response.output_item.done",
                    json!({
                        "type": "response.output_item.done",
                        "output_index": index, "item": item
                    }),
                ));
            }
            (frames, false)
        }
        Some(StreamEvent::CacheUsage { read, .. }) => {
            state.cached = read;
            (Vec::new(), false)
        }
        Some(StreamEvent::Usage(_)) | Some(StreamEvent::CacheDiagnostics(_)) => (Vec::new(), false),
        Some(StreamEvent::Done {
            tokens_predicted,
            tokens_evaluated,
            finish_reason,
            ..
        }) => {
            let mut frames = close_out(state);
            match ending(
                state.emitted,
                state.had_tool_calls,
                state.cancelled,
                finish_reason.as_deref(),
            ) {
                Ending::Failed(message) => {
                    frames.push(failed_frame(state, model, &message));
                }
                Ending::Completed => {
                    frames.push(terminal_frame(state, model, "completed", "response.completed", None, tokens_evaluated, tokens_predicted));
                }
                Ending::Incomplete(reason) => {
                    frames.push(terminal_frame(state, model, "incomplete", "response.incomplete", Some(&reason), tokens_evaluated, tokens_predicted));
                }
            }
            (frames, true)
        }
        Some(StreamEvent::Error { message }) => {
            let mut frames = close_out(state);
            frames.push(failed_frame(state, model, &message));
            (frames, true)
        }
        None => {
            let mut frames = close_out(state);
            frames.push(failed_frame(
                state,
                model,
                "the provider's stream ended without an ending (no response.completed): the answer is cut, not finished",
            ));
            (frames, true)
        }
    }
}

/// Close whatever the answer has open and emit the relay's own reasoning
/// item when there is thinking text and no sealed items carried it.
fn close_out(state: &mut StreamState) -> Vec<String> {
    // A held-back tail that never completed a tag is text, not a tag.
    let tail = state.think.finish();
    let mut frames = Vec::new();
    for (is_thinking, text) in tail {
        if is_thinking {
            state.thinking_text.push_str(&text);
        } else {
            frames.extend(state.deliver_text(&text));
        }
    }
    frames.extend(state.close_message());
    frames.extend(own_reasoning_frames(state));
    frames
}

/// The reasoning item the relay emits for thinking that arrived as plain
/// text (no sealed items to carry it).
///
/// Emitted when the answer closes rather than as deltas: the provider
/// delivers its sealed items at the end of its own stream, and emitting the
/// same summary twice — once as the relay's item, once inside the sealed
/// item — would show the thinking twice. When sealed items exist they carry
/// the text, and this item is not emitted.
///
/// The item lands after the message item when text was streamed; this
/// relay's own intake re-attaches reasoning to the assistant turn it belongs
/// to, so the order normalizes before anything goes upstream (documented).
fn own_reasoning_frames(state: &mut StreamState) -> Vec<String> {
    if state.thinking_text.trim().is_empty() || state.sealed_emitted {
        return Vec::new();
    }
    let index = state.next_index;
    state.next_index += 1;
    let id = format!("rs_{}", uuid::Uuid::new_v4().simple());
    let item = json!({
        "id": id,
        "type": "reasoning",
        "status": "completed",
        "summary": [{"type": "summary_text", "text": state.thinking_text}]
    });
    state.items.push(item.clone());
    vec![
        frame(
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": index,
                "item": {"id": id, "type": "reasoning", "status": "in_progress", "summary": []}
            }),
        ),
        frame(
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": index, "item": item
            }),
        ),
    ]
}

/// The frames a reasoning event produces on this wire.
fn reasoning_frames(trace: ReasoningTrace, state: &mut StreamState) -> Vec<String> {
    match trace {
        ReasoningTrace::Encrypted { items } => {
            if items.is_empty() {
                return Vec::new();
            }
            // Sealed items arrive at the end of the provider's stream, after
            // its text: the open message item closes first so two items are
            // never open at once.
            let mut frames = state.close_message();
            for item in &items {
                let index = state.next_index;
                state.next_index += 1;
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                // The shell on `added`, the real item on `done`: the blob
                // only exists on the second, which is what a client replays.
                frames.push(frame(
                    "response.output_item.added",
                    json!({
                        "type": "response.output_item.added",
                        "output_index": index,
                        "item": {"id": id, "type": "reasoning", "status": "in_progress", "summary": []}
                    }),
                ));
                let mut done_item = item.clone();
                done_item["status"] = json!("completed");
                state.items.push(done_item.clone());
                frames.push(frame(
                    "response.output_item.done",
                    json!({
                        "type": "response.output_item.done",
                        "output_index": index, "item": done_item
                    }),
                ));
            }
            state.sealed_emitted = true;
            frames
        }
        // Plain reasoning already reached the token stream as `<think>`
        // text; it is accumulated in `thinking_text`.
        ReasoningTrace::Plain { .. } => Vec::new(),
        ReasoningTrace::Signed { blocks } => {
            if !blocks.is_empty() {
                warn!(
                    "responses relay: {} signed thinking block(s) have no Responses item to ride; the signatures are not sent (documented limitation)",
                    blocks.len()
                );
            }
            Vec::new()
        }
    }
}

/// The terminal frame: `response.completed` or `response.incomplete`,
/// carrying the whole response.
fn terminal_frame(
    state: &StreamState,
    model: &str,
    status: &str,
    event: &str,
    incomplete_reason: Option<&str>,
    evaluated: usize,
    predicted: usize,
) -> String {
    let mut response = state.response_shell(model, status);
    response["output"] = Value::Array(state.items.clone());
    response["usage"] = usage_object(state.cached, evaluated, predicted);
    if let Some(reason) = incomplete_reason {
        response["incomplete_details"] = json!({"reason": reason});
    }
    frame(event, json!({"type": event, "response": response}))
}

fn failed_frame(state: &StreamState, model: &str, message: &str) -> String {
    let mut response = state.response_shell(model, "failed");
    response["output"] = Value::Array(state.items.clone());
    response["error"] = json!({"message": message, "type": "server_error"});
    frame(
        "response.failed",
        json!({"type": "response.failed", "response": response}),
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
    let sse = responses_stream(rx, turn, model);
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
fn responses_stream(
    rx: mpsc::Receiver<StreamEvent>,
    turn: RelayTurn,
    model: String,
) -> impl Stream<Item = Result<Bytes, Infallible>> {
    stream::unfold(
        (rx, turn, StreamState::new(), false, false, model),
        |(mut rx, turn, mut state, mut started, mut finished, model)| async move {
            loop {
                if finished {
                    return None;
                }
                let mut out: Vec<String> = Vec::new();
                if !started {
                    started = true;
                    out.push(frame(
                        "response.created",
                        json!({
                            "type": "response.created",
                            "response": state.response_shell(&model, "in_progress")
                        }),
                    ));
                }
                let event = rx.recv().await;
                // Read after the wait, like the chat wire: a turn cancelled
                // while blocked on the provider still says so.
                state.cancelled = turn.cancel_token().is_cancelled();
                let (frames, done) = event_frames(event, &mut state, &model);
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
    segments: Vec<(bool, String)>,
    tool_calls: Vec<NativeToolCall>,
    sealed_items: Vec<Value>,
    emitted: bool,
    had_tool_calls: bool,
    cached: Option<u64>,
    evaluated: usize,
    predicted: usize,
    finish_reason: Option<String>,
    failed: Option<String>,
    saw_done: bool,
    cancelled: bool,
}

async fn aggregate_response(call: RelayCall, model: Option<String>) -> Response {
    let RelayCall { mut rx, turn, .. } = call;
    let mut think = ThinkSplitter::new();
    let mut gathered = Gathered::default();
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content } => {
                for segment in think.push(&content) {
                    if !segment.1.is_empty() {
                        gathered.emitted = true;
                        gathered.segments.push(segment);
                    }
                }
            }
            StreamEvent::Reasoning(trace) => match trace {
                ReasoningTrace::Encrypted { items } => gathered.sealed_items.extend(items),
                ReasoningTrace::Plain { .. } => {}
                ReasoningTrace::Signed { blocks } => {
                    if !blocks.is_empty() {
                        warn!(
                            "responses relay: {} signed thinking block(s) have no Responses item to ride; the signatures are not sent (documented limitation)",
                            blocks.len()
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
            StreamEvent::CacheUsage { read, .. } => gathered.cached = read,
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
        if !segment.1.is_empty() {
            gathered.emitted = true;
            gathered.segments.push(segment);
        }
    }

    if let Some(message) = gathered.failed {
        return provider_refusal(&message);
    }
    if !gathered.saw_done {
        return provider_refusal(
            "the provider's stream ended without an ending (no response.completed): the answer is cut, not finished",
        );
    }
    let model = model.unwrap_or_default();
    let state = gathered_state(&gathered);
    match ending(
        gathered.emitted,
        gathered.had_tool_calls,
        gathered.cancelled,
        gathered.finish_reason.as_deref(),
    ) {
        Ending::Failed(message) => provider_refusal(&message),
        Ending::Completed => {
            let mut response = state.response_shell(&model, "completed");
            response["output"] = Value::Array(state.items.clone());
            response["usage"] = usage_object(gathered.cached, gathered.evaluated, gathered.predicted);
            Json(response).into_response()
        }
        Ending::Incomplete(reason) => {
            let mut response = state.response_shell(&model, "incomplete");
            response["output"] = Value::Array(state.items.clone());
            response["usage"] = usage_object(gathered.cached, gathered.evaluated, gathered.predicted);
            response["incomplete_details"] = json!({"reason": reason});
            Json(response).into_response()
        }
    }
}

/// Build the output items of an aggregated answer: reasoning, message,
/// calls — the same shapes the streaming path emits.
fn gathered_state(gathered: &Gathered) -> StreamState {
    let mut state = StreamState::new();
    // Thinking and text segments in arrival order.
    let mut text = String::new();
    let mut thinking = String::new();
    for (is_thinking, segment) in &gathered.segments {
        if *is_thinking {
            thinking.push_str(segment);
        } else {
            text.push_str(segment);
        }
    }
    if !gathered.sealed_items.is_empty() {
        for item in &gathered.sealed_items {
            let mut done_item = item.clone();
            done_item["status"] = json!("completed");
            state.items.push(done_item);
        }
    } else if !thinking.trim().is_empty() {
        state.items.push(json!({
            "id": format!("rs_{}", uuid::Uuid::new_v4().simple()),
            "type": "reasoning",
            "status": "completed",
            "summary": [{"type": "summary_text", "text": thinking}]
        }));
    }
    if !text.is_empty() {
        state.items.push(json!({
            "id": state.message_id,
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": text, "annotations": []}]
        }));
    }
    for call in &gathered.tool_calls {
        let arguments = match &call.arguments {
            Value::String(raw) => raw.clone(),
            other => other.to_string(),
        };
        state.items.push(json!({
            "id": format!("fc_{}", uuid::Uuid::new_v4().simple()),
            "type": "function_call",
            "status": "completed",
            "call_id": call.id,
            "name": call.name,
            "arguments": arguments
        }));
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_outputs_image_goes_after_every_output() {
        let request = translate(&json!({"model": "p/m", "input": [
            {"type": "function_call", "call_id": "a", "name": "ver", "arguments": "{}"},
            {"type": "function_call", "call_id": "b", "name": "ver", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "a", "output": [
                {"type": "input_image", "image_url": "data:image/png;base64,QUJD"}]},
            {"type": "function_call_output", "call_id": "b", "output": "ok"},
            {"type": "message", "role": "user", "content": "sigue"}
        ]}))
        .unwrap();
        let roles: Vec<&str> = request.messages.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["assistant", "tool", "tool", "user", "user"]);
        let image = format!("{:?}", request.messages[3]);
        assert!(image.contains("data:image/png;base64,QUJD"), "{image}");
    }

    #[test]
    fn a_json_format_is_refused_by_name() {
        let body = |kind: &str| json!({"model": "p/m", "input": "x", "text": {"format": {"type": kind}}});
        let error = translate(&body("json_schema")).err().expect("refused");
        assert!(error.contains("json_schema"), "{error}");
        assert!(translate(&body("text")).is_ok());
    }

    #[test]
    fn text_after_a_tool_call_is_a_new_message() {
        let mut state = StreamState::new();
        state.deliver_text("uno");
        state.close_message();
        state.deliver_text("dos");
        state.close_message();
        assert_eq!(state.items.len(), 2);
        assert_eq!(state.items[1]["content"][0]["text"], json!("dos"), "not «unodos»");
        assert_ne!(state.items[0]["id"], state.items[1]["id"]);
    }
    use crate::relay_test_support::{error_response, sse_response, spawn_upstream, TestServer};
    use axum::body::to_bytes;
    use axum::http::HeaderValue;
    use axum::{middleware, routing::post, Router};

    /// One text answer in two chunks, with the provider's own usage.
    const TEXT_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hola \"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"mundo\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );

    /// Two tool calls in parallel.
    const TWO_CALLS_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"/a\\\"}\"}},{\"index\":1,\"id\":\"call_b\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"/b\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":15}}\n\n",
        "data: [DONE]\n\n",
    );

    /// Reasoning, then the answer.
    const REASONING_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Voy a mirar \"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"el archivo\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Listo\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    );

    /// A token, then an error frame inside the 200.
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

    async fn call(server: &TestServer, body: Value) -> Response {
        relay_responses(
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
            "input": "hola",
            "stream": stream,
        })
    }

    #[tokio::test]
    async fn streaming_text_speaks_the_responses_sequence() {
        let upstream = spawn_upstream(vec![sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let frames = frames(&body_string(response).await);

        assert_eq!(
            event_names(&frames),
            vec![
                "response.created",
                "response.output_item.added",
                "response.content_part.added",
                "response.output_text.delta",
                "response.output_text.delta",
                "response.output_text.done",
                "response.content_part.done",
                "response.output_item.done",
                "response.completed",
            ]
        );
        assert_eq!(frames[0].1["response"]["status"], "in_progress");
        assert_eq!(frames[0].1["response"]["model"], "fake/fake-model");
        assert_eq!(frames[1].1["item"]["type"], "message");
        assert_eq!(frames[3].1["delta"], "Hola ");
        assert_eq!(frames[4].1["delta"], "mundo");
        let completed = frames.last().expect("the terminal frame");
        assert_eq!(completed.1["response"]["status"], "completed");
        assert_eq!(completed.1["response"]["usage"]["input_tokens"], 11);
        assert_eq!(completed.1["response"]["usage"]["output_tokens"], 2);
        assert_eq!(
            completed.1["response"]["output"][0]["content"][0]["text"],
            "Hola mundo"
        );

        // What the provider was asked.
        let sent = upstream.bodies();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["model"], "fake-model");
        assert!(
            sent[0].to_string().contains("hola"),
            "the input reaches the provider: {}",
            sent[0]
        );
    }

    #[tokio::test]
    async fn aggregate_text_returns_one_response() {
        let upstream = spawn_upstream(vec![sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        // No `stream` key: the format's default is a single JSON response.
        let mut request = text_request(false);
        request.as_object_mut().unwrap().remove("stream");
        let response = call(&server, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;

        assert_eq!(body["object"], "response");
        assert_eq!(body["status"], "completed");
        assert_eq!(body["model"], "fake/fake-model");
        assert_eq!(body["output"][0]["type"], "message");
        assert_eq!(body["output"][0]["content"][0]["type"], "output_text");
        assert_eq!(body["output"][0]["content"][0]["text"], "Hola mundo");
        assert_eq!(body["usage"]["input_tokens"], 11);
        assert_eq!(body["usage"]["output_tokens"], 2);
    }

    #[tokio::test]
    async fn two_parallel_tool_calls_round_trip() {
        let upstream =
            spawn_upstream(vec![sse_response(TWO_CALLS_SSE), sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        // 1. The answer carries both calls as function_call items.
        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "input": "mira /a y /b",
                "tools": [{"type": "function", "name": "read_file", "description": "Read a file",
                           "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}}],
                "stream": true,
            }),
        )
        .await;
        let frames = frames(&body_string(response).await);
        let added: Vec<&Value> = frames
            .iter()
            .filter(|(name, data)| {
                name == "response.output_item.added" && data["item"]["type"] == "function_call"
            })
            .map(|(_, data)| data)
            .collect();
        assert_eq!(added.len(), 2, "two calls, two items: {frames:?}");
        assert_eq!(added[0]["item"]["call_id"], "call_a");
        assert_eq!(added[1]["item"]["call_id"], "call_b");
        let deltas: Vec<&Value> = frames
            .iter()
            .filter(|(name, _)| name == "response.function_call_arguments.delta")
            .map(|(_, data)| data)
            .collect();
        assert_eq!(deltas.len(), 2);
        assert_eq!(deltas[0]["delta"], "{\"path\":\"/a\"}");
        assert_eq!(deltas[1]["delta"], "{\"path\":\"/b\"}");
        let completed = frames
            .iter()
            .find(|(name, _)| name == "response.completed")
            .expect("a terminal frame");
        let calls: Vec<&Value> = completed.1["response"]["output"]
            .as_array()
            .expect("output")
            .iter()
            .filter(|item| item["type"] == "function_call")
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["status"], "completed");
        assert_eq!(calls[0]["arguments"], "{\"path\":\"/a\"}");

        // 2. The client replays the calls and their results as input items.
        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "input": [
                    {"role": "user", "content": [{"type": "input_text", "text": "mira /a y /b"}]},
                    {"type": "function_call", "call_id": "call_a", "name": "read_file", "arguments": "{\"path\":\"/a\"}"},
                    {"type": "function_call", "call_id": "call_b", "name": "read_file", "arguments": "{\"path\":\"/b\"}"},
                    {"type": "function_call_output", "call_id": "call_a", "output": "AAA"},
                    {"type": "function_call_output", "call_id": "call_b", "output": "BBB"}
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
    async fn an_input_image_reaches_the_upstream() {
        let upstream = spawn_upstream(vec![sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "input": [{"role": "user", "content": [
                    {"type": "input_text", "text": "mira esto"},
                    {"type": "input_image", "image_url": format!("data:image/png;base64,{TINY_PNG_B64}")}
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
        let upstream = spawn_upstream(vec![error_response(500, "{\"error\":\"boom\"}")]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_ne!(
            response.headers()["content-type"].to_str().unwrap(),
            "text/event-stream"
        );
        let body = body_json(response).await;
        assert_eq!(body["error"]["type"], "server_error");
        assert!(
            !body["error"]["message"].as_str().unwrap_or_default().is_empty(),
            "the refusal says what happened: {body}"
        );
    }

    #[tokio::test]
    async fn a_provider_error_mid_stream_is_a_failed_response() {
        let upstream = spawn_upstream(vec![sse_response(MID_STREAM_ERROR_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let frames = frames(&body_string(response).await);
        assert_eq!(
            event_names(&frames),
            vec![
                "response.created",
                "response.output_item.added",
                "response.content_part.added",
                "response.output_text.delta",
                "response.output_text.done",
                "response.content_part.done",
                "response.output_item.done",
                "response.failed",
            ]
        );
        let failed = frames.last().expect("the failed frame");
        assert_eq!(failed.1["response"]["status"], "failed");
        assert!(
            failed.1["response"]["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("upstream exploded"),
            "the provider's own words reach the client: {failed:?}"
        );
    }

    #[tokio::test]
    async fn a_length_cut_maps_to_incomplete() {
        let upstream =
            spawn_upstream(vec![sse_response(LENGTH_SSE), sse_response(LENGTH_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        let frames = frames(&body_string(response).await);
        let terminal = frames.last().expect("a terminal frame");
        assert_eq!(terminal.0, "response.incomplete");
        assert_eq!(terminal.1["response"]["status"], "incomplete");
        assert_eq!(
            terminal.1["response"]["incomplete_details"]["reason"],
            "max_output_tokens"
        );

        let response = call(&server, text_request(false)).await;
        let body = body_json(response).await;
        assert_eq!(body["status"], "incomplete");
        assert_eq!(body["incomplete_details"]["reason"], "max_output_tokens");
        assert_eq!(body["output"][0]["content"][0]["text"], "cortado");
    }

    #[tokio::test]
    async fn an_unknown_model_is_a_404_that_names_it() {
        let upstream = spawn_upstream(vec![]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(
            &server,
            json!({"model": "ghost/nada", "input": "hola"}),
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
        assert!(upstream.bodies().is_empty());

        let response = call(&server, json!({"input": "hola"})).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert_eq!(body["error"]["type"], "invalid_request_error");
    }

    #[tokio::test]
    async fn stored_responses_are_refused_with_a_sentence() {
        let upstream = spawn_upstream(vec![]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "input": "hola",
                "previous_response_id": "resp_123",
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        let message = body["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("previous_response_id") && message.contains("does not store"),
            "the refusal says what is not kept and why: {body}"
        );

        let response = call(
            &server,
            json!({"model": "fake/fake-model", "input": "hola", "store": true}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("does not store"),
            "store: true is refused the same way: {body}"
        );
    }

    #[tokio::test]
    async fn hosted_items_and_tools_are_refused_by_name() {
        let upstream = spawn_upstream(vec![]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "input": [{"type": "web_search_call", "id": "ws_1", "status": "completed"}],
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("web_search_call"),
            "the refusal names the item: {body}"
        );

        let response = call(
            &server,
            json!({
                "model": "fake/fake-model",
                "input": "hola",
                "tools": [{"type": "web_search_preview"}],
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("web_search_preview"),
            "the refusal names the tool: {body}"
        );
    }

    #[tokio::test]
    async fn cache_read_tokens_ride_inside_input_tokens_details() {
        let upstream = spawn_upstream(vec![sse_response(CACHED_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        let frames = frames(&body_string(response).await);
        let completed = frames
            .iter()
            .find(|(name, _)| name == "response.completed")
            .expect("a terminal frame");
        // The Responses accounting: input_tokens is the provider's TOTAL and
        // the cache read rides inside input_tokens_details.
        assert_eq!(completed.1["response"]["usage"]["input_tokens"], 100);
        assert_eq!(
            completed.1["response"]["usage"]["input_tokens_details"]["cached_tokens"],
            40
        );
        assert_eq!(completed.1["response"]["usage"]["output_tokens"], 4);
    }

    #[tokio::test]
    async fn reasoning_arrives_as_a_reasoning_item() {
        let upstream = spawn_upstream(vec![sse_response(REASONING_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;

        let response = call(&server, text_request(true)).await;
        let frames = frames(&body_string(response).await);
        assert_eq!(
            event_names(&frames),
            vec![
                "response.created",
                "response.output_item.added",
                "response.content_part.added",
                "response.output_text.delta",
                "response.output_text.done",
                "response.content_part.done",
                "response.output_item.done",
                "response.output_item.added",
                "response.output_item.done",
                "response.completed",
            ]
        );
        // The reasoning item carries the thinking the token stream delivered.
        let reasoning_done = &frames[8].1;
        assert_eq!(reasoning_done["item"]["type"], "reasoning");
        assert_eq!(
            reasoning_done["item"]["summary"][0]["text"],
            "Voy a mirar el archivo"
        );
        let completed = frames.last().expect("the terminal frame");
        let output = completed.1["response"]["output"].as_array().expect("output");
        assert_eq!(output.len(), 2, "message and reasoning: {output:?}");
        assert!(output.iter().any(|item| item["type"] == "reasoning"));
        assert!(output.iter().any(|item| item["type"] == "message"));
    }

    #[tokio::test]
    async fn the_bearer_credential_opens_the_responses_route() {
        let upstream = spawn_upstream(vec![sse_response(TEXT_SSE)]).await;
        let server = TestServer::start(&upstream.base_url).await;
        let app = Router::new()
            .route("/v1/responses", post(relay_responses))
            .layer(middleware::from_fn_with_state(
                Arc::clone(&server.accounts),
                crate::api_auth::require_token,
            ))
            .with_state(Arc::clone(&server.state));

        use tower::ServiceExt;
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/responses")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", server.bearer))
            .body(axum::body::Body::from(text_request(false).to_string()))
            .expect("the request builds");
        let response = app.oneshot(request).await.expect("the router answers");
        assert_eq!(response.status(), StatusCode::OK);
    }

    // ── Translation units ─────────────────────────────────────────────────────

    #[test]
    fn input_accepts_a_string_and_the_bare_message_form() {
        let request = translate(&json!({"model": "fake/fake-model", "input": "hola"}))
            .expect("a string input translates");
        assert_eq!(request.messages.len(), 1);
        assert_eq!(request.messages[0].role, "user");
        assert_eq!(request.messages[0].content, "hola");

        // The bare {role, content} form this relay's own client builds.
        let request = translate(&json!({
            "model": "fake/fake-model",
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "hola"}]}],
        }))
        .expect("the bare form translates");
        assert_eq!(request.messages.len(), 1);
        assert_eq!(request.messages[0].content, "hola");
    }

    #[test]
    fn reasoning_items_attach_to_the_turn_that_produced_them() {
        let request = translate(&json!({
            "model": "fake/fake-model",
            "input": [
                {"role": "user", "content": "mira /a"},
                {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "sealed-blob"},
                {"type": "function_call", "call_id": "call_1", "name": "read_file", "arguments": "{\"path\":\"/a\"}"},
                {"type": "function_call_output", "call_id": "call_1", "output": "AAA"}
            ],
        }))
        .expect("it translates");
        let assistant = request
            .messages
            .iter()
            .find(|m| m.role == "assistant")
            .expect("an assistant turn");
        match assistant.reasoning_trace.as_ref() {
            Some(ReasoningTrace::Encrypted { items }) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0]["encrypted_content"], "sealed-blob");
            }
            other => panic!("the sealed item rides the call it produced: {other:?}"),
        }

        // Summary-only reasoning flattens to plain text.
        let request = translate(&json!({
            "model": "fake/fake-model",
            "input": [
                {"role": "user", "content": "hola"},
                {"type": "reasoning", "id": "rs_2", "summary": [{"type": "summary_text", "text": "pienso"}]},
                {"role": "assistant", "content": [{"type": "output_text", "text": "Listo"}]}
            ],
        }))
        .expect("it translates");
        let assistant = request
            .messages
            .iter()
            .find(|m| m.role == "assistant")
            .expect("an assistant turn");
        match assistant.reasoning_trace.as_ref() {
            Some(ReasoningTrace::Plain { text }) => assert_eq!(text, "pienso"),
            other => panic!("summary-only reasoning flattens to text: {other:?}"),
        }
    }

    #[test]
    fn tool_choice_and_instructions_are_translated() {
        let request = translate(&json!({
            "model": "fake/fake-model",
            "instructions": "Responde breve",
            "input": "hola",
            "tool_choice": {"type": "function", "name": "read_file"},
            "reasoning": {"effort": "high"},
            "max_output_tokens": 64,
        }))
        .expect("it translates");
        assert_eq!(request.system, "Responde breve");
        assert_eq!(
            request.tool_choice,
            Some(json!({"type": "function", "function": {"name": "read_file"}}))
        );
        assert_eq!(request.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(request.max_tokens, Some(64));

        let request = translate(&json!({
            "model": "fake/fake-model",
            "input": "hola",
            "tool_choice": "required",
        }))
        .expect("a string directive passes through");
        assert_eq!(request.tool_choice, Some(json!("required")));
    }
}
