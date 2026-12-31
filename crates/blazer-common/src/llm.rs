//! LLM provider abstraction.
//!
//! Two concrete implementations:
//!   - `OpenAiCompatClient` — OpenAI-compat `/v1/chat/completions` via async-openai.
//!     Works with: llama.cpp (`--server`), LM Studio, Ollama, vLLM, SGLang, Lemonade, …
//!   - `AnthropicCompatClient` — Anthropic-compat `/v1/messages` via reqwest.
//!     Works with: Anthropic, MiniMax (`/anthropic`), Ollama, LM Studio (anthropic mode), …
//!
//! Use `create_provider(config)` to get an `Arc<dyn LlmProvider>` at runtime.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use async_openai::types::chat::{
    ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls,
    ChatCompletionRequestAssistantMessageArgs, ChatCompletionRequestMessage,
    ChatCompletionRequestMessageContentPartImage, ChatCompletionRequestMessageContentPartText,
    ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestToolMessageArgs,
    ChatCompletionRequestUserMessageArgs, ChatCompletionRequestUserMessageContent,
    ChatCompletionRequestUserMessageContentPart, CreateChatCompletionRequestArgs, FunctionCall,
    ImageUrl, StopConfiguration,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use futures::StreamExt;
use reqwest::{Client, ClientBuilder};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::time::{sleep, Duration};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

// =============================================================================
// Provider error normalization (free functions, shared across clients)
// =============================================================================

/// Appends `chunk` to any bytes carried over from a previous call, decodes every
/// complete UTF-8 character now available into `out`, and keeps only an incomplete
/// trailing multi-byte character in `carry` for the next call. Prevents streaming
/// corruption: a raw `from_utf8_lossy` on each network chunk turns a multi-byte char
/// split across a chunk boundary (á, ñ, ¿, emoji…) into `�`.
pub(crate) fn push_utf8_streaming(carry: &mut Vec<u8>, chunk: &[u8], out: &mut String) {
    carry.extend_from_slice(chunk);
    loop {
        match std::str::from_utf8(carry) {
            Ok(s) => {
                out.push_str(s);
                carry.clear();
                return;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    // Bytes [..valid] are valid UTF-8 by definition of valid_up_to.
                    out.push_str(std::str::from_utf8(&carry[..valid]).unwrap_or(""));
                }
                match e.error_len() {
                    // A genuinely invalid sequence (not just a boundary split):
                    // emit one replacement char, skip the bad bytes, keep decoding.
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        carry.drain(..valid + bad_len);
                    }
                    // Valid so far, but the tail is an incomplete char needing more
                    // bytes — keep it for the next chunk.
                    None => {
                        carry.drain(..valid);
                        return;
                    }
                }
            }
        }
    }
}

fn normalize_stream_error_impl(error: &str) -> String {
    use crate::provider_error::{classify, ProviderErrorKind};

    let lowered = error.to_ascii_lowercase();
    if error.contains("invalid type: integer `429`")
        || lowered.contains("429 too many requests")
        || lowered.contains("status code 429")
        || lowered.contains("http 429")
        || lowered.contains("rate limit")
    {
        return "provider returned HTTP 429 (rate limited or quota exceeded)".into();
    }

    if classify(None, error) == ProviderErrorKind::ContextOverflow {
        return format!("context window exceeded: {}", error);
    }

    error.to_string()
}

pub(crate) fn normalize_http_error_impl(status: u16, body: &str) -> String {
    use crate::provider_error::{classify, describe, ProviderErrorKind};

    let kind = classify(Some(status), body);
    match kind {
        ProviderErrorKind::Other => format!("HTTP {}: {}", status, body),
        _ => format!("HTTP {} ({}): {}", status, describe(kind), body),
    }
}

/// What to add to a refusal when the request carried no key at all.
///
/// A provider that refuses a key says so. One that got none says things like
/// «No cookie auth credentials found» (OpenRouter), and whoever has just
/// installed Blazer cannot tell from that what is missing. Only Blazer knows it
/// sent nothing. A provider that signs in with its own header sent something.
fn no_key_note(status: u16, api_key: &str, headers: &[(String, String)]) -> &'static str {
    let signs_in = |name: &str| {
        let name = name.to_ascii_lowercase();
        ["key", "token", "auth", "cookie", "secret"].iter().any(|word| name.contains(word))
    };
    if !matches!(status, 401 | 403)
        || !api_key.trim().is_empty()
        || headers.iter().any(|(name, _)| signs_in(name))
    {
        return "";
    }
    "\n\nNo se envió ninguna clave: este proveedor no tiene una guardada. Ponla en su \
     variable de entorno, con /provider en la terminal o en Ajustes → Proveedores en la web. / \
     No key was sent: this provider has none stored. Set its environment variable, use \
     /provider in the terminal, or Settings → Providers on the web."
}

/// The provider's `Retry-After`, rendered so the agent loop can read it.
///
/// `LlmProvider::stream_completion` surfaces failures as a message string and
/// nothing else — there is no channel for response headers, so a header that
/// arrives on a 429 died here. Measured against PrimaLabs (a LiteLLM proxy),
/// which does send it: `retry-after: 47` on the rate-limited response. The
/// body also carries a `Retry in Ns.` hint, but not every provider writes one,
/// and the header is the one the provider controls deliberately.
///
/// The hint goes in FRONT of the message so it is the first thing both a
/// person and `parse_retry_after_in_body` read. Appended after the body it
/// would lose to whatever prose the provider wrote first.
pub(crate) fn retry_hint_prefix(headers: &reqwest::header::HeaderMap) -> String {
    let Some(wait) = crate::retry::parse_retry_after(headers) else {
        return String::new();
    };
    if wait.is_zero() {
        return String::new();
    }
    // A sub-second hint means "go now"; rounding it down to 0s would read as
    // "no hint given", so the floor is one second.
    format!("Retry in {}s. ", wait.as_secs().max(1))
}

// =============================================================================
// Shared input / output types
// =============================================================================

/// An image attached to a chat message.
///
/// The path is stored as-is; encoding happens lazily inside the provider's
/// `build_messages()` call so the agent loop never deals with raw bytes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImageAttachment {
    /// Original file path on disk (shown in UI, used for loading).
    pub path: String,
    /// MIME type — "image/png", "image/jpeg", "image/webp", "image/gif".
    pub mime_type: String,
}

impl ImageAttachment {
    /// Guess MIME type from the file extension.
    pub fn from_path(path: impl Into<String>) -> Self {
        let path = path.into();
        let mime = match path
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_lowercase()
            .as_str()
        {
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            // Audio and video ride the same attachment: the MIME type is what
            // decides which content part it becomes (see `build_messages`).
            "wav" => "audio/wav",
            "mp3" => "audio/mpeg",
            // Raw AAC as some recorders save it (no MP4 container). Without
            // this line it fell to `image/png` and was offered as a picture.
            "aac" => "audio/aac",
            "ogg" | "oga" | "opus" => "audio/ogg",
            "flac" => "audio/flac",
            "m4a" => "audio/mp4",
            "mp4" | "m4v" => "video/mp4",
            "mov" => "video/quicktime",
            "webm" => "video/webm",
            "avi" => "video/x-msvideo",
            "wmv" => "video/x-ms-wmv",
            "mkv" => "video/x-matroska",
            _ => "image/png",
        };
        Self {
            path,
            mime_type: mime.into(),
        }
    }
}

/// What the message text calls the `index`-th **cited document** of a turn
/// (1-based): `[File 1]`.
///
/// Separate from [`attachment_marker`] because a citation is a different thing
/// from a picture: its text already travels in the message (see
/// `blazer_core::citations`), and the marker is the anchor a sentence points at.
/// Two places have to agree on this string — the TUI, which writes it, and the
/// note that reaches the model — so it lives here, beside the other one.
pub fn file_marker(index: usize) -> String {
    format!("[File {index}]")
}

/// What the message text calls the `index`-th attachment of a turn (1-based),
/// named after what it is: `[Image 1]`, `[Audio 2]`, `[Video 3]`.
///
/// The number is the attachment's position among all of the turn's, whatever
/// their kind. Two places have to agree on this string — the TUI, which writes
/// the marker where the person pasted and matches it again to draw the chip,
/// and the note that tells the model where each file lives — so the rule lives
/// here, once.
pub fn attachment_marker(index: usize, mime_type: &str) -> String {
    if mime_type.starts_with("audio/") {
        format!("[Audio {index}]")
    } else if mime_type.starts_with("video/") {
        format!("[Video {index}]")
    } else {
        format!("[Image {index}]")
    }
}

/// One Anthropic thinking block, kept in the shape the API will take back.
///
/// The `signature` is cryptographic. Anthropic refuses a message whose thinking
/// blocks were modified ("Invalid signature in thinking block"), so this is
/// carried and replayed verbatim — never trimmed, re-encoded, or passed through
/// any sanitising step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignedThinkingBlock {
    pub thinking: String,
    pub signature: String,
    /// Present for `redacted_thinking` blocks, where the chain is withheld and
    /// only an opaque payload comes back. Still has to be echoed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted_data: Option<String>,
}

/// A prior turn's reasoning, in the shape its provider will accept back.
///
/// Three variants because "preserve thinking" is three unrelated wire
/// mechanisms wearing one name, and only one of them is plain text:
///
/// * `Signed` — Anthropic. Must be replayed FIRST in the assistant turn, with
///   signatures intact. Omitting it is a 400; altering it is also a 400.
/// * `Encrypted` — OpenAI Responses. Opaque blobs, handed back untouched. With
///   `store: false` (what Blazer sends) this is the only way reasoning survives
///   a turn at all.
/// * `Plain` — Chat Completions and local runtimes: `reasoning_content` text.
///
/// **Do not flatten these into a single `String`.** It reads like a
/// simplification and it is how the signature gets dropped: the text survives,
/// the proof does not, and the request is refused while looking correct.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReasoningTrace {
    Signed { blocks: Vec<SignedThinkingBlock> },
    Encrypted { items: Vec<serde_json::Value> },
    Plain { text: String },
}

/// A single turn in the conversation (text + optional image attachments).
///
/// `Serialize`/`Deserialize` added so a compacted rung's exact post-rung
/// history can be persisted verbatim in `SessionEntry::Compaction::replay_history`
/// (blazer-core `session.rs`) — otherwise reloading a session after a Micro
/// or Emergency compaction has no way to reconstruct exactly what the model
/// saw, and the overflow it just escaped repeats on every resume.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    /// "user" | "assistant" | "tool"
    pub role: String,
    /// Main text content.
    pub content: String,
    /// Reasoning / "thinking" content (assistant only), for display.
    pub thinking: Option<String>,
    /// The same reasoning in the form its provider will accept BACK on the next
    /// turn. Separate from `thinking` because that one is text for a human to
    /// read, and this one may be a signature or an encrypted blob that must not
    /// be touched. `None` on every message built before this existed, which is
    /// every existing call site.
    pub reasoning_trace: Option<ReasoningTrace>,
    /// Images attached to this message (empty for most turns).
    pub images: Vec<ImageAttachment>,
    /// Native tool calls requested by the assistant (native function-calling mode only).
    pub tool_calls: Option<Vec<NativeToolCall>>,
    /// Id of the native tool call this message answers (role == "tool").
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    /// Create a plain text message.
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            thinking: None,
            reasoning_trace: None,
            images: vec![],
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// Create a user message that includes image attachments.
    pub fn with_images(
        role: impl Into<String>,
        content: impl Into<String>,
        images: Vec<ImageAttachment>,
    ) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            thinking: None,
            reasoning_trace: None,
            images,
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// Create an assistant turn carrying native tool calls (content may be empty).
    pub fn assistant_tool_calls(
        content: impl Into<String>,
        tool_calls: Vec<NativeToolCall>,
    ) -> Self {
        Self {
            role: "assistant".into(),
            content: content.into(),
            thinking: None,
            reasoning_trace: None,
            images: vec![],
            tool_calls: Some(tool_calls),
            tool_call_id: None,
        }
    }

    /// Create a tool-result turn answering a native tool call.
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".into(),
            content: content.into(),
            thinking: None,
            reasoning_trace: None,
            images: vec![],
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

/// A tool definition advertised through the provider's native function-calling API.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NativeToolDef {
    /// Wire tool name (e.g. "read_file").
    pub name: String,
    /// Short description shown to the model.
    pub description: String,
    /// JSON Schema for the tool's arguments.
    pub parameters: serde_json::Value,
}

impl NativeToolDef {
    /// Build a native definition from a `ToolType`: wire name + short
    /// description + `parameters_schema()`.
    pub fn from_tool_type(tool: &crate::tools::ToolType) -> Self {
        Self {
            name: tool.name().to_string(),
            description: tool.description().to_string(),
            parameters: wire_parameters(tool.parameters_schema()),
        }
    }

    /// The same definition, for a surface that can paint these preview shapes.
    ///
    /// `ask_user` is the one tool whose description and schema depend on where
    /// the person is looking: an option's `preview` may be text or HTML, and a
    /// model told to write HTML for a terminal spends tokens on a drawing
    /// nobody will see (decision 10.3). Every other tool is what it always was.
    ///
    /// A deferred tool (lote 262) travels minimal instead: its one-line
    /// description and an open schema, the full definition one
    /// `tool_search select:<name>` away. The mapping is deterministic and the
    /// tool list is frozen at the agent's birth, so the array is identical
    /// between the requests of a session and the provider's cache survives.
    pub fn for_surface(
        tool: &crate::tools::ToolType,
        ask_previews: &[crate::ask::AskPreviewKind],
    ) -> Self {
        let mut def = Self::from_tool_type(tool);
        if tool.is_deferred() {
            def.description = tool.deferred_description();
            def.parameters = wire_parameters(crate::tools::deferred_parameters_schema());
            return def;
        }
        if *tool == crate::tools::ToolType::AskUser {
            def.description = format!(
                "{} {}",
                def.description,
                crate::ask::preview_guidance(ask_previews)
            );
            def.parameters =
                wire_parameters(crate::ask::ask_user_parameters(ask_previews));
        }
        def
    }
}

/// A tool's parameters as they go out on the wire.
///
/// Two shapes have to be fixed before a schema leaves, and both were found the
/// same way: a provider that turns the schema into something the model cannot
/// step out of.
///
/// - The top-level `type: "object"` (`object_schema` below).
/// - A root `anyOf`/`oneOf`, which moves one level down, under `allOf`.
///
/// The second one cost a session in the web chat (lote 154, 07-12 02:18):
/// against a local `llama-server --jinja` the model called `web_fetch` and
/// `web_search` with `arguments: {}` on every attempt — "Missing 'url'
/// argument", "Missing 'query' argument" — while `workspace_exec` kept its
/// arguments in the same turn. Those two were the only schemas in the list that
/// asked for their argument through a *root* `anyOf` ("url or urls"); llama.cpp
/// converts the parameters into the grammar that steers the native call, and a
/// root alternative converts into one that admits nothing but the empty object.
/// Probed against that server: root `anyOf` or `oneOf` → `{}`, even with a
/// `required` list alongside and even when the prompt dictates the argument;
/// the alternatives under `allOf` → the argument, as sent.
///
/// `allOf: [{anyOf: […]}]` says exactly what the root `anyOf` said, so a
/// provider that reads the schema as JSON Schema loses nothing. The catalogs
/// and prompts keep the uncovered schema (`parameters_schema`); this is the
/// translation for the two paths that speak to a model natively.
pub fn wire_parameters(schema: serde_json::Value) -> serde_json::Value {
    let mut schema = object_schema(schema);
    hoist_root_alternative(&mut schema);
    schema
}

/// Move a root `anyOf`/`oneOf` under `allOf`, where the grammar can read it.
///
/// Nothing else changes: an `allOf` the schema already had is kept, and the
/// alternatives keep their order and their own contents.
fn hoist_root_alternative(schema: &mut serde_json::Value) {
    let Some(map) = schema.as_object_mut() else {
        return;
    };
    let hoisted: Vec<serde_json::Value> = ["anyOf", "oneOf"]
        .into_iter()
        .filter_map(|key| {
            let branches = map.remove(key)?;
            let mut wrapper = serde_json::Map::new();
            wrapper.insert(key.to_string(), branches);
            Some(serde_json::Value::Object(wrapper))
        })
        .collect();
    if hoisted.is_empty() {
        return;
    }
    // An `allOf` that is not a list of schemas says nothing a model can read
    // anyway; the alternatives are what has to survive.
    if !map.get("allOf").is_some_and(serde_json::Value::is_array) {
        map.insert("allOf".to_string(), serde_json::Value::Array(Vec::new()));
    }
    if let Some(all_of) = map.get_mut("allOf").and_then(|value| value.as_array_mut()) {
        all_of.extend(hoisted);
    }
}

/// Guarantee the top-level `type: "object"` a tool's parameter schema needs.
///
/// Our schemas start straight at `properties`, or at a `oneOf` for tools with
/// alternative shapes. OpenAI infers the object; **Moonshot rejects the whole
/// request**:
///
/// ```text
/// tools.function.parameters.type is required and must be "object"
/// ```
///
/// One missing key made every native-tool model on that endpoint unusable, and
/// the failure is all-or-nothing — the 400 kills the request before a single
/// token, so there is no partial mode to notice it in.
///
/// Added rather than rewritten: `type` alongside `oneOf` is valid JSON Schema,
/// so nothing that already worked changes shape.
fn object_schema(mut schema: serde_json::Value) -> serde_json::Value {
    match schema.as_object_mut() {
        Some(map) => {
            map.entry("type")
                .or_insert_with(|| serde_json::Value::String("object".into()));
            schema
        }
        // A non-object schema cannot describe named parameters at all; the
        // empty object is what every provider accepts for "takes nothing".
        None => serde_json::json!({ "type": "object", "properties": {} }),
    }
}

/// A tool call requested by the model through the native function-calling API.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NativeToolCall {
    /// Provider-assigned call id (echoed back in the tool-result message).
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Parsed arguments. Kept as a raw `Value::String` when the provider
    /// emitted invalid JSON (nothing is silently dropped).
    pub arguments: serde_json::Value,
}

/// What a request is for, as far as a local model's slots go.
///
/// llama-server's slots are few and their KV caches expensive, so a title or a
/// recap must not take a conversation's slot. The caller knows which it is —
/// only it knows whether the conversation will be resumed — so it says so and
/// the scheduler acts on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CallKind {
    /// A turn of an interactive conversation: the one a person is sitting in
    /// front of. It takes a main slot and keeps it while it lives.
    #[default]
    Session,
    /// Work of the background: a swarm sub-agent's turn. It is a conversation
    /// — it will be resumed, and it has a cache worth keeping — so it takes a
    /// main slot of its own and keeps it, exactly like the conversation a
    /// person is reading. Only a provider that declares no main slot sends it
    /// to the aux one, where there is nowhere else to go (lote 198; lote 140
    /// used to give it the small aux slot).
    Background,
    /// A one-shot: a title, a recap, the web filter, anything never resumed.
    Aux,
}

impl CallKind {
    /// Parse the relay's `blazer_call_kind`. Anything unrecognised is a
    /// conversation: a caller that says nothing must not be quietly demoted to
    /// the aux slot, where its cache would be thrown away.
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("aux") => Self::Aux,
            Some("background") => Self::Background,
            _ => Self::Session,
        }
    }

    /// The name this kind travels under (`blazer_call_kind`), which is also the
    /// name the relay's `CallKind::parse` reads back.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Background => "background",
            Self::Aux => "aux",
        }
    }
}

/// The sticky-routing token of ONE turn, and nothing else.
///
/// `x-codex-turn-state` is Codex's contract with the subscription endpoint: the
/// answer to a turn's first request carries the token in a response header, and
/// the client replays it on every later request of that same turn — retries, a
/// continuation, the calls the tool loop makes after a result. Sending it in
/// another turn is not allowed («would replay the previous turn's
/// sticky-routing token into the next turn, which violates the client/server
/// contract and can cause routing bugs», `core/src/client.rs`), which is why
/// the cell belongs to the turn and not to `ProviderConfig` — that one is built
/// once and shared by every session and every turn.
///
/// Set once, like Codex's `OnceLock`: the first token of a turn is the routing
/// decision, and a later answer cannot move the turn to another backend.
#[derive(Debug, Default)]
pub struct TurnState {
    token: std::sync::Mutex<Option<String>>,
}

impl TurnState {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    /// The token this turn is pinned to, if the endpoint gave one.
    pub fn token(&self) -> Option<String> {
        self.token
            .lock()
            .ok()
            .and_then(|token| token.clone())
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty())
    }

    /// Remember the turn's token. The first one wins.
    pub fn remember(&self, token: &str) {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        if let Ok(mut slot) = self.token.lock() {
            if slot.is_none() {
                *slot = Some(token.to_string());
            }
        }
    }
}

/// Conversation input — provider-independent.
#[derive(Clone, Debug, Default)]
pub struct ChatInput {
    /// System / instruction message.
    pub system: String,
    /// Conversation turns. Use `ChatMessage::text()` for plain turns.
    pub messages: Vec<ChatMessage>,
    /// Per-request temperature override. None = use ProviderConfig default.
    pub temperature: Option<f32>,
    /// Per-request top_p override.
    pub top_p: Option<f32>,
    /// Per-request top_k override.
    pub top_k: Option<u32>,
    /// Per-request presence_penalty override.
    pub presence_penalty: Option<f32>,
    /// Per-request min_p override.
    pub min_p: Option<f32>,
    /// Per-request chat_template_kwargs override (e.g. enable_thinking).
    pub chat_template_kwargs: Option<serde_json::Value>,
    /// Tools to advertise via the provider's native function-calling API.
    /// `None` (default) keeps the text protocol and the exact request shape
    /// from before native support existed.
    pub tools: Option<Vec<NativeToolDef>>,
    /// Provider-native tool-choice directive (OpenAI "auto"/"required"/…).
    /// Only sent alongside `tools`; `None` defaults to "auto".
    pub tool_choice: Option<serde_json::Value>,
    /// Per-request max output tokens override. `None` uses the provider config;
    /// when both are None the request omits `max_tokens` entirely.
    pub max_tokens: Option<u32>,
    /// Per-request reasoning effort. Effort used to live only on the provider
    /// config, which made it a property of the *model* shared by every surface
    /// and every session — so a sub-agent, a compaction pass and the user's turn
    /// all had to think equally hard, and changing it anywhere changed it
    /// everywhere. `None` falls back to the provider config, keeping existing
    /// behaviour for callers that don't set it.
    pub reasoning_effort: Option<String>,
    /// Opaque raw request-body params (provider `request_options` from TOML,
    /// or raw keys forwarded by the relay). Merged into the body verbatim,
    /// never interpreted. Anything Blazer manages wins over these (see
    /// merge_extra_body).
    pub extra_body: Option<serde_json::Value>,
    /// The conversation this request belongs to, when the caller knows it.
    ///
    /// Lives here and NOT on `ProviderConfig` for the same reason
    /// `reasoning_effort` moved: a provider config is built once and shared —
    /// `RuntimeProvider.client` and `client_for_model`'s cache both hand the
    /// same `Arc<dyn LlmProvider>` to every session — so a session id stored
    /// there would leak the first session's id onto every other session's
    /// requests. A conversation id is per-request by nature.
    ///
    /// Currently consumed only to derive the `x-opencode-session` header (see
    /// `opencode_session_header`). `None` falls back to a process-stable id,
    /// so a caller that does not know its session still sends a well-formed
    /// header instead of none at all.
    pub session_id: Option<String>,
    /// The llama-server slot this request must run in, when the caller knows.
    ///
    /// llama.cpp serves `-np N` slots and picks one per request by *least
    /// recently used*, which is not the same as cheapest: on 2026-11-27 a
    /// stray 735-token request picked the slot holding an agent's 43k-token
    /// cache and flattened it, while the other slot held 893 tokens. A caller
    /// that has reserved a slot for a conversation passes it here and the
    /// request goes there; `None` leaves llama.cpp's own choice alone, so
    /// every provider that has no slots (and every local endpoint with none
    /// configured) sees the exact body it saw before.
    pub id_slot: Option<u32>,
    /// Whether this request is a conversation (worth a slot's cache) or a
    /// one-shot (worth nothing). Read by whatever pins slots; harmless to every
    /// provider that has none.
    pub slot_call_kind: CallKind,
    /// The conversation a sub-agent was launched from, when this request is a
    /// sub-agent's. Travels with the request because the relay that books the
    /// call has none of this machine's session files: without it, «what did this
    /// task cost» cannot add the child's calls to its parent. Only ever sent to
    /// a Blazer relay (see `ProviderConfig::blazer_relay`).
    pub session_parent: Option<String>,
    /// The token this TURN is pinned to, when the caller keeps one.
    ///
    /// Shared by every request the agent loop makes inside one turn, so the
    /// endpoint routes them all to the same place; a new turn gets a new cell.
    /// See [`TurnState`] for why it cannot live on the provider config.
    pub turn_state: Option<std::sync::Arc<TurnState>>,
    /// How much image data this REQUEST may carry. `None` uses the defaults
    /// (8 images, 8 MB). Per-request by nature: the agent loop lowers it while
    /// retrying a 413 and may remember a smaller effective ceiling for the
    /// provider, without changing the shared provider client.
    pub image_request_limits: Option<crate::image_limits::ImageRequestLimits>,
}

impl ChatInput {
    /// Enforce the request-level image budget, replacing the oldest images
    /// that do not fit with a text note. Idempotent: removed images are gone,
    /// so a second call sees only what still travels. The conversation text is
    /// untouched.
    pub fn apply_image_request_limits(&mut self) -> crate::image_limits::TrimmedImages {
        let limits = self.image_request_limits.unwrap_or_default();
        crate::image_limits::trim_images_to_limits(&mut self.messages, limits)
    }
}

/// Health status from a provider's health check.
#[derive(Debug, Clone)]
pub struct LlmHealth {
    pub status: String,
    pub slots_idle: Option<usize>,
    pub slots_processing: Option<usize>,
}

/// Events streamed from `LlmProvider::stream_completion`.
#[derive(Debug, Clone)]
pub enum StreamEvent {
    Token {
        content: String,
    },
    /// Native tool calls requested by the model (function-calling mode).
    /// Emitted right before `Done` when the model answered with tool calls.
    ToolCalls(Vec<NativeToolCall>),
    /// A fragment of a native tool call's arguments, as the provider streams
    /// it. Informational only: the complete calls still arrive in `ToolCalls`.
    /// Lets a client show a call being written (the live canvas, 2026-11-02).
    ToolCallDelta {
        /// Position of the call in this turn's batch.
        index: u64,
        /// The tool's name when known (it arrives with the first fragment).
        name: String,
        /// The new piece of the arguments' JSON text.
        fragment: String,
    },
    /// This turn's reasoning in the form the provider will take BACK next turn.
    /// Emitted right before `Done`, and only when there is one — a turn without
    /// reasoning produces exactly the event sequence it always did.
    ///
    /// Distinct from the `<think>` tokens on the `Token` stream: those are for a
    /// human to read, this is the replayable artefact (a signature, an encrypted
    /// blob) that must reach the next request untouched.
    Reasoning(ReasoningTrace),
    /// What the provider says is left of the subscription, when it says
    /// anything.
    ///
    /// Emitted once per turn, as soon as the response headers arrive — before
    /// the first token, because that is when the numbers exist and waiting
    /// would only delay them. Most providers send nothing and this event never
    /// fires; that is the ordinary case and not a failure.
    Usage(Vec<crate::usage::UsageWindow>),
    /// How this turn's input split between fresh tokens and cache, when the
    /// provider says so.
    ///
    /// Emitted once per turn, immediately before `Done` — that is when the
    /// final usage chunk arrives, and `Done` keeps carrying the totals so every
    /// existing construction of it stays valid. Either figure may be `None`
    /// when the provider reports the other one only; both `None` is not
    /// emitted. Nothing here is ever guessed: a provider that says nothing
    /// about the cache produces no event, and `cost.rs` then labels its figure
    /// an upper bound.
    CacheUsage {
        /// Of `tokens_evaluated`, how many were served from cache.
        read: Option<u64>,
        /// Of `tokens_evaluated`, how many were written into the cache this
        /// turn. No OpenAI standard field exists for this, so it is mostly
        /// `None` outside LiteLLM and vLLM.
        written: Option<u64>,
    },
    /// What the provider itself answered about the cache of this call, when it
    /// answers anything (`prompt_cache_diagnostics`, GPT-5.6 and later).
    ///
    /// Emitted once per turn, before `Done`, next to `CacheUsage`: the split
    /// says how much was cached, this says why it was not. Only a request that
    /// names the response it wants to be compared with is answered, so a
    /// provider that was not asked — or one that does not know the feature —
    /// produces no event at all.
    CacheDiagnostics(crate::cache_diag::ProviderCacheDiagnostics),
    Done {
        tokens_predicted: usize,
        tokens_evaluated: usize,
        duration_ms: u64,
        finish_reason: Option<String>,
    },
    Error {
        message: String,
    },
}

// =============================================================================
// Provider configuration
// =============================================================================

/// Which wire protocol to use for a provider.
/// `"anthropic_compat"` (and aliases) → `AnthropicCompatClient`; everything else →
/// `OpenAiCompatClient`.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderKind {
    OpenAiCompat,
    AnthropicCompat,
    /// OpenAI's `/responses`. A third wire format, not a flavour of the second:
    /// turns go in `input`, reasoning is a nested object, and the stream is
    /// typed rather than a sequence of `delta` objects. Chat Completions is not
    /// deprecated, so this is an addition, never a migration.
    OpenAiResponses,
}

impl ProviderKind {
    // Inherent (rather than the `FromStr` trait) so existing call sites keep
    // working without importing the trait.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().replace('-', "_").as_str() {
            "anthropic_compat" | "anthropic" => Self::AnthropicCompat,
            "responses" | "openai_responses" | "codex" => Self::OpenAiResponses,
            // Chat Completions stays the default: OpenAI still supports it and
            // it is the only format every local runtime speaks (llama.cpp,
            // vLLM, SGLang and every OpenAI-compatible relay).
            _ => Self::OpenAiCompat,
        }
    }
}

/// How tool calling is exposed to a model: the classic text protocol
/// (`<tool_call>` blocks driven by the system prompt) or the provider's native
/// function-calling API (`tools` request field, `tool_calls` stream deltas).
/// `Auto` defers the choice to the models.dev per-model `tool_call` flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolMode {
    /// Text protocol (the current behavior) — default everywhere.
    #[default]
    Text,
    /// Native function calling (OpenAI `tools` / Anthropic `tool_use`).
    Native,
    /// Native only when the catalog says the model supports tool calls.
    Auto,
}

/// All fields needed to instantiate any provider.
/// Lote 75 — the prefix a provider id carries when it has to say whose keys it
/// uses.
///
/// In server mode the same provider id can exist on both sides: `mistral` on
/// the server (its keys, its relay) and `mistral` configured in the TUI (this
/// machine's keys, a direct call). The agent names the second one `tui:mistral`
/// and the first one `mistral`. Everything that asks a provider about itself —
/// its effort ladder, its price, its catalogue entry — strips the prefix: the
/// provider's own id is `mistral` either way.
pub const TUI_PROVIDER_PREFIX: &str = "tui:";

/// The provider's own id, with the origin prefix stripped: `tui:mistral` →
/// `mistral`.
pub fn physical_provider_id(provider_id: &str) -> &str {
    provider_id
        .strip_prefix(TUI_PROVIDER_PREFIX)
        .unwrap_or(provider_id)
}

/// The catalogue key for one side of a clash: this machine's provider is
/// prefixed when the server carries a provider with the same id.
pub fn provider_key_for_origin(provider_id: &str, this_machine: bool, clashes: bool) -> String {
    if this_machine && clashes {
        format!("{TUI_PROVIDER_PREFIX}{provider_id}")
    } else {
        provider_id.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct ProviderConfig {
    pub provider: ProviderKind,
    /// Base URL (no trailing slash). `/v1` is appended automatically if absent.
    /// llama.cpp:  "http://localhost:8081"
    /// LM Studio:  "http://localhost:1234"
    /// Ollama:     "http://localhost:11434"
    pub base_url: String,
    /// Optional API key for remote OpenAI-compatible providers.
    /// When omitted, a local placeholder is used to satisfy servers that
    /// require a non-empty Authorization header.
    pub api_key: Option<String>,
    /// Model name — required for all providers (used in the `model` field of the request).
    /// For llama.cpp with a single loaded model, any non-empty string works.
    pub model_name: Option<String>,
    /// `None` means nothing declared this at any level (request, per-model,
    /// provider, or family table) — the clients then omit `temperature` from
    /// the request body and the upstream API applies its own default. There
    /// is deliberately no built-in floor; see `resolve_sampling`.
    pub temperature: Option<f32>,
    /// Declared output-token cap for this (provider, model). `None` means
    /// "nothing declared at any level" — the clients then omit `max_tokens`
    /// from the request body entirely and the upstream API applies its own
    /// default. There is deliberately no built-in floor.
    pub max_tokens: Option<u32>,
    /// Same "omit when unset" rule as `temperature`.
    pub top_p: Option<f32>,
    /// Same "omit when unset" rule as `temperature`. Only ever comes from the
    /// family table (`resolve_sampling`) or the model's own `modelSampling`
    /// block — there is no provider-level user-facing knob for it.
    pub top_k: Option<u32>,
    /// The `modelSampling` block of the model this config runs, both modes
    /// included: the turn picks its own (`for_mode(thinking)`). Filled from the
    /// provider entry by `provider_config_for_entry` and the server's
    /// `LlmConfig::to_provider_config_for`, with `modelTemperatures`/`modelTopP`
    /// folded in as the same layer. See [`Self::turn_sampling`].
    pub model_sampling: crate::sampling::ModelSampling,
    /// The `modelVariants` entry this request runs, when the model picked is a
    /// variant: the name it was picked by and the fields its body adds to this
    /// model's requests. `model_name` above is the REAL model either way — the
    /// one that reaches the endpoint — so every per-model question (context,
    /// sampling, reasoning, price) is answered without knowing about variants.
    /// See `crate::variants`.
    pub variant: Option<crate::variants::VariantBinding>,
    /// Only ever sent when a model or provider explicitly set one. No
    /// built-in default list — see `resolve_sampling`.
    pub stop_sequences: Vec<String>,
    /// Optional OpenAI-compatible reasoning effort ("low", "medium", "high", "max", ...).
    /// When omitted, known models that require it may choose a conservative default.
    pub reasoning_effort: Option<String>,
    /// Whether the loaded model supports vision (image) inputs.
    /// When false, attached images generate a warning text instead of being sent.
    /// Set true only for models like GLM-4V, Gemma3n, Qwen-VL, etc.
    pub vision_supported: bool,
    /// Whether the model takes audio input (`input_audio` parts). When false,
    /// an attached audio file becomes a note to the model instead.
    pub audio_supported: bool,
    /// Whether the model takes video input (`video_url` parts). Same fallback.
    pub video_supported: bool,
    /// Tool-calling mode for this provider. `None` behaves as `ToolMode::Text`
    /// (the current text protocol); native mode must be opted into.
    pub tool_mode: Option<ToolMode>,
    /// Whether this provider's prior-turn reasoning is sent back to it on the
    /// next request (signed Anthropic thinking blocks, encrypted Responses
    /// items, `reasoning_content` on Chat Completions). Default ON. The toggle
    /// governs cost — every replayed token is paid for again. One hard
    /// exception lives in the Anthropic client: with native tools ON, off is
    /// not an option, because the API refuses the turn without the blocks.
    pub preserve_reasoning: bool,
    /// Extra HTTP headers from the provider channel of `provider_options`
    /// (everything the lowering produced except the auth header, which is
    /// carried by `api_key`). Applied verbatim to every request; the headers
    /// blazer manages (authorization / content-type / x-api-key) are skipped.
    pub extra_headers: Vec<(String, String)>,
    /// Extra request-body fields from the provider channel of
    /// `provider_options`. Merged with the same guarded rule as
    /// `ChatInput::extra_body`, AFTER it — the request-level passthrough wins
    /// over the provider-level one, and both lose to managed keys.
    pub extra_body: Option<serde_json::Value>,
    /// First-byte and silence deadlines for this provider's streams, already
    /// resolved from its `source` and any per-provider override (see
    /// `stream_guard`). The default is the generous local one.
    pub stream_limits: crate::stream_guard::StreamLimits,
    /// Ceiling for the image bytes one request may carry, before base64. `None`
    /// uses [`crate::image_limits::DEFAULT_REQUEST_IMAGE_BYTES`]. The agent
    /// loop may lower this in memory after a 413; this is the configured
    /// value from `providers.json`.
    pub max_request_image_bytes: Option<u64>,
    /// Context window for `model_name` when the surface knows it from a source
    /// other than the local catalog — a server's per-model metadata, for a
    /// child agent running on a provider this host cannot describe itself.
    /// `None` lets the local catalog resolve it as before.
    pub context_window_tokens: Option<usize>,
    /// This client talks to a `blazer-server` relay rather than to a provider.
    ///
    /// Two things follow, and both are about who owns a model call:
    ///
    /// * The relay books every call it makes, so a caller here must NOT write
    ///   its own ledger line: the same call in two books is the double count
    ///   this flag exists to prevent.
    /// * The request may carry Blazer's own fields (`blazer_session_id`,
    ///   `blazer_session_parent`). Sent to a real provider they would be
    ///   unknown keys, and a strict one refuses the turn.
    ///
    /// `false` for every provider a person configures: a direct call is booked
    /// by whoever made it, as it always was.
    pub blazer_relay: bool,
    /// This request spends a ChatGPT plan through the **official** path, whose
    /// `api.openai.com/v1/responses` is a restricted variant of the Responses
    /// API: it refuses `temperature`, `max_output_tokens` and a handful of other
    /// fields instead of ignoring them, and its models are the ones whose
    /// default effort is tabulated for the plan.
    ///
    /// It is a flag and not a host test because the host no longer says it: the
    /// official endpoint shares `api.openai.com` with the plain API, so looking
    /// for `chatgpt.com` (which is what this used to do) would silently drop
    /// every guard on the path that needs them most. The builders that know —
    /// the server's provider config and the TUI's subscription config — set it.
    pub chatgpt_plan: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct DirectProviderPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub context_size: Option<u32>,
    pub api_key_env: Option<&'static str>,
    pub provider: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelKind {
    #[default]
    Chat,
    Image,
    Video,
    Speech,
    Embedding,
    /// It listens for a living: audio in, text out.
    Transcription,
}

impl ModelKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Image => "image",
            Self::Video => "video",
            Self::Speech => "speech",
            Self::Embedding => "embedding",
            Self::Transcription => "transcription",
        }
    }

    /// The kind implied by a list of output modalities. models.dev's
    /// `modalities.output` and OpenRouter's `architecture.output_modalities`
    /// say the same thing in the same words, so one rule answers for both.
    ///
    /// `None` when the list says nothing about producing anything else: text
    /// in, text out is a chat model and needs no announcement. Image wins over
    /// video over audio, exactly as the catalogue has been read since the kind
    /// existed — a model that paints and also writes is a model that paints.
    pub fn from_output_modalities(outputs: &[String]) -> Option<Self> {
        if outputs.iter().any(|name| name == "image") {
            Some(Self::Image)
        } else if outputs.iter().any(|name| name == "video") {
            Some(Self::Video)
        } else if outputs.iter().any(|name| name == "audio") {
            Some(Self::Speech)
        } else {
            None
        }
    }

    /// The kind implied by what a model declares it takes and produces:
    /// OpenRouter's `architecture.input_modalities` / `output_modalities` and
    /// models.dev's `modalities.input` / `modalities.output`, which say the
    /// same thing in the same words.
    ///
    /// What it produces is asked first, exactly as before. Then: a model that
    /// produces nothing but text and whose only declared input is audio is a
    /// **transcription** model. That hole is why this rule exists — a whisper
    /// produces text, so `["text"]` on the way out filed it with the models
    /// that talk and every chat picker offered it (08-12); what separates it
    /// is what it *receives*. Never derived from the id.
    ///
    /// An empty list is «nothing declared», not «nothing at all»: a model that
    /// says `[]` about its inputs is not one that only takes audio.
    pub fn from_declared_modalities(
        inputs: Option<&[String]>,
        outputs: Option<&[String]>,
    ) -> Option<Self> {
        if let Some(kind) = outputs.and_then(Self::from_output_modalities) {
            return Some(kind);
        }
        let says_text = outputs.is_some_and(|list| {
            let mut names = list.iter().filter(|name| !name.is_empty());
            names.next().is_some_and(|name| name == "text") && names.next().is_none()
        });
        if !says_text {
            return None;
        }
        let only_audio = inputs.is_some_and(|list| {
            let mut names = list.iter().filter(|name| !name.is_empty());
            names.next().is_some_and(|name| name == "audio") && names.next().is_none()
        });
        only_audio.then_some(Self::Transcription)
    }

    /// Whether a selector of this kind may offer a model whose kind is
    /// `model` (lote 195).
    ///
    /// A selector offers its own kind and nothing else. The one exception is
    /// deliberate: `None` is «nobody describes this model», and the chat
    /// selector is where it is still offered — marked «unknown type» — because
    /// a model newer than every table is exactly the one a person is looking
    /// for, and hiding it from every list at once is worse than offering a
    /// guess the row admits to.
    pub fn offers(self, model: Option<Self>) -> bool {
        match model {
            Some(kind) => kind == self,
            None => self == Self::Chat,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModalityOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

/// One model's hand-written facts. Every field is optional on purpose:
/// `None` means "not set here", so resolution falls through to the catalogue
/// and then to the built-in default. Removing the field is how a user undoes
/// an override, which is why `{}` is a meaningful, empty override.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<ModalityOverrides>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostOverride>,
    /// true = «va en un plan, sin precio por token».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ModelKind>,
}

impl ModelOverride {
    /// True when the user has not set any field. `{}` is a valid request that
    /// means "remove the override", so callers must not store an empty entry.
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelMetadataSourceKind {
    Manual,
    Inherited,
    #[default]
    Default,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelMetadataSource {
    pub kind: ModelMetadataSourceKind,
    /// Only present for `kind: "inherited"`: `models.dev:<provider>/<model>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

impl ModelMetadataSource {
    pub fn manual() -> Self {
        Self {
            kind: ModelMetadataSourceKind::Manual,
            from: None,
        }
    }

    pub fn default_source() -> Self {
        Self {
            kind: ModelMetadataSourceKind::Default,
            from: None,
        }
    }

    pub fn inherited(from: impl Into<String>) -> Self {
        Self {
            kind: ModelMetadataSourceKind::Inherited,
            from: Some(from.into()),
        }
    }
}

/// A resolved value together with where it came from. `None` means there is no
/// data at any layer; the source still says "default", so a UI can tell "not
/// set" from "set to false".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataValue<T> {
    pub value: Option<T>,
    pub source: ModelMetadataSource,
}

impl<T> Default for MetadataValue<T> {
    fn default() -> Self {
        Self {
            value: None,
            source: ModelMetadataSource::default_source(),
        }
    }
}

impl<T> MetadataValue<T> {
    pub fn manual(value: T) -> Self {
        Self {
            value: Some(value),
            source: ModelMetadataSource::manual(),
        }
    }

    pub fn inherited(value: T, from: impl Into<String>) -> Self {
        Self {
            value: Some(value),
            source: ModelMetadataSource::inherited(from),
        }
    }

    pub fn default_with(value: T) -> Self {
        Self {
            value: Some(value),
            source: ModelMetadataSource::default_source(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModalityMetadata {
    pub image: MetadataValue<bool>,
    pub audio: MetadataValue<bool>,
    pub video: MetadataValue<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostMetadata {
    /// true = covered by a plan, so no per-token price applies.
    pub plan: MetadataValue<bool>,
    pub input: MetadataValue<f64>,
    pub output: MetadataValue<f64>,
    pub cache_read: MetadataValue<f64>,
    pub cache_write: MetadataValue<f64>,
}

/// One model with every field resolved and its origin. This is the shape the
/// `/api/backend/model-metadata` route serializes (minus providerId/model,
/// which the route wraps around it).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedModelMetadata {
    pub kind: MetadataValue<ModelKind>,
    pub context_size: MetadataValue<u32>,
    pub output_tokens: MetadataValue<u32>,
    pub inputs: ModalityMetadata,
    pub tool_call: MetadataValue<bool>,
    pub reasoning: MetadataValue<bool>,
    pub effort_values: MetadataValue<Vec<String>>,
    pub cost: CostMetadata,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectProviderCatalogEntry {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    pub base_url: String,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
    /// Whether this provider may be used. `None` is «on»: absent from the file
    /// means active, so every `providers.json` written before this field
    /// existed keeps every provider it declares, and switching one off is the
    /// only thing that ever writes it.
    ///
    /// Off is not gone. The key, the models and every setting stay in the file
    /// — a subscription that lapsed keeps its entry, and the day it is paid
    /// again the whole provider comes back with one boolean. What changes is
    /// that nothing chooses it: no picker, no route, no retry, no child agent.
    /// `None`/`Some(true)` both mean on; see [`Self::is_enabled`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    /// Seconds to wait for the first byte of a stream before giving up. `None`
    /// takes the default for the provider's `source` (see `stream_guard`).
    #[serde(default)]
    pub first_byte_timeout_secs: Option<u64>,
    /// Longest silence, in seconds, allowed between two chunks of a stream that
    /// has started. `None` takes the default for the provider's `source`.
    #[serde(default)]
    pub silence_timeout_secs: Option<u64>,
    /// Models the user explicitly deleted from this provider. `refresh_models`
    /// re-fetches `/v1/models` and merges the live list back in, so without
    /// this suppression set every deleted model reappeared on the next
    /// refresh. Explicitly re-adding a model clears it from here.
    #[serde(default)]
    pub removed_models: Vec<String>,
    /// Model ids the person added to this provider by hand — typed in the
    /// custom-model field, not read from the provider's own `/v1/models`.
    ///
    /// A cloud refresh replaces the list with what the provider publishes, and
    /// an id written by hand is the person saying "this one is mine even if
    /// the provider does not publish it" (a preview, a route name). The refresh
    /// keeps these; only what the provider no longer publishes **and** was
    /// never written by hand goes (13-12, lote 34's ficha reversed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_models: Vec<String>,
    #[serde(default)]
    pub context_size: Option<u32>,
    /// Human label per model id, from models.dev's `name`. The served id is
    /// what the API wants; this is what a person recognises — `k2p7` is
    /// "Kimi K2.7 Code". Absent for anything the catalog does not carry, so
    /// callers fall back to the id.
    #[serde(default)]
    pub model_names: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_context_sizes: BTreeMap<String, u32>,
    /// Per-model maximum output tokens, keyed by model id. Holds both
    /// models.dev `limit.output` values (catalog entries) and user overrides
    /// (persisted to providers.json) — same per-model pattern as
    /// `model_context_sizes`. Beats the provider-level `max_tokens` below.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_output_tokens: BTreeMap<String, u32>,
    /// Per-model wire format ("responses", "anthropic", "openai"), keyed by
    /// model id.
    ///
    /// One provider can serve several formats at once, and models.dev says so
    /// per model rather than per provider — `provider.npm` on the model names
    /// the SDK package that talks to it. OpenCode Zen is the case that forced
    /// this: `muse-spark-1.3-contributor-free` is `@ai-sdk/openai`, served
    /// only over `/responses`, while `nemotron-3.5-lightning-free` has no
    /// per-model package and answers on `/chat/completions`. Asking for Muse
    /// on chat/completions returns a bare `500 Internal server error` — their
    /// router finds no entry for the format and falls through to a catch-all
    /// (verified 2026-09-11 against the live endpoint and their own
    /// `routes/zen/util/handler.ts`).
    ///
    /// Empty means "use the provider-wide format", which is what every
    /// single-format provider wants.
    #[serde(default)]
    pub model_api_formats: BTreeMap<String, String>,
    /// The reasoning-effort values a model actually accepts, keyed by model id.
    ///
    /// Not every model in a provider takes the same ladder, and the difference
    /// is not cosmetic: OpenCode Zen rejects `max` on
    /// `muse-spark-1.3-contributor-free` with a 400 while its paid sibling
    /// accepts it. models.dev publishes the list per model
    /// (`reasoning_options[].values`), so offering anything else is guessing
    /// on the user's behalf and being told off by the provider.
    ///
    /// Empty means the catalogue says nothing, and the full built-in ladder
    /// stays on offer — absence of information is not a restriction.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_effort_values: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub stop_sequences: Vec<String>,
    /// Per-model temperature override, keyed by model id. Beats the
    /// provider-wide `temperature` above — same per-model pattern as
    /// `model_output_tokens`. See `resolve_sampling`.
    #[serde(default)]
    pub model_temperatures: BTreeMap<String, f32>,
    /// Per-model top_p override, keyed by model id. Same pattern as
    /// `model_temperatures`.
    #[serde(default)]
    pub model_top_p: BTreeMap<String, f32>,
    /// Every sampling knob this provider's models take, keyed by model id and
    /// split by mode (`thinking` / `plain`, or a shared block that answers for
    /// both). This is the layer that makes a local model fully configurable
    /// without a rebuild; `modelTemperatures`/`modelTopP` above are read as the
    /// same layer, so a file written before this existed keeps its values. See
    /// `sampling::resolve_turn_sampling` for where it sits in the precedence.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_sampling: BTreeMap<String, crate::sampling::ModelSampling>,
    /// Models with a name of their own that point at a real one and add fields
    /// to the request body — a LoRA the endpoint keeps loaded, switched on per
    /// request. A variant appears in this provider's model list, inherits every
    /// per-model value from the model it names, and sends THAT id plus its
    /// `body`. Written as `modelVariants` in providers.json and
    /// `model_variants` in blazer-server.toml; see `crate::variants`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_variants: BTreeMap<String, crate::variants::ModelVariant>,
    /// Per-model stop sequences, keyed by model id. Beats the provider-wide
    /// `stop_sequences` above. Unlike temperature/top_p there is no family-
    /// table fallback for this — only per model, only when set.
    #[serde(default)]
    pub model_stop_sequences: BTreeMap<String, Vec<String>>,
    /// Per-model reasoning effort ("none", "low", "medium", "high", ...), keyed
    /// by model id. A single provider (e.g. OpenRouter) can host many models
    /// with wildly different reasoning behavior, so this is per-model rather
    /// than a single provider-wide value.
    #[serde(default)]
    pub model_reasoning_efforts: BTreeMap<String, String>,
    #[serde(default)]
    pub vision_supported: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_vision_support: BTreeMap<String, bool>,
    /// What every model of this provider accepts as input ("text", "image",
    /// "audio", "video", "pdf"), declared by hand for providers the catalogue
    /// does not know (PrimaLabs serves MiMo with image and video but, measured
    /// 2026-09-27, no audio). A per-model entry below wins over this.
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
    /// Per-model input modalities, from models.dev `modalities.input`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_input_modalities: BTreeMap<String, Vec<String>>,
    /// Per-model OUTPUT modalities, from models.dev `modalities.output`.
    /// Catalogue-only: it classifies a model as image/video/speech without
    /// ever guessing from its name. Never persisted to providers.json.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_output_modalities: BTreeMap<String, Vec<String>>,
    /// Hand-written facts per model. Wins over the catalogue field by field;
    /// absent means "not set" and lets the catalogue (or the default) speak.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_overrides: BTreeMap<String, ModelOverride>,
    /// Per-model reasoning capability from models.dev (`reasoning: bool`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_reasoning_support: BTreeMap<String, bool>,
    /// Per-model tool-calling mode override ("text" | "native" | "auto"),
    /// keyed by model id. Same per-model pattern as `model_vision_support`.
    #[serde(default)]
    pub model_tool_modes: BTreeMap<String, ToolMode>,
    /// Per-model native tool-calling capability from models.dev (`tool_call: bool`).
    /// Only consulted when the resolved mode is `ToolMode::Auto`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_tool_call: BTreeMap<String, bool>,
    /// Per-model prices (dollars per million tokens) from models.dev's `cost`,
    /// and the place a hand-written providers.json pins its own. A model absent
    /// from this map is *unpriced*, which is a different fact from free: local
    /// endpoints and models the catalogue has no `cost` for must render no cost
    /// widget at all, so nothing here may default a missing model to zero.
    /// The `alias` accepts the snake_case spelling too, because these entries
    /// get written by hand and the rest of the cost fields are models.dev's
    /// snake_case names.
    #[serde(
        default,
        alias = "model_costs",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub model_costs: BTreeMap<String, crate::cost::ModelCost>,
    /// Ceiling for the image bytes one request may carry, before base64.
    /// Overrides [`crate::image_limits::DEFAULT_REQUEST_IMAGE_BYTES`]. Written
    /// as `maxRequestImageBytes` in providers.json.
    #[serde(default)]
    pub max_request_image_bytes: Option<u64>,
    /// llama-server slots reserved for conversations, and the slot that takes
    /// everything else. Empty / `None` means "nothing reserved": requests
    /// leave `id_slot` out and llama.cpp chooses a slot, exactly as before.
    /// Names go in camelCase (`agentSlots`, `auxSlot`) because providers.json
    /// is hand-written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_slots: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aux_slot: Option<u32>,
    /// Keep the KV cache of a conversation that leaves its slot on disk.
    /// Absent means off, and absence is what every other provider writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_cache_to_disk: Option<bool>,
    /// Ceiling, in GB, for those files. Absent takes the built-in 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_cache_max_gb: Option<u32>,
}

impl DirectProviderCatalogEntry {
    /// Whether this provider is on. Absent — and an explicit `true` — both
    /// mean on; only `Some(false)` switches it off. One answer for every
    /// surface, so a picker and a route cannot disagree about what the same
    /// file says.
    pub fn is_enabled(&self) -> bool {
        self.enabled != Some(false)
    }
}

/// The sentence a surface shows when a session asks for a provider that is
/// switched off: what happened, and the two ways out.
///
/// Shared and written here, in both languages, because the same mistake is
/// reachable from every surface — the web's Ajustes and the TUI's `/provider`
/// are the two doors to the same switch, and the person reading it is looking
/// at a failed turn, not at a configuration file. Naming the provider matters:
/// a session that kept it can be weeks old, and «a provider is disabled» does
/// not say which one.
pub fn disabled_provider_message(provider_id: &str) -> String {
    format!(
        "Proveedor desactivado: actívalo en Ajustes → Proveedores o elige otro ({provider_id}). / \
         Provider disabled: turn it on in Settings → Providers or choose another ({provider_id})."
    )
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum DirectProviderCatalogFile {
    Wrapped {
        providers: Vec<DirectProviderCatalogEntry>,
    },
    List(Vec<DirectProviderCatalogEntry>),
}

pub const DIRECT_PROVIDER_PRESETS: &[DirectProviderPreset] = &[
    DirectProviderPreset {
        id: "openrouter",
        label: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        default_model: "anthropic/claude-sonnet-4",
        context_size: None,
        api_key_env: Some("OPENROUTER_API_KEY"),
        provider: None,
    },
    DirectProviderPreset {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        context_size: None,
        api_key_env: Some("OPENAI_API_KEY"),
        provider: None,
    },
    DirectProviderPreset {
        id: "ollama",
        label: "Ollama (local)",
        base_url: "http://localhost:11434/v1",
        default_model: "qwen2.5-coder",
        context_size: None,
        api_key_env: None,
        provider: None,
    },
    DirectProviderPreset {
        id: "lmstudio",
        label: "LM Studio (local)",
        base_url: "http://localhost:1234/v1",
        default_model: "local-model",
        context_size: None,
        api_key_env: None,
        provider: None,
    },
    DirectProviderPreset {
        id: "llamacpp",
        label: "llama.cpp",
        base_url: "http://localhost:8081",
        default_model: "local-model",
        context_size: None,
        api_key_env: None,
        provider: None,
    },
    DirectProviderPreset {
        id: "opencode-go",
        label: "OpenCode Go",
        base_url: "https://opencode.ai/zen/go/v1",
        default_model: "opencode-go/kimi-k2.6",
        context_size: Some(1_000_000),
        api_key_env: Some("OPENCODE_API_KEY"),
        provider: None,
    },
    DirectProviderPreset {
        id: "deepseek",
        label: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        default_model: "deepseek-chat",
        context_size: None,
        api_key_env: Some("DEEPSEEK_API_KEY"),
        provider: None,
    },
    DirectProviderPreset {
        id: "anthropic",
        label: "Anthropic",
        base_url: "https://api.anthropic.com/v1",
        default_model: "claude-sonnet-4-5",
        context_size: None,
        api_key_env: Some("ANTHROPIC_API_KEY"),
        provider: Some("anthropic_compat"),
    },
    DirectProviderPreset {
        id: "groq",
        label: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        default_model: "llama-3.3-70b-versatile",
        context_size: None,
        api_key_env: Some("GROQ_API_KEY"),
        provider: None,
    },
];

/// The providers file the environment names, if it names one.
///
/// `BLAZER_PROVIDERS_FILE` is the name; `CODEX_PROVIDERS_FILE` is kept as an
/// alias so an install that came from the tool this grew out of keeps the
/// catalogue it wrote. The alias used to win over the documented variable in
/// the read path, which let a leftover from another tool point a running
/// install somewhere else; now it loses, and [`old_providers_file_in_use`] is
/// how a surface says it is the one being followed — the same thing `auth.rs`
/// did for the credential store.
fn providers_file_env() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_PROVIDERS_FILE").map(PathBuf::from) {
        return Some(explicit);
    }
    let alias = std::env::var_os("CODEX_PROVIDERS_FILE").map(PathBuf::from)?;
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::warn!(
            "CODEX_PROVIDERS_FILE is set: it is an alias of BLAZER_PROVIDERS_FILE, and the \
             Blazer name wins when both are set"
        );
    });
    Some(alias)
}

/// The other tool's name for the providers file, when it is the one in force.
///
/// `Some("CODEX_PROVIDERS_FILE")` only while `BLAZER_PROVIDERS_FILE` is unset:
/// with both set there is nothing to warn about, because the Blazer name wins.
pub fn old_providers_file_in_use() -> Option<&'static str> {
    if std::env::var_os("BLAZER_PROVIDERS_FILE").is_some() {
        return None;
    }
    std::env::var_os("CODEX_PROVIDERS_FILE").map(|_| "CODEX_PROVIDERS_FILE")
}

fn provider_catalog_paths(anchor: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    if let Some(explicit) = providers_file_env() {
        paths.push(explicit);
    }

    // The same folder the manager writes to: `writable_config_dir()`. It used to
    // be `home_dir().join(".blazer")`, so a build under test read the person's
    // `providers.json` while it wrote its own (02-12).
    paths.push(crate::machine_guard::blazer_dir().join("providers.json"));

    if let Some(anchor) = anchor {
        let mut current = if anchor.is_dir() {
            anchor.to_path_buf()
        } else {
            anchor.parent().unwrap_or(anchor).to_path_buf()
        };
        loop {
            paths.push(current.join(".blazer").join("providers.json"));
            paths.push(current.join("blazer-providers.json"));
            if !current.pop() {
                break;
            }
        }
    }

    paths
}

/// The directory the writable config stores live in: the real `~/.blazer`, or
/// the barrier's temporary directory in a build under test.
///
/// The same promise [`crate::machine_guard`] already keeps for the sessions,
/// the memory and the client config. These five stores were left out of it, so
/// the server's suite resolved `~/.blazer` and read the person's own
/// `routes.json` — a file an old test left naming a provider that no longer
/// exists, which made an unrelated vision test fail (02-12).
fn writable_config_dir() -> Option<PathBuf> {
    Some(crate::machine_guard::blazer_dir())
}

/// The path the provider manager writes to: the explicit override if set,
/// otherwise `<config dir>/providers.json` (the real `~/.blazer`, or the
/// barrier's own directory under test). None only if there is no home dir and
/// no override (writes are then impossible).
pub fn writable_providers_path() -> Option<PathBuf> {
    if let Some(explicit) = providers_file_env() {
        return Some(explicit);
    }
    writable_config_dir().map(|dir| dir.join("providers.json"))
}

/// The path the route manager writes to: sits beside `providers.json` so both
/// live in the same writable directory. `BLAZER_ROUTES_FILE` env override takes

/// Build the `ProviderConfig` a direct host uses to talk to one configured
/// provider, for one model.
///
/// Shared so that "which provider am I on" and "which providers could a child
/// use" are answered the same way everywhere. Direct hosts used to derive this
/// only for the one provider the user had selected, which is why a child agent
/// pinned to any other configured provider had nothing to be built from.
///
/// The API key is passed in already resolved. Credential lookup is
/// namespace-aware and belongs to the host — this crate does not know which
/// namespace a given surface is authenticating under, and guessing is how a
/// key from one context leaks into another. The entry's own `api_key` /
/// `api_key_env` are used only as a fallback, because those are part of the
/// provider's own configuration rather than a stored credential.
/// Whether `model` on this provider accepts `modality` as input: the model's
/// own catalogue entry first, then the provider-wide declaration, else no.
fn accepts_input(entry: &DirectProviderCatalogEntry, model: Option<&str>, modality: &str) -> bool {
    declared_input_modalities(Some(entry), None, model)
        .is_some_and(|inputs| inputs.iter().any(|input| input.eq_ignore_ascii_case(modality)))
}

/// The input modalities declared for `model`, in the order every surface reads
/// them — the same order the server resolves with: the catalogue's per-model
/// list (that is where the person's own `providers.json` lands, and a value
/// written by hand wins), then the per-model list in `declared` (what the
/// provider's own `/models` said, stored by whoever refreshed it), and only
/// then the provider-wide `input_modalities`. A per-model answer always beats a
/// provider-wide one.
///
/// A variant inherits from the model it points at: what is declared for the
/// base model answers for the variant's own name too, so a picker and a turn
/// see the same modalities whichever name was picked.
pub fn declared_input_modalities<'a>(
    entry: Option<&'a DirectProviderCatalogEntry>,
    declared: Option<&'a std::collections::BTreeMap<String, Vec<String>>>,
    model: Option<&str>,
) -> Option<&'a Vec<String>> {
    let per_model = model.and_then(|name| {
        let lookup = |entry: Option<&'a DirectProviderCatalogEntry>,
                      declared: Option<&'a std::collections::BTreeMap<String, Vec<String>>>,
                      name: &str| {
            entry
                .and_then(|entry| entry.model_input_modalities.get(name))
                .or_else(|| declared.and_then(|declared| declared.get(name)))
        };
        lookup(entry, declared, name).or_else(|| {
            let base = entry.and_then(|entry| {
                Some(crate::variants::base_model(&entry.model_variants, name))
            });
            match base {
                Some(base) if base != name => lookup(entry, declared, base),
                _ => None,
            }
        })
    });
    per_model.or_else(|| entry.and_then(|entry| entry.input_modalities.as_ref()))
}

/// What one model is known to do, as the pickers paint it: `vision`, `audio`,
/// `video`, `tools`, `reasoning`. Empty when nothing declares anything, so a
/// row says nothing rather than claiming «no».
///
/// The per-model layers are the same ones `declared_input_modalities` reads,
/// so a picker and a turn cannot disagree about what a model takes.
pub fn model_capabilities(
    entry: Option<&DirectProviderCatalogEntry>,
    declared: Option<&DeclaredModelFacts>,
    model: &str,
) -> Vec<String> {
    // A variant inherits the per-model facts of the model it points at, the
    // way `declared_input_modalities` already inherits its input list: what
    // the base declares answers for the variant's own name in the picker.
    let base = entry
        .map(|entry| crate::variants::base_model(&entry.model_variants, model))
        .unwrap_or(model);
    // One per-model lookup, variant-aware: the model's own entry when a map
    // names it, else the entry of the model it points at.
    let lookup = |map: Option<&std::collections::BTreeMap<String, bool>>| {
        map.and_then(|map| {
            map.get(model)
                .or_else(|| (base != model).then(|| map.get(base)).flatten())
        })
        .copied()
        .unwrap_or(false)
    };
    let flag = |map: Option<&std::collections::BTreeMap<String, bool>>| lookup(map);
    let inputs = declared_input_modalities(
        entry,
        declared.map(|facts| &facts.model_input_modalities),
        Some(model),
    );
    capabilities_from(
        inputs,
        lookup(entry.map(|entry| &entry.model_vision_support))
            || flag(declared.map(|facts| &facts.model_vision_support)),
        lookup(entry.map(|entry| &entry.model_tool_call))
            || flag(declared.map(|facts| &facts.model_tool_call)),
        lookup(entry.map(|entry| &entry.model_reasoning_support))
            || flag(declared.map(|facts| &facts.model_reasoning_support)),
    )
}

/// The list the pickers paint, from the four facts that decide it. One rule for
/// the terminal and the web: the server resolves its own maps with this, and so
/// does the direct TUI.
pub fn capabilities_from(
    inputs: Option<&Vec<String>>,
    vision_flag: bool,
    tool_flag: bool,
    reasoning_flag: bool,
) -> Vec<String> {
    let has = |modality: &str| {
        inputs.is_some_and(|inputs| {
            inputs
                .iter()
                .any(|input| input.eq_ignore_ascii_case(modality))
        })
    };
    let mut capabilities = Vec::new();
    if has("image") || vision_flag {
        capabilities.push("vision".to_string());
    }
    for kind in ["audio", "video"] {
        if has(kind) {
            capabilities.push(kind.to_string());
        }
    }
    if tool_flag {
        capabilities.push("tools".to_string());
    }
    if reasoning_flag {
        capabilities.push("reasoning".to_string());
    }
    capabilities
}

/// Whether the catalogue says `model` takes images: the per-model flag, then
/// the model's own input list, then the provider's flag, then the provider's
/// input list. `None` when nothing declares it — the caller then keeps its
/// default and the first refusal from the provider settles it.
pub fn declared_vision(entry: &DirectProviderCatalogEntry, model: Option<&str>) -> Option<bool> {
    // A variant's vision is its model's, like every other per-model fact.
    let model = model.map(|name| crate::variants::base_model(&entry.model_variants, name));
    let model_entry = model.and_then(|name| entry.model_vision_support.get(name).copied());
    let model_inputs = model
        .and_then(|name| entry.model_input_modalities.get(name))
        .map(|inputs| inputs.iter().any(|input| input == "image"));
    let provider_inputs = entry
        .input_modalities
        .as_ref()
        .map(|inputs| inputs.iter().any(|input| input == "image"));
    model_entry
        .or(model_inputs)
        .or(entry.vision_supported)
        .or(provider_inputs)
}

pub fn provider_config_for_entry(
    entry: &DirectProviderCatalogEntry,
    model: Option<&str>,
    api_key: Option<String>,
) -> ProviderConfig {
    // What the person picked, which may be a variant's own name.
    let picked = model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .or_else(|| {
            entry
                .default_model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(str::to_string)
        })
        .or_else(|| entry.models.first().cloned());

    // A variant inherits everything from the model it points at: every
    // per-model lookup below runs on THAT id, and only what the variant block
    // says itself (its sampling) is laid on top. The id the request carries is
    // the real model too — see `variant` below.
    let variant = picked
        .as_deref()
        .and_then(|name| crate::variants::binding(&entry.model_variants, name));
    let model = picked
        .as_deref()
        .map(|name| crate::variants::base_model(&entry.model_variants, name).to_string())
        .or_else(|| picked.clone());

    let per_model = |map: &std::collections::BTreeMap<String, u32>| {
        model.as_deref().and_then(|name| map.get(name).copied())
    };

    let (temperature, top_p, top_k, stop_sequences) = resolve_sampling(
        model.as_deref(),
        entry.temperature,
        entry.top_p,
        &entry.stop_sequences,
        &entry.model_stop_sequences,
    );

    // The model's own block, for both modes, with the older per-model maps read
    // as the same layer. The turn picks its mode at request time. A variant's
    // own numbers win over the model's, knob by knob.
    let model_sampling = model
        .as_deref()
        .map(|name| {
            entry
                .model_sampling
                .get(name)
                .cloned()
                .unwrap_or_default()
                .with_legacy_values(
                    entry.model_temperatures.get(name).copied(),
                    entry.model_top_p.get(name).copied(),
                )
        })
        .map(|block| match picked.as_deref() {
            Some(name) => match crate::variants::sampling_for(&entry.model_variants, name) {
                Some(higher) => block.overlaid_by(higher),
                None => block,
            },
            None => block,
        })
        .unwrap_or_default();

    ProviderConfig {
        provider: entry
            .provider
            .as_deref()
            .map(ProviderKind::from_str)
            .unwrap_or(ProviderKind::OpenAiCompat),
        base_url: entry.base_url.clone(),
        api_key: api_key
            .filter(|key| !key.trim().is_empty())
            .or_else(|| {
                entry
                    .api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .map(str::to_string)
            })
            .or_else(|| {
                entry
                    .api_key_env
                    .as_deref()
                    .and_then(|var| std::env::var(var).ok())
                    .map(|key| key.trim().to_string())
                    .filter(|key| !key.is_empty())
            }),
        temperature,
        top_p,
        top_k,
        model_sampling,
        // Per-model beats the provider-wide cap, same precedence the pickers use.
        max_tokens: per_model(&entry.model_output_tokens).or(entry.max_tokens),
        stop_sequences,
        reasoning_effort: model
            .as_deref()
            .and_then(|name| entry.model_reasoning_efforts.get(name).cloned()),
        vision_supported: declared_vision(entry, model.as_deref()).unwrap_or(false),
        audio_supported: accepts_input(entry, model.as_deref(), "audio"),
        video_supported: accepts_input(entry, model.as_deref(), "video"),
        tool_mode: model
            .as_deref()
            .and_then(|name| entry.model_tool_modes.get(name).copied()),
        model_name: model,
        variant,
        stream_limits: stream_limits_for_entry(entry),
        max_request_image_bytes: entry.max_request_image_bytes,
        ..ProviderConfig::default()
    }
}

/// The stream deadlines of a configured provider: the default for its `source`
/// (or for its address when it declared none), with its own overrides on top.
pub fn stream_limits_for_entry(
    entry: &DirectProviderCatalogEntry,
) -> crate::stream_guard::StreamLimits {
    crate::stream_guard::StreamLimits::for_endpoint(entry.source.as_deref(), &entry.base_url)
        .with_overrides(entry.first_byte_timeout_secs, entry.silence_timeout_secs)
}

/// Every configured direct provider, as configs a child agent could be built
/// from — not just the one the host happens to be talking to.
///
/// `resolve_key` is the host's namespace-aware credential lookup, called once
/// per provider id.
pub fn direct_provider_catalog_configs(
    entries: &[DirectProviderCatalogEntry],
    mut resolve_key: impl FnMut(&str) -> Option<String>,
) -> std::collections::HashMap<String, ProviderConfig> {
    entries
        .iter()
        .map(|entry| {
            (
                entry.id.clone(),
                provider_config_for_entry(entry, None, resolve_key(&entry.id)),
            )
        })
        .collect()
}

/// priority; otherwise derives from the providers path.
pub fn writable_routes_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_ROUTES_FILE") {
        return Some(PathBuf::from(explicit));
    }
    writable_providers_path().map(|p| p.with_file_name("routes.json"))
}

/// The path the Deep Research settings (`[research]` + `[tools.web]` runtime
/// overrides) write to: sits beside `providers.json`/`routes.json` in the same
/// writable directory. `BLAZER_RESEARCH_SETTINGS_FILE` env override takes
/// priority; otherwise derives from the providers path.
pub fn writable_research_settings_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_RESEARCH_SETTINGS_FILE") {
        return Some(PathBuf::from(explicit));
    }
    writable_providers_path().map(|p| p.with_file_name("research-settings.json"))
}

/// The path the skills settings (`[agent] skills_enabled` runtime override)
/// write to: sits beside `providers.json`/`routes.json` in the same writable
/// directory, so a toggle from the web UI survives a restart without anyone
/// editing server.toml on the box. `BLAZER_SKILLS_SETTINGS_FILE` env override
/// takes priority; otherwise derives from the providers path.
pub fn writable_skills_settings_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_SKILLS_SETTINGS_FILE") {
        return Some(PathBuf::from(explicit));
    }
    writable_providers_path().map(|p| p.with_file_name("skills-settings.json"))
}

/// The path the commit-signature switch writes to
/// (`[git] coauthor` of the web's Settings modal). Sits beside
/// `providers.json` and `skills-settings.json`, in the same writable
/// directory, so a toggle from the web survives a restart without anyone
/// editing server.toml on the box. `BLAZER_COAUTHOR_SETTINGS_FILE` env override
/// takes priority; otherwise derives from the providers path.
pub fn writable_coauthor_settings_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_COAUTHOR_SETTINGS_FILE") {
        return Some(PathBuf::from(explicit));
    }
    writable_providers_path().map(|p| p.with_file_name("coauthor-settings.json"))
}

/// The path the web's starred models write to (`GET`/`PUT
/// /api/model-favorites`). Sits beside `providers.json` and
/// `coauthor-settings.json`, in the same writable directory, so the same
/// favourites come up on the phone and on a second computer — the star used to
/// live in one browser's `localStorage` and nowhere else (lote 206, decision
/// 5.3). `BLAZER_MODEL_FAVORITES_FILE` env override takes priority; otherwise
/// derives from the providers path.
pub fn writable_model_favorites_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_MODEL_FAVORITES_FILE") {
        return Some(PathBuf::from(explicit));
    }
    writable_providers_path().map(|p| p.with_file_name("model-favorites.json"))
}

/// The path the notices' preference writes to (`GET`/`POST
/// /api/settings/notify`): whether Blazer may put a notice on any of the
/// person's devices, and for what.
///
/// It sits beside the other per-topic stores so one answer travels between the
/// phone, the laptop and the TUI (decision 6.4). What does *not* travel — the
/// browser's permission and its push subscription — is each device's own.
/// `BLAZER_NOTIFY_SETTINGS_FILE` env override takes priority; otherwise derives
/// from the providers path.
pub fn writable_notify_settings_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_NOTIFY_SETTINGS_FILE") {
        return Some(PathBuf::from(explicit));
    }
    writable_providers_path().map(|p| p.with_file_name("notify-settings.json"))
}

fn seed_direct_provider_catalog() -> Vec<DirectProviderCatalogEntry> {
    DIRECT_PROVIDER_PRESETS
        .iter()
        .map(|preset| DirectProviderCatalogEntry {
            id: preset.id.to_string(),
            label: Some(preset.label.to_string()),
            base_url: preset.base_url.to_string(),
            default_model: Some(preset.default_model.to_string()),
            models: vec![preset.default_model.to_string()],
            manual_models: Vec::new(),
            enabled: None,
            removed_models: Vec::new(),
            api_key_env: preset.api_key_env.map(|s| s.to_string()),
            api_key: None,
            provider: Some("openai_compat".to_string()),
            source: None,
            first_byte_timeout_secs: None,
            silence_timeout_secs: None,
            context_size: preset.context_size,
            model_names: Default::default(),
            model_context_sizes: BTreeMap::new(),
            model_output_tokens: BTreeMap::new(),
            model_api_formats: BTreeMap::new(),
            model_effort_values: BTreeMap::new(),
            temperature: None,
            max_tokens: None,
            top_p: None,
            stop_sequences: Vec::new(),
            model_temperatures: BTreeMap::new(),
            model_top_p: BTreeMap::new(),
            model_sampling: BTreeMap::new(),
            model_variants: BTreeMap::new(),
            model_stop_sequences: BTreeMap::new(),
            model_reasoning_efforts: BTreeMap::new(),
            vision_supported: None,
            model_vision_support: BTreeMap::new(),
            input_modalities: None,
            model_input_modalities: BTreeMap::new(),
            model_output_modalities: BTreeMap::new(),
            model_overrides: BTreeMap::new(),
            model_reasoning_support: BTreeMap::new(),
            model_tool_modes: BTreeMap::new(),
            model_tool_call: BTreeMap::new(),
            model_costs: BTreeMap::new(),
            max_request_image_bytes: None,
            agent_slots: Vec::new(),
            aux_slot: None,
            slot_cache_to_disk: None,
            slot_cache_max_gb: None,
        })
        .collect()
}

/// Fold the flat per-model maps written by older versions into
/// `model_overrides`. Those maps mixed hand-written values with gap-filled
/// catalogue data and had no way to tell them apart; from now on the file is
/// the user's, so anything already there is read as manual. The maps are left
/// in place for readers that still expect them, but `persist_provider_config`
/// stops writing them.
pub fn fold_legacy_model_maps(entry: &mut DirectProviderCatalogEntry) {
    let mut models: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    models.extend(entry.model_context_sizes.keys().cloned());
    models.extend(entry.model_output_tokens.keys().cloned());
    models.extend(entry.model_vision_support.keys().cloned());
    models.extend(entry.model_input_modalities.keys().cloned());
    models.extend(entry.model_tool_call.keys().cloned());
    models.extend(entry.model_reasoning_support.keys().cloned());
    models.extend(entry.model_effort_values.keys().cloned());
    models.extend(entry.model_costs.keys().cloned());

    for model in models {
        let mut over = entry.model_overrides.remove(&model).unwrap_or_default();
        if over.context_size.is_none() {
            over.context_size = entry.model_context_sizes.get(&model).copied();
        }
        if over.output_tokens.is_none() {
            over.output_tokens = entry.model_output_tokens.get(&model).copied();
        }
        let mut inputs = over.inputs.take().unwrap_or_default();
        if inputs.image.is_none() {
            inputs.image = entry.model_vision_support.get(&model).copied();
        }
        if let Some(list) = entry.model_input_modalities.get(&model) {
            if inputs.image.is_none() {
                inputs.image = Some(list.iter().any(|m| m == "image"));
            }
            if inputs.audio.is_none() {
                inputs.audio = Some(list.iter().any(|m| m == "audio"));
            }
            if inputs.video.is_none() {
                inputs.video = Some(list.iter().any(|m| m == "video"));
            }
        }
        if inputs != ModalityOverrides::default() {
            over.inputs = Some(inputs);
        }
        if over.tool_call.is_none() {
            over.tool_call = entry.model_tool_call.get(&model).copied();
        }
        if over.reasoning.is_none() {
            over.reasoning = entry.model_reasoning_support.get(&model).copied();
        }
        if over.effort_values.is_none() {
            over.effort_values = entry.model_effort_values.get(&model).cloned();
        }
        if let Some(cost) = entry.model_costs.get(&model) {
            let mut override_cost = over.cost.take().unwrap_or_default();
            override_cost.input.get_or_insert(cost.input);
            override_cost.output.get_or_insert(cost.output);
            if let Some(value) = cost.cache_read {
                override_cost.cache_read.get_or_insert(value);
            }
            if let Some(value) = cost.cache_write {
                override_cost.cache_write.get_or_insert(value);
            }
            over.cost = Some(override_cost);
        }
        if !over.is_empty() {
            entry.model_overrides.insert(model, over);
        }
    }
}

/// Forget the flat per-model maps after folding them into `model_overrides`.
/// Called on the write path so a file never goes back to carrying inherited
/// data in the old shape.
pub fn clear_legacy_model_maps(entry: &mut DirectProviderCatalogEntry) {
    entry.model_context_sizes.clear();
    entry.model_output_tokens.clear();
    entry.model_vision_support.clear();
    entry.model_input_modalities.clear();
    entry.model_tool_call.clear();
    entry.model_reasoning_support.clear();
    entry.model_effort_values.clear();
    entry.model_costs.clear();
}

fn normalize_direct_provider_entry(
    mut entry: DirectProviderCatalogEntry,
) -> Option<DirectProviderCatalogEntry> {
    entry.id = entry.id.trim().to_lowercase();
    entry.base_url = crate::expand_env_placeholders(&entry.base_url)
        .trim()
        .trim_end_matches('/')
        .to_string();
    entry.label = entry
        .label
        .take()
        .map(|value| crate::expand_env_placeholders(&value))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    entry.default_model = entry
        .default_model
        .take()
        .map(|value| crate::expand_env_placeholders(&value))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    entry.models = entry
        .models
        .iter()
        .map(|value| crate::expand_env_placeholders(value))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect();
    entry.api_key_env = entry
        .api_key_env
        .take()
        .map(|value| crate::expand_env_placeholders(&value))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    entry.api_key = entry
        .api_key
        .take()
        .map(|value| crate::expand_env_placeholders(&value))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    entry.provider = entry
        .provider
        .take()
        .map(|value| crate::expand_env_placeholders(&value))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    entry.source = entry
        .source
        .take()
        .map(|value| crate::expand_env_placeholders(&value))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    entry.stop_sequences = entry
        .stop_sequences
        .iter()
        .map(|value| crate::expand_env_placeholders(value))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect();
    entry.model_context_sizes = entry
        .model_context_sizes
        .into_iter()
        .map(|(model, size)| {
            (
                crate::expand_env_placeholders(&model).trim().to_string(),
                size,
            )
        })
        .filter(|(model, size)| !model.is_empty() && *size > 0)
        .collect();
    entry.model_output_tokens = entry
        .model_output_tokens
        .into_iter()
        .map(|(model, tokens)| {
            (
                crate::expand_env_placeholders(&model).trim().to_string(),
                tokens,
            )
        })
        .filter(|(model, tokens)| !model.is_empty() && *tokens > 0)
        .collect();
    entry.model_vision_support = entry
        .model_vision_support
        .into_iter()
        .map(|(model, supported)| {
            (
                crate::expand_env_placeholders(&model).trim().to_string(),
                supported,
            )
        })
        .filter(|(model, _)| !model.is_empty())
        .collect();
    entry.model_reasoning_efforts = entry
        .model_reasoning_efforts
        .into_iter()
        .map(|(model, effort)| {
            (
                crate::expand_env_placeholders(&model).trim().to_string(),
                crate::expand_env_placeholders(&effort).trim().to_string(),
            )
        })
        .filter(|(model, effort)| !model.is_empty() && !effort.is_empty())
        .collect();

    if entry.id.is_empty() || entry.base_url.is_empty() {
        return None;
    }

    if let Some(default_model) = entry.default_model.clone() {
        if !entry.models.iter().any(|value| value == &default_model) {
            entry.models.insert(0, default_model);
        }
    }

    Some(entry)
}

pub fn parse_provider_catalog_bytes(text: &str) -> Vec<DirectProviderCatalogEntry> {
    let parsed: Result<DirectProviderCatalogFile, _> = serde_json::from_str(text);
    let entries = match parsed {
        Ok(DirectProviderCatalogFile::Wrapped { providers }) => providers,
        Ok(DirectProviderCatalogFile::List(list)) => list,
        Err(_) => return Vec::new(),
    };
    entries
        .into_iter()
        .filter_map(normalize_direct_provider_entry)
        .collect()
}

fn parse_provider_catalog_file(path: &Path) -> Vec<DirectProviderCatalogEntry> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_provider_catalog_bytes(&text)
}

/// What every file the catalog is built from looked like: its path and, when it
/// exists, its length and modification time. Two loads with the same
/// fingerprint would read exactly the same bytes.
type CatalogFingerprint = Vec<(PathBuf, Option<(u64, std::time::SystemTime)>)>;

fn catalog_fingerprint(anchor: Option<&Path>) -> CatalogFingerprint {
    let mut paths = provider_catalog_paths(anchor);
    if let Some(cache) = crate::models_dev::cache_path() {
        paths.push(cache);
    }
    paths
        .into_iter()
        .map(|path| {
            let seen = std::fs::metadata(&path)
                .ok()
                .filter(|meta| meta.is_file())
                .map(|meta| (meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH)));
            (path, seen)
        })
        .collect()
}

struct CatalogSlot {
    fingerprint: CatalogFingerprint,
    catalog: Arc<Vec<DirectProviderCatalogEntry>>,
}

/// One slot per anchor. A handful of anchors exist per process (the project,
/// sometimes none), so a short list is enough; the oldest is dropped past it.
static CATALOG_CACHE: std::sync::Mutex<Vec<CatalogSlot>> = std::sync::Mutex::new(Vec::new());
const CATALOG_CACHE_SLOTS: usize = 8;

/// The provider catalog, built once and shared until one of its files changes.
///
/// Building it parses the baked models.dev snapshot and `~/.blazer/models.json`
/// (about 4 MB each) and merges every providers file between `anchor` and `/`.
/// The TUI header asks for it to name the model, so rebuilding it per call put
/// the whole parse inside the frame: 50-250 ms of a quiet screen, measured
/// 2026-10-08. A `stat` per source file is all a hit costs.
pub fn load_direct_provider_catalog_shared(
    anchor: Option<&Path>,
) -> Arc<Vec<DirectProviderCatalogEntry>> {
    let fingerprint = catalog_fingerprint(anchor);
    {
        let slots = CATALOG_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(slot) = slots.iter().find(|slot| slot.fingerprint == fingerprint) {
            return Arc::clone(&slot.catalog);
        }
    }
    // Built outside the lock: a slow first build must not stall other threads
    // asking for a different anchor. Two threads racing on the same miss both
    // build, and the second insert simply replaces the first.
    let catalog = Arc::new(build_direct_provider_catalog(anchor));
    let mut slots = CATALOG_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    slots.retain(|slot| slot.fingerprint != fingerprint);
    // Same paths, older contents: that anchor's previous build is stale now.
    let paths: Vec<&PathBuf> = fingerprint.iter().map(|(path, _)| path).collect();
    slots.retain(|slot| {
        slot.fingerprint
            .iter()
            .map(|(path, _)| path)
            .collect::<Vec<_>>()
            != paths
    });
    if slots.len() >= CATALOG_CACHE_SLOTS {
        slots.remove(0);
    }
    slots.push(CatalogSlot {
        fingerprint,
        catalog: Arc::clone(&catalog),
    });
    catalog
}

/// Ids of the providers declared in a providers file the user or the project
/// owns (`provider_catalog_paths`), regardless of whether a key is present:
/// writing an endpoint down *is* configuring it.
fn declared_provider_ids(anchor: Option<&Path>) -> std::collections::BTreeSet<String> {
    let mut ids = std::collections::BTreeSet::new();
    for path in provider_catalog_paths(anchor) {
        if !path.is_file() {
            continue;
        }
        for entry in parse_provider_catalog_file(&path) {
            ids.insert(entry.id);
        }
    }
    ids
}

/// Whether this entry carries a usable credential: an inline `api_key`, or an
/// `api_key_env` whose variable is set and non-empty. An entry that needs no
/// key but declares neither (a bare catalogue row) does not count: it is a
/// description of the world, not a configured endpoint.
fn entry_has_available_key(entry: &DirectProviderCatalogEntry) -> bool {
    entry
        .api_key
        .as_deref()
        .map(str::trim)
        .is_some_and(|key| !key.is_empty())
        || entry
            .api_key_env
            .as_deref()
            .is_some_and(|var| std::env::var(var).is_ok_and(|value| !value.trim().is_empty()))
}

/// The catalogue a picker browses to *add* a provider: the templates Blazer
/// knows (its own seeds and models.dev), minus every id the user already
/// declared in a providers file.
///
/// `build_direct_provider_catalog` merges the user's own entries on purpose —
/// resolving a configured provider by id needs them — but that merge must not
/// feed a list whose job is offering *new* endpoints. It did: the web form
/// listed the id somebody typed (`mistral-1`) as a second template next to the
/// real `Mistral`, so clicking it offered to add what already existed. The
/// configured provider keeps its row in "Mis providers"; here it is not a
/// template.
pub fn load_provider_catalog_templates(anchor: Option<&Path>) -> Vec<DirectProviderCatalogEntry> {
    let declared = declared_provider_ids(anchor);
    load_direct_provider_catalog_shared(anchor)
        .iter()
        .filter(|entry| !declared.contains(&entry.id) && entry.is_enabled())
        .cloned()
        .collect()
}

/// The providers this machine can actually dial: those declared in its own
/// providers files, plus any that already have a key available. models.dev
/// describes the world — `morph` is in it whether or not the user has an
/// account — and offering that catalogue in a picker offers endpoints that
/// fail when chosen.
///
/// One answer for both the agents form and the per-task model modal; the
/// source marker (`"cloud"`) cannot tell them apart, which is what the old
/// `source == "models.dev"` filter got wrong.
///
/// A provider switched off is not one of them: this is the list every picker
/// and every child agent reads, and the whole point of the switch is that the
/// key stays and nothing chooses it (lote 163). The full catalogue still
/// resolves it, `load_direct_provider_catalog_shared`, for the one screen that
/// names it and for a session that has to be told what is off.
pub fn load_configured_provider_catalog(anchor: Option<&Path>) -> Vec<DirectProviderCatalogEntry> {
    let declared = declared_provider_ids(anchor);
    load_direct_provider_catalog_shared(anchor)
        .iter()
        .filter(|entry| entry.is_enabled())
        .filter(|entry| declared.contains(&entry.id) || entry_has_available_key(entry))
        .cloned()
        .collect()
}

/// [`load_configured_provider_catalog`] plus the providers whose credential
/// lives in the auth store — what `/key` writes. Such a key is in no catalog
/// entry, so the filter above cannot see it: the provider the TUI runs on was
/// missing from the agents form and from `/models` while every other part of
/// the client happily dialed it.
///
/// `namespaces` are the ones to look in (`auth_lookup_namespaces`), because
/// only the caller knows which scope its connection reads.
pub fn load_keyed_provider_catalog(
    anchor: Option<&Path>,
    namespaces: &[String],
) -> Vec<DirectProviderCatalogEntry> {
    let mut entries = load_configured_provider_catalog(anchor);
    if namespaces.is_empty() {
        return entries;
    }
    let Ok(store) = crate::auth::AuthStore::load() else {
        return entries;
    };
    let already: std::collections::HashSet<String> =
        entries.iter().map(|entry| entry.id.clone()).collect();
    for entry in load_direct_provider_catalog_shared(anchor).iter() {
        if already.contains(entry.id.as_str()) || !entry.is_enabled() {
            continue;
        }
        if namespaces
            .iter()
            .any(|namespace| store.get_api_key(namespace, &entry.id).is_some())
        {
            entries.push(entry.clone());
        }
    }
    entries
}

fn build_direct_provider_catalog(anchor: Option<&Path>) -> Vec<DirectProviderCatalogEntry> {
    let mut merged = std::collections::BTreeMap::new();

    for seed in seed_direct_provider_catalog() {
        merged.insert(seed.id.clone(), seed);
    }

    // models.dev baked snapshot — overrides the minimal const seeds, but user/
    // project files (merged below) still win. `models_dev_ids` remembers which
    // ids models.dev itself vouches for, so the fallback fill below (a
    // full-catalog scan per model) is only ever paid by the handful of
    // providers that actually need it, not by these ~200+ baked-in entries
    // scanning each other's thousands of models for nothing.
    let mut models_dev_ids = std::collections::HashSet::new();
    for entry in crate::models_dev::baked_snapshot() {
        models_dev_ids.insert(entry.id.clone());
        merged.insert(entry.id.clone(), entry.clone());
    }

    // Refreshed models.dev cache (~/.blazer/models.json) — fresher than the baked
    // snapshot, still below user/project files.
    for entry in crate::models_dev::cached_entries() {
        models_dev_ids.insert(entry.id.clone());
        merged.insert(entry.id.clone(), entry);
    }

    for path in provider_catalog_paths(anchor) {
        if !path.is_file() {
            continue;
        }
        for mut entry in parse_provider_catalog_file(&path) {
            // Providers files are the user's own; their flat per-model maps
            // were written by older versions and are manual by definition.
            fold_legacy_model_maps(&mut entry);
            // A file that re-declares a provider the catalogue already knows
            // replaces its entry whole, and what the file does not mention is
            // not a denial: picking a provider in the picker writes its id, its
            // base url and its model, nothing else. That is how models.dev's
            // native tool-call flag for `zai-glm-5-3-flash` disappeared and the
            // model went out in prose with no `tools` in the request, answering
            // «Voy a obtener el contenido de la página…» and ending the turn
            // (lote 117). Keep the catalogue's per-model facts, gap-filled: a
            // flag the file does write still wins.
            if let Some(known) = merged.get(&entry.id) {
                for (model, flag) in &known.model_tool_call {
                    entry.model_tool_call.entry(model.clone()).or_insert(*flag);
                }
            }
            merged.insert(entry.id.clone(), entry);
        }
    }

    let mut entries: Vec<DirectProviderCatalogEntry> = merged.into_values().collect();
    // Gap-fill per-model metadata for providers models.dev doesn't know at
    // all (a user's PrimaLabs connection, id "primalabs") or only partially
    // describes: the MODELS they serve are usually catalogued elsewhere
    // (PrimaLabs' MiMo is xiaomi's own `mimo-v2.6-pro`). Snapshot first —
    // filling must read every entry's own (pre-fill) data, not another
    // entry's already-filled copy. Restricted to non-models.dev ids: running
    // this (an O(models-in-entry × models-in-whole-catalog) scan) over every
    // one of the ~200 models.dev entries too made a single catalog load do
    // tens of millions of string comparisons for a fallback none of them
    // needed — that pathological cost is what made a plain provider-config
    // reload (`normalized_provider_configs`) look hung.
    let snapshot = entries.clone();
    for entry in entries.iter_mut() {
        if !models_dev_ids.contains(&entry.id) {
            crate::models_dev::fill_model_metadata_from_origins(entry, &snapshot);
        }
        // A variant nobody can honour is dropped here, with the reason in the
        // log: this reader feeds every picker and every dial, and one wrong
        // block must not cost the provider. The strict reader
        // (`providers_store::load_strict_at`) is where it becomes an error.
        let provider_id = entry.id.clone();
        crate::variants::drop_invalid(&provider_id, entry);
    }
    entries
}

pub fn resolve_direct_provider(
    anchor: Option<&Path>,
    provider: &str,
) -> Option<DirectProviderCatalogEntry> {
    let normalized = provider.trim().to_lowercase();
    let alias = match normalized.as_str() {
        "llama.cpp" => "llamacpp",
        other => other,
    };

    load_direct_provider_catalog_shared(anchor)
        .iter()
        .find(|entry| entry.id == alias)
        .cloned()
}

/// Whether `model`, as served by `entry`, supports native tool calls: the
/// entry's own flag, else the flag of the same model at its origin elsewhere in
/// the catalog (same name normalization as the rest of the origin lookup).
/// The second step matters for providers models.dev does not list: their
/// `models` holds only the ids someone wrote down, so a model picked later from
/// the provider's live list never got the origin fill.
pub fn model_tool_call_flag(
    entry: &DirectProviderCatalogEntry,
    model: &str,
    catalog: &[DirectProviderCatalogEntry],
) -> Option<bool> {
    if let Some(flag) = entry.model_tool_call.get(model) {
        return Some(*flag);
    }
    // Excluded by the index rather than by copying the catalogue without this
    // entry: that copy was six megabytes of entries per model, on a path every
    // tool-mode resolution walks.
    let index = crate::models_dev::CatalogIndex::build(catalog);
    index
        .origin_metadata(model, catalog, Some(&entry.id))
        .and_then(|meta| meta.tool_call)
}

/// Resolve the effective tool-calling mode for `(provider, model)`.
///
/// Precedence, highest first:
///   1. Per-model override in the catalog entry (`model_tool_modes`).
///   2. Provider-level default (`ProviderConfig::tool_mode`).
///   3. The mode resolved so far being `Auto` + the models.dev `tool_call`
///      flag for the model → `Native`.
///   4. `Text` otherwise.
///
/// `Text` is always the fallback, so existing providers keep the text
/// protocol unless native calling is explicitly opted into.
pub fn resolve_tool_mode(
    catalog_entry: Option<&DirectProviderCatalogEntry>,
    provider_default: Option<ToolMode>,
    catalog_tool_call_flag: Option<bool>,
    model: &str,
) -> ToolMode {
    let resolved = catalog_entry
        .and_then(|entry| entry.model_tool_modes.get(model))
        .copied()
        .or(provider_default);
    match resolved {
        Some(ToolMode::Native) => ToolMode::Native,
        Some(ToolMode::Text) => ToolMode::Text,
        // Auto, or nothing configured at all: when the catalogue says the
        // model has native tool calling, native wins. A model trained on
        // native calls drifts to its own function syntax when asked to write
        // tool markup in prose (2026-10-21, mimo-v2.6-flash emitting
        // function-style XML inside tool blocks), and the prose parser must
        // not be what stands between the model and its tools. Explicit Text
        // above remains the escape hatch for providers whose native path is
        // broken.
        _ if catalog_tool_call_flag == Some(true) => ToolMode::Native,
        _ => ToolMode::Text,
    }
}

/// Read a `[connection] tool_mode` value. An unreadable value is not a reason
/// to pick a mode for the user, so it reads as "not set".
pub fn parse_tool_mode_setting(raw: &str) -> Option<ToolMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "native" => Some(ToolMode::Native),
        "text" => Some(ToolMode::Text),
        "auto" => Some(ToolMode::Auto),
        _ => None,
    }
}

/// The tool-calling mode for a direct connection to `(provider, model)`.
///
/// One rule for every surface that builds an agent on this machine (the TUI
/// and the headless host of `blazer run`), so they cannot drift apart: the
/// host once built its agent without asking, fell back to the text protocol,
/// and a model trained on native calls answered in its own markup that nobody
/// parsed.
///
/// Order: the user's `[connection] tool_mode` wins outright; then the
/// catalogue (per-model override, else native wherever the model is flagged
/// for tool calls); a provider the catalogue does not know follows its API
/// format, where only the Responses API is native.
pub fn direct_connection_tool_mode(
    forced: Option<ToolMode>,
    provider_id: Option<&str>,
    api_format: &str,
    model: &str,
    catalog: &[DirectProviderCatalogEntry],
) -> ToolMode {
    if let Some(forced) = forced {
        return forced;
    }
    let Some(provider_id) = provider_id else {
        return ToolMode::Text;
    };
    let wanted = crate::models_dev::normalize_provider_id(provider_id);
    let Some(entry) = catalog.iter().find(|entry| entry.id == wanted) else {
        return match api_format {
            "responses" => ToolMode::Native,
            _ => ToolMode::Text,
        };
    };
    resolve_tool_mode(
        Some(entry),
        Some(ToolMode::Auto),
        model_tool_call_flag(entry, model, catalog),
        model,
    )
}

/// Reserve used by the compaction budget when no output limit is declared.
/// This is NOT the request's max output tokens: it only sizes how much of the
/// context window compaction keeps free for the next response, so it keeps a
/// concrete default even though the request itself has no floor anymore.
pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 4096;

/// The context window a model nobody gave a number runs with.
///
/// 32k (decision of 10-12; it was 16 384). It is the number a provider created
/// without a window gets — the web form, `add_provider` — and the one the
/// selector reports as «the default» while still saying the window is unknown,
/// so the person can set a real one by hand. Nothing here invents a window for
/// a model the catalogue knows: a declared or catalogued value always wins.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: u32 = 32_768;

/// Resolve the maximum output tokens for a (provider, model) pair.
///
/// Precedence, highest first:
///   1. Per-model user override (`model_output_tokens` in providers.json /
///      blazer-client.toml).
///   2. Per-model models.dev `limit.output` (catalog `model_output_tokens`).
///   3. Provider-level `maxTokens`.
///   4. Nothing — `None`. The request then omits `max_tokens` and the
///      upstream API applies its own cap. No artificial floor.
///
/// Zero values are treated as "unset" and skipped, matching the per-model
/// map conventions elsewhere (`model_context_sizes`).
pub fn resolve_max_output_tokens(
    user_override: Option<u32>,
    catalog_output: Option<u32>,
    provider_max: Option<u32>,
) -> Option<u32> {
    user_override
        .filter(|v| *v > 0)
        .or_else(|| catalog_output.filter(|v| *v > 0))
        .or_else(|| provider_max.filter(|v| *v > 0))
}

/// The old hardcoded sampling triple every provider got regardless of what it
/// actually was — a llama.cpp-flavoured temperature/top_p/stop token baked
/// into `ProviderConfig::default()` and the provider-creation paths in
/// blazer-server. Named so the detector and any test asserting "this is the
/// old bug" read the same numbers.
pub const LEGACY_BAKED_TEMPERATURE: f32 = 0.2;
pub const LEGACY_BAKED_TOP_P: f32 = 0.95;
pub const LEGACY_BAKED_STOP: &str = "<|im_end|>";

/// True only when temperature/top_p/stop are EXACTLY the old baked-in triple.
/// Used to treat an already-saved provider entry as "never actually set" on
/// load, so it falls through to the family table / omission instead of
/// carrying forward a value nobody chose. A lone temperature of 0.2, or a
/// top_p of 0.95 without the other two, is a real user choice and is left
/// untouched — only the exact triple is the fingerprint of the old bug.
pub fn is_legacy_baked_sampling(
    temperature: Option<f32>,
    top_p: Option<f32>,
    stop_sequences: &[String],
) -> bool {
    temperature == Some(LEGACY_BAKED_TEMPERATURE)
        && top_p == Some(LEGACY_BAKED_TOP_P)
        && stop_sequences.len() == 1
        && stop_sequences[0] == LEGACY_BAKED_STOP
}

/// Per-model-family sampling recommendations, consulted only when neither the
/// model nor the provider declares a value. Mirrors OpenCode's per-family
/// table (`packages/opencode/src/provider/transform.ts`, functions
/// `temperature`/`topP`/`topK`) as far as blazer's request types can carry
/// it (no per-request `topK` plumbing beyond `ChatInput`/`ProviderConfig`).
/// Start narrow — everything not listed here stays `None` (omitted), which is
/// always safe; a wrong guess (like the old 0.2 default) is not.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FamilySamplingDefaults {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
}

pub fn family_sampling_defaults(model_name: &str) -> FamilySamplingDefaults {
    let id = model_name.to_ascii_lowercase();

    // Qwen3.5 family and derivatives (e.g. "ornith"): Qwen's own "thinking,
    // coding" recommendation. Evidenced live 2026-09-27 — Ornith 35B run at
    // temperature 0.2 (near-greedy) looped endlessly, exactly what Qwen's own
    // docs warn a low temperature causes on this family.
    if id.contains("ornith") || id.contains("qwen3.5") || id.contains("qwen3-5") {
        return FamilySamplingDefaults {
            temperature: Some(0.6),
            top_p: Some(0.95),
            top_k: Some(20),
        };
    }
    // Kimi K2 family (OpenCode transform.ts `temperature`/`topP`): the
    // thinking/2.5-ish variants want temperature 1.0, the base K2 wants 0.6;
    // only the 2.5-ish variants also carry a top_p.
    if id.contains("kimi-k2") {
        let is_25_or_thinking = ["thinking", "k2.", "k2p", "k2-5"]
            .iter()
            .any(|needle| id.contains(needle));
        return FamilySamplingDefaults {
            temperature: Some(if is_25_or_thinking { 1.0 } else { 0.6 }),
            top_p: ["kimi-k2.5", "kimi-k2p5", "kimi-k2-5"]
                .iter()
                .any(|needle| id.contains(needle))
                .then_some(0.95),
            top_k: None,
        };
    }
    if id.contains("glm-4.6") || id.contains("glm-4.7") {
        return FamilySamplingDefaults {
            temperature: Some(1.0),
            top_p: None,
            top_k: None,
        };
    }
    if id.contains("minimax-m2") {
        let wide_top_k = ["m2.", "m25", "m21"]
            .iter()
            .any(|needle| id.contains(needle));
        return FamilySamplingDefaults {
            temperature: Some(1.0),
            top_p: Some(0.95),
            top_k: Some(if wide_top_k { 40 } else { 20 }),
        };
    }
    // Gemini's own sampling defaults, for the generations OpenCode lists as
    // needing them (2.5, 3-flash/pro, 3.1, 3.5-flash-but-not-lite). Approximated
    // with substring checks rather than porting the regex list verbatim (no
    // `regex` dependency in this crate yet), which is close enough for the
    // model ids blazer actually sees.
    if id.contains("gemini") {
        let needs_defaults = id.contains("gemini-2.5")
            || id.contains("gemini-2-5")
            || id.contains("gemini-3-flash")
            || id.contains("gemini-3-pro")
            || id.contains("gemini-3.1")
            || id.contains("gemini-3-1")
            || ((id.contains("gemini-3.5-flash") || id.contains("gemini-3-5-flash"))
                && !id.contains("lite"));
        if needs_defaults {
            return FamilySamplingDefaults {
                temperature: Some(1.0),
                top_p: Some(0.95),
                top_k: Some(64),
            };
        }
        return FamilySamplingDefaults::default();
    }
    // DeepSeek V4 flash preview build: top_p only (OpenCode topP()).
    if id.contains("deepseek-v4-flash-0731") || id.contains("deepseek-v4-flash:0731") {
        return FamilySamplingDefaults {
            temperature: None,
            top_p: Some(0.95),
            top_k: None,
        };
    }

    FamilySamplingDefaults::default()
}

/// Resolve the sampling triple (temperature, top_p, top_k, stop_sequences)
/// that a `ProviderConfig` carries, given everything a provider entry can
/// declare. Shared by `provider_config_for_entry` (client-side
/// `DirectProviderCatalogEntry`) and blazer-server's `LlmConfig`:
///
///   1. Provider-wide value — UNLESS it is exactly the old baked-in triple
///      (`is_legacy_baked_sampling`), which is treated as never set.
///   2. Family table (`family_sampling_defaults`), temperature/top_p/top_k only —
///      stop sequences never get a family default (rule: only per model, only
///      when set, no default list anywhere).
///   3. Omitted (`None` / empty vec).
///
/// The per-model layer — `modelSampling`, with `modelTemperatures`/`modelTopP`
/// read as the same layer, and `modelStopSequences` — is NOT applied here: it
/// sits above the family card and is resolved per turn, by mode, in
/// [`ProviderConfig::turn_sampling`] (`sampling::resolve_turn_sampling`). Only
/// stop sequences are per model at this stage, because no card or family table
/// ever names one.
pub fn resolve_sampling(
    model: Option<&str>,
    provider_temperature: Option<f32>,
    provider_top_p: Option<f32>,
    provider_stop_sequences: &[String],
    model_stop_sequences: &std::collections::BTreeMap<String, Vec<String>>,
) -> (Option<f32>, Option<f32>, Option<u32>, Vec<String>) {
    let legacy = is_legacy_baked_sampling(
        provider_temperature,
        provider_top_p,
        provider_stop_sequences,
    );
    let provider_temperature = if legacy { None } else { provider_temperature };
    let provider_top_p = if legacy { None } else { provider_top_p };
    let provider_stop_sequences: &[String] = if legacy { &[] } else { provider_stop_sequences };

    let family = model.map(family_sampling_defaults).unwrap_or_default();

    let temperature = provider_temperature.or(family.temperature);
    let top_p = provider_top_p.or(family.top_p);
    let top_k = family.top_k;
    let stop_sequences = model
        .and_then(|m| model_stop_sequences.get(m).cloned())
        .unwrap_or_else(|| provider_stop_sequences.to_vec());

    (temperature, top_p, top_k, stop_sequences)
}

impl ProviderConfig {
    /// The sampling one turn runs with, every layer included and every field
    /// decided on its own: the request (where the agent profile and the TUI's
    /// generation settings land, because the loop copies them into
    /// `ChatInput`), then the model's `modelSampling` block for this mode, then
    /// the family card, then this provider's own values, then the family table.
    ///
    /// `model` is the id the request names: it keys the model block and the
    /// family table, and it is what the card is looked up by. The order itself
    /// lives in [`crate::sampling::resolve_turn_sampling`]; this is only the
    /// bridge between it and a `ChatInput`.
    pub fn turn_sampling(
        &self,
        model: &str,
        input: &ChatInput,
        thinking: bool,
    ) -> crate::sampling::SamplingParams {
        let request = crate::sampling::SamplingParams {
            temperature: input.temperature,
            top_p: input.top_p,
            top_k: input.top_k,
            min_p: input.min_p,
            presence_penalty: input.presence_penalty,
            // No per-request field for these two: they are a model's
            // configuration, not something a caller asks for mid-turn.
            ..Default::default()
        };
        let model_layer = self.model_sampling.for_mode(thinking);
        let card = crate::reasoning::sampling_for_mode(model, thinking);
        let provider = crate::sampling::SamplingParams {
            temperature: self.temperature,
            top_p: self.top_p,
            top_k: self.top_k,
            ..Default::default()
        };
        crate::sampling::resolve_turn_sampling(
            &request,
            &model_layer,
            card.as_ref(),
            &provider,
            &family_sampling_defaults(model),
        )
    }

    /// Which of those values this endpoint will actually take, and the filter
    /// that drops the rest with one line in the log. Every client that puts
    /// sampling on the wire goes through both.
    pub fn accepted_sampling(
        &self,
        model: &str,
        values: crate::sampling::SamplingParams,
    ) -> crate::sampling::SamplingParams {
        crate::sampling::enforce_support(
            values,
            crate::sampling::sampling_support(self, model),
            &self.base_url,
        )
    }
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            provider: ProviderKind::OpenAiCompat,
            base_url: "http://localhost:8081".into(),
            api_key: None,
            model_name: None,
            // Nothing declared: the request omits temperature and the
            // provider applies its own default (see `resolve_sampling`).
            // This used to be a llama.cpp-flavoured 0.7/0.95/`<|im_end|>`
            // baked in regardless of provider, which is exactly the bug
            // `resolve_sampling` exists to fix.
            temperature: None,
            // No declared cap by default: the request omits max_tokens.
            max_tokens: None,
            top_p: None,
            top_k: None,
            model_sampling: crate::sampling::ModelSampling::default(),
            // A plain model is no variant: nothing extra goes in its body.
            variant: None,
            stop_sequences: Vec::new(),
            reasoning_effort: None,
            vision_supported: true,
            audio_supported: false,
            video_supported: false,
            tool_mode: None,
            preserve_reasoning: true,
            extra_headers: Vec::new(),
            extra_body: None,
            stream_limits: crate::stream_guard::StreamLimits::default(),
            max_request_image_bytes: None,
            context_window_tokens: None,
            // A provider someone configured is a real one: its calls are booked
            // by whoever made them, and no Blazer-only field goes on the wire.
            blazer_relay: false,
            // Only the builders that know a plan credential set this (see the
            // field's own note); a URL is not enough to tell any more.
            chatgpt_plan: false,
        }
    }
}

// =============================================================================
// Raw passthrough (provider_options / request_options) merge guards
// =============================================================================

/// Body keys blazer manages itself (see reasoning.rs and the client body
/// builders). Raw passthrough can NEVER set these — not even when the body
/// does not have them yet — so a TOML typo can't silently rewire
/// reasoning/thinking/cache behavior.
///
/// `temperature` is here because **a deliberate omission is as managed as a
/// value set**. The Responses client drops `temperature` from reasoning
/// requests on purpose, since reasoning models reject it; without this entry,
/// rule (c) below saw an absent key and helpfully put a raw one back, turning
/// every reasoning turn into a 400 for anyone with `temperature` in their TOML.
/// Nothing is lost by managing it: blazer has a first-class temperature
/// (`ProviderConfig`/`ChatInput`), so every other client already sets the key
/// and rule (b) was skipping the raw one regardless.
///
/// `stream_options` likewise: the Chat Completions client sets it itself, and
/// the Responses endpoint (ChatGPT subscription) rejects the key outright. A
/// TUI in server mode relays a chat body that carries it, so without this
/// entry every relayed turn to a Responses provider was a 400.
const MANAGED_BODY_KEYS: [&str; 9] = [
    "reasoning",
    "reasoning_effort",
    "thinking",
    "output_config",
    "generationConfig",
    "cache_control",
    "chat_template_kwargs",
    "temperature",
    "stream_options",
];

/// Whether Blazer writes this body key itself, so no hand-written layer may
/// set it. The one list is [`MANAGED_BODY_KEYS`], and it answers both the raw
/// passthrough (dropped with a warning) and a model variant's `body` (refused
/// at load: a block nobody will honour is a typo, not an instruction).
pub fn is_managed_body_key(key: &str) -> bool {
    MANAGED_BODY_KEYS.contains(&key)
}

/// Merge raw passthrough params into a request body, guarded so explicit
/// blazer-managed values always win. Call AFTER the body is fully built.
/// Per key of `extra`, in order:
/// a) managed key (reasoning/thinking/cache_control/…) → dropped with a
///    warning, even if absent from the body;
/// b) key already present in the body (model, messages, temperature, tools…) →
///    the explicit value wins, the raw one is skipped;
/// c) anything else → inserted verbatim, nested values included.
pub(crate) fn merge_extra_body(body: &mut serde_json::Value, extra: Option<&serde_json::Value>) {
    let (Some(body_map), Some(extra_map)) =
        (body.as_object_mut(), extra.and_then(|e| e.as_object()))
    else {
        return;
    };
    for (key, value) in extra_map {
        if MANAGED_BODY_KEYS.contains(&key.as_str()) {
            warn!("raw passthrough body key '{key}' dropped: managed by blazer");
            continue;
        }
        if body_map.contains_key(key) {
            debug!("raw passthrough body key '{key}' skipped: explicit value wins");
            continue;
        }
        body_map.insert(key.clone(), value.clone());
    }
}

/// Apply user-supplied extra headers onto a request, skipping the ones blazer
/// manages (auth/content-type) — the apiKey already traveled its own path
/// (lowering → `ProviderConfig::api_key`), so a raw `authorization` header
/// must never override it.
pub(crate) fn apply_extra_headers(
    mut req: reqwest::RequestBuilder,
    extra_headers: &[(String, String)],
) -> reqwest::RequestBuilder {
    for (name, value) in extra_headers {
        if matches!(
            name.to_ascii_lowercase().as_str(),
            "authorization" | "content-type" | "x-api-key"
        ) {
            warn!("raw passthrough header '{name}' skipped: managed by blazer");
            continue;
        }
        req = req.header(name, value);
    }
    req
}

/// The header OpenCode Go uses to key its prompt cache by conversation.
///
/// OpenCode announced on 2026-09-03 that "starting 09/06 requests missing this
/// header may error", so this is a hard requirement now and not merely the
/// caching optimization their docs describe. Their docs still say only that it
/// lets them "optimize prompt caching" — they do NOT specify a value format,
/// so we send the conversation id we already have and keep it opaque.
pub(crate) const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

/// Extract the lowercased host from a URL, without pulling in a URL parser.
///
/// Deliberately parses rather than substring-matches: `is_opencode_endpoint`
/// decides who receives a session identifier, and
/// `https://opencode.ai@evil.com/` is a request to *evil.com* — userinfo comes
/// first, so the host is whatever follows the LAST '@'.
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    // The authority ends at the first '/', '?' or '#'.
    let authority = rest.find(['/', '?', '#']).map_or(rest, |i| &rest[..i]);
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    // IPv6 literals keep their brackets; any port follows the closing one.
    let host = match host_port.find(']') {
        Some(end) => &host_port[..=end],
        None => host_port.split(':').next().unwrap_or(host_port),
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// True when this URL is one of OpenCode's own endpoints.
///
/// Matches on the HOST, not on the configured provider id: the id is
/// user-editable (`providers.json`), so an `opencode-go` provider could point
/// anywhere and a provider named anything else could point at OpenCode. The
/// path is deliberately not part of the match, so this survives OpenCode
/// moving `/zen/go/v1` somewhere else; every endpoint on the host is theirs,
/// so a wider host match cannot hand the identifier to a third party.
pub(crate) fn is_opencode_endpoint(url: &str) -> bool {
    url_host(url).is_some_and(|host| host == "opencode.ai" || host.ends_with(".opencode.ai"))
}

/// Last-resort conversation id: stable for the life of this process.
///
/// Used when the caller could not tell us its session (one-shot helpers, the
/// relay forwarding somebody else's request). A per-process id is a worse
/// caching hint than a real conversation id, but the 09/06 rule is about the
/// header being PRESENT — a slightly stale cache partition beats a 4xx.
fn process_fallback_session_id() -> &'static str {
    static PROCESS_SESSION_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PROCESS_SESSION_ID.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

/// Turn a session id into something that is legal in an HTTP header value.
///
/// Blazer session ids are UUIDs by default, but a host may supply its own and
/// they are only ever validated as *filesystem*-safe (`is_safe_session_id`),
/// never as header-safe. A value outside a conservative token set is hashed
/// instead of dropped: the point is a value that is STABLE for one
/// conversation and distinct between conversations, and a digest is both.
fn opencode_session_value(session_id: Option<&str>) -> String {
    let Some(raw) = session_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return process_fallback_session_id().to_string();
    };
    let token_safe = raw.len() <= 200
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if token_safe {
        return raw.to_string();
    }
    let digest = <sha2::Sha256 as sha2::Digest>::digest(raw.as_bytes());
    digest.iter().take(16).fold(String::new(), |mut acc, byte| {
        use std::fmt::Write as _;
        let _ = write!(acc, "{byte:02x}");
        acc
    })
}

/// Decide the `x-opencode-session` header for one request, if any.
///
/// Pure so the policy is testable without a live endpoint. Returns `None` for
/// every non-OpenCode endpoint (Anthropic, Cerebras, a local llama.cpp) — this
/// identifier is sent to OpenCode and nobody else — and for a request whose
/// `extra_headers` already carry the header, because a value the user pinned
/// through `provider_options` is a deliberate choice and outranks ours.
pub(crate) fn opencode_session_header(
    url: &str,
    session_id: Option<&str>,
    extra_headers: &[(String, String)],
) -> Option<(&'static str, String)> {
    if !is_opencode_endpoint(url) {
        return None;
    }
    if extra_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(OPENCODE_SESSION_HEADER))
    {
        return None;
    }
    Some((OPENCODE_SESSION_HEADER, opencode_session_value(session_id)))
}

/// Apply [`opencode_session_header`] to a request. Call AFTER
/// `apply_extra_headers` so a user-supplied value is already on the request.
pub(crate) fn apply_opencode_session_header(
    req: reqwest::RequestBuilder,
    url: &str,
    session_id: Option<&str>,
    extra_headers: &[(String, String)],
) -> reqwest::RequestBuilder {
    match opencode_session_header(url, session_id, extra_headers) {
        Some((name, value)) => req.header(name, value),
        None => req,
    }
}

/// Normalize a Blazer server URL into the OpenAI-compatible relay base
/// URL exposed by `blazer-server`.
///
/// Local surfaces such as the TUI and FenixPad embed `blazer-core` directly but
/// may still use a remote `blazer-server` as the LLM endpoint. This keeps that
/// recipe shared instead of duplicating it per UI.
pub fn server_relay_base_url(server_url: &str) -> Result<String> {
    let base = server_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(anyhow!("server URL cannot be empty"));
    }

    if base.ends_with("/v1") {
        Ok(base.to_string())
    } else {
        Ok(format!("{}/v1", base))
    }
}

/// Build the shared provider config for local-agent surfaces that route LLM
/// traffic through a `blazer-server` relay.
///
/// This is intentionally OpenAI-compatible and keyless: auth, if any, belongs at
/// the server boundary. The server then resolves its active backend provider.
pub fn server_relay_provider_config(
    server_url: &str,
    model: impl Into<String>,
) -> Result<ProviderConfig> {
    let model = model.into();
    let model = model.trim();
    if model.is_empty() {
        return Err(anyhow!("server relay model cannot be empty"));
    }

    Ok(ProviderConfig {
        provider: ProviderKind::OpenAiCompat,
        base_url: server_relay_base_url(server_url)?,
        api_key: None,
        model_name: Some(model.to_string()),
        // The relay itself can transport OpenAI-compatible image parts. The
        // server-side active provider still decides whether the selected model
        // truly supports vision, but local clients must not drop images before
        // they reach the relay.
        vision_supported: true,
        // Same for audio and video: the relay carries them and the server
        // drops what the real model does not take, with the note. Dropping
        // them here told the model "does not accept video" for one that does.
        audio_supported: true,
        video_supported: true,
        reasoning_effort: None,
        // The relay enforces the real provider's limits and says which one
        // tripped; this client only bounds a relay that is itself dead.
        stream_limits: crate::stream_guard::StreamLimits::BEHIND_RELAY,
        // The relay books this call, so this process must not book it too.
        blazer_relay: true,
        ..ProviderConfig::default()
    })
}

pub fn direct_provider_preset(provider: &str) -> Option<&'static DirectProviderPreset> {
    let normalized = provider.trim().to_lowercase();
    let alias = match normalized.as_str() {
        "llama.cpp" => "llamacpp",
        other => other,
    };

    DIRECT_PROVIDER_PRESETS
        .iter()
        .find(|preset| preset.id == alias)
}

/// What we declare to the ChatGPT model endpoint as our client version.
///
/// A capability gate, not an identity claim: every model carries a
/// `minimal_client_version` and anything below it is filtered out silently.
/// Measured 2026-09-11 — `0.60.0` returned `{"models":[]}` on an account that
/// serves seven, which reads as "no access" rather than "you asked as an old
/// client".
pub const CHATGPT_CLIENT_VERSION: &str = "1.0.0";

pub fn openai_compat_models_url(base_url: &str) -> Result<String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(anyhow!("provider base_url cannot be empty"));
    }

    // A base that already names the endpoint — the ChatGPT subscription's
    // `.../backend-api/codex/responses` — is a full path, not a root to append
    // a version to. Appending produced `.../responses/v1/models`, which is not
    // a route anywhere and came back as a 403 HTML page: a nonsense URL that
    // read like an authorization failure and sent the search in the wrong
    // direction entirely.
    if let Some(root) = base.strip_suffix("/responses") {
        if root.contains("chatgpt.com") {
            // `client_version` is REQUIRED — without it the endpoint answers
            // 400 — and it gates the list: each model declares a
            // `minimal_client_version`, and a low value silently returns
            // `{"models":[]}`, which looks like an account with no access at
            // all rather than a filter we tripped. Sent high on purpose.
            return Ok(format!(
                "{root}/models?client_version={CHATGPT_CLIENT_VERSION}"
            ));
        }
        return Ok(format!("{root}/models"));
    }

    if base.ends_with("/v1") {
        Ok(format!("{}/models", base))
    } else {
        Ok(format!("{}/v1/models", base))
    }
}

#[derive(Debug, serde::Deserialize)]
pub struct OpenAiCompatModelsResponse {
    #[serde(default)]
    pub data: Vec<OpenAiCompatModelEntry>,
    /// The ChatGPT subscription's own shape: `models[].slug` instead of
    /// `data[].id`. Same endpoint role, different vocabulary — so with only
    /// `data` the list parsed cleanly into nothing and reported "provider
    /// returned no models" on an account serving seven.
    ///
    /// Lenient per entry: llama-server ALSO sends a `models` list, Ollama
    /// style (`name`, no `slug`), next to its OpenAI `data`. Read strictly,
    /// that one foreign list failed the whole body and the model list of every
    /// local llama.cpp never loaded. Entries that are not the ChatGPT shape are
    /// skipped; `data` still carries the ids.
    #[serde(default, deserialize_with = "chatgpt_entries_only")]
    pub models: Vec<ChatGptModelEntry>,
}

fn chatgpt_entries_only<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<ChatGptModelEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Vec<serde_json::Value> = serde::Deserialize::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<ChatGptModelEntry>(entry).ok())
        .collect())
}

#[derive(Debug, serde::Deserialize)]
pub struct ChatGptModelEntry {
    pub slug: String,
    /// What the subscription actually serves — 272 000 today.
    ///
    /// NOT `max_context_window` (872 000), which is what the model can do on
    /// some other plan. Taking the larger number would let a conversation grow
    /// three times past what this account is allowed to send, and the failure
    /// would arrive as a rejected turn in the middle of real work.
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_context_window: Option<u32>,
    /// `"list"` for the ones a person may pick, `"hide"` for the internals
    /// (`gpt-reserve`, `codex-auto-review`). Offering those would put models in
    /// the picker that are not meant to be chosen.
    #[serde(default)]
    pub visibility: Option<String>,
    /// Lower sorts first — the endpoint's own ranking, with `1` on the model it
    /// considers the headline one.
    #[serde(default)]
    pub priority: Option<i64>,
}

#[derive(Debug, serde::Deserialize)]
pub struct OpenAiCompatModelEntry {
    pub id: String,
    /// OpenRouter: the model's human name. Other providers that send it are
    /// read the same way; one that does not simply leaves it unset.
    #[serde(default)]
    pub name: Option<String>,
    /// OpenRouter: what the model is for, in the provider's words.
    #[serde(default)]
    pub description: Option<String>,
    /// The window OpenRouter declares for this model. u64 so an absurd value
    /// is dropped by the conversion below instead of failing the whole list.
    #[serde(default)]
    pub context_length: Option<u64>,
    /// llama.cpp: `meta.n_ctx` is the window a conversation has on THAT server,
    /// `meta.n_ctx_train` what the weights could hold. Read raw, so a foreign
    /// `meta` declares nothing instead of failing the whole list.
    #[serde(default)]
    pub meta: Option<serde_json::Value>,
    /// OpenRouter: `architecture.input_modalities` (`text`, `image`, `audio`…).
    #[serde(default)]
    pub architecture: Option<OpenAiCompatArchitecture>,
    /// OpenRouter: what a call costs, per unit (`pricing.image_output` is
    /// dollars per image). Read raw on purpose: OpenRouter sends the numbers
    /// as strings, and a strict type would fail the whole list over one
    /// foreign entry.
    #[serde(default)]
    pub pricing: Option<serde_json::Value>,
    /// OpenRouter: the request parameters the model takes (`tools`,
    /// `reasoning`…). Its presence is what makes an absent `tools` a «no».
    #[serde(default)]
    pub supported_parameters: Option<Vec<String>>,
    /// Mistral: what the model can do (`function_calling`, `vision`,
    /// `reasoning`…), as an object of booleans. Read as a raw value on
    /// purpose: llama.cpp sends `capabilities` as a LIST of words and other
    /// servers send who-knows-what, and a strict type would fail the whole
    /// list over one foreign entry. A shape this code does not know simply
    /// declares nothing.
    #[serde(default)]
    pub capabilities: Option<serde_json::Value>,
    /// Mistral: the model's context window. OpenRouter calls the same number
    /// `context_length`, which wins when both are present.
    #[serde(default)]
    pub max_context_length: Option<u64>,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct OpenAiCompatArchitecture {
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
    /// OpenRouter: what the model produces (`text`, `image`, `video`,
    /// `audio`). The only word on a model models.dev has never seen.
    #[serde(default)]
    pub output_modalities: Option<Vec<String>>,
}

/// What a `/models` answer says about one model beyond its id and window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeclaredModel {
    pub input_modalities: Option<Vec<String>>,
    pub output_modalities: Option<Vec<String>>,
    pub tool_call: Option<bool>,
    pub reasoning: Option<bool>,
}

/// A `/models` answer: the ids, the windows and what each model declares.
#[derive(Debug, Clone, Default)]
pub struct ModelListing {
    pub models: Vec<String>,
    pub contexts: std::collections::BTreeMap<String, u32>,
    pub declared: std::collections::BTreeMap<String, DeclaredModel>,
}

/// What a provider's own `/models` declares, per model, already in the shape
/// every surface stores it in.
///
/// The translation from the endpoint's own words (`architecture.input_modalities`,
/// `supported_parameters`, Mistral's `capabilities`) to the facts a picker and
/// a turn read happens HERE, once: the server writes these maps into its
/// `LlmConfig`, the TUI writes them into `[connection]`, and neither re-decides
/// what `video` or `tools` mean.
/// A model newer than the baked catalogue (a `:free` variant, a release from
/// this morning) was described by nobody until this existed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeclaredModelFacts {
    /// `true` where the model takes images, from `input_modalities`.
    pub model_vision_support: std::collections::BTreeMap<String, bool>,
    pub model_input_modalities: std::collections::BTreeMap<String, Vec<String>>,
    pub model_output_modalities: std::collections::BTreeMap<String, Vec<String>>,
    pub model_tool_call: std::collections::BTreeMap<String, bool>,
    pub model_reasoning_support: std::collections::BTreeMap<String, bool>,
}

impl DeclaredModelFacts {
    /// The facts one listing declared. A model the endpoint said nothing about
    /// is left out entirely, so filling holes with this never writes a guess.
    pub fn from_declared(declared: &std::collections::BTreeMap<String, DeclaredModel>) -> Self {
        let mut facts = Self::default();
        for (model, data) in declared {
            if let Some(inputs) = &data.input_modalities {
                facts
                    .model_vision_support
                    .insert(model.clone(), inputs.iter().any(|input| input == "image"));
                facts
                    .model_input_modalities
                    .insert(model.clone(), inputs.clone());
            }
            if let Some(outputs) = &data.output_modalities {
                facts
                    .model_output_modalities
                    .insert(model.clone(), outputs.clone());
            }
            if let Some(tools) = data.tool_call {
                facts.model_tool_call.insert(model.clone(), tools);
            }
            if let Some(reasoning) = data.reasoning {
                facts
                    .model_reasoning_support
                    .insert(model.clone(), reasoning);
            }
        }
        facts
    }

    pub fn is_empty(&self) -> bool {
        self.model_vision_support.is_empty()
            && self.model_input_modalities.is_empty()
            && self.model_output_modalities.is_empty()
            && self.model_tool_call.is_empty()
            && self.model_reasoning_support.is_empty()
    }
}

/// A provider answered `/models` with a non-success HTTP status. Kept as a
/// concrete type (instead of folding the status into a message) so callers can
/// tell "this provider has no /models endpoint" (404/405) from a real failure
/// (401/403, server error) without parsing text.
#[derive(Debug)]
pub struct ProviderModelsHttpError {
    pub status: u16,
    pub body: String,
}

impl ProviderModelsHttpError {
    /// The provider simply does not expose a model list. Adding it should
    /// still work; the user types the model by hand.
    pub fn is_missing_endpoint(&self) -> bool {
        matches!(self.status, 404 | 405)
    }
}

impl std::fmt::Display for ProviderModelsHttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "provider returned HTTP {}: {}",
            self.status, self.body
        )
    }
}

impl std::error::Error for ProviderModelsHttpError {}

/// The model list plus whatever context sizes the endpoint declared.
///
/// Split from `fetch_openai_compat_models` rather than replacing it: most
/// providers say nothing about context here, and the map comes back empty for
/// them. The ChatGPT subscription is the one that does — and without this its
/// models arrive with "contexto desconocido", asking the user to type a number
/// the provider already told us.
pub async fn fetch_openai_compat_models_with_context(
    config: &ProviderConfig,
) -> Result<(Vec<String>, std::collections::BTreeMap<String, u32>)> {
    let listing = fetch_models_inner(config).await?;
    Ok((listing.models, listing.contexts))
}

/// Everything a `/models` answer says: ids, windows, and what each model
/// declares it takes and supports (OpenRouter's `architecture` and
/// `supported_parameters`, Mistral's `capabilities` and `max_context_length`).
pub async fn fetch_openai_compat_model_listing(config: &ProviderConfig) -> Result<ModelListing> {
    fetch_models_inner(config).await
}

pub async fn fetch_openai_compat_models(config: &ProviderConfig) -> Result<Vec<String>> {
    Ok(fetch_models_inner(config).await?.models)
}

async fn fetch_models_inner(config: &ProviderConfig) -> Result<ModelListing> {
    let url = openai_compat_models_url(&config.base_url)?;
    let http = build_llm_http_client();
    let mut request = http.get(&url);

    if let Some(api_key) = config
        .api_key
        .as_ref()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        request = request.bearer_auth(api_key);
    }

    // The same extra headers a completion carries. Listing models used to send
    // the bearer alone, which is a complete-looking credential that some
    // providers reject: the ChatGPT subscription needs its account header here
    // exactly as it does on `/responses`, and answered 403 with an HTML page
    // without it.
    request = apply_extra_headers(request, &config.extra_headers);

    let response = request
        .send()
        .await
        .with_context(|| format!("failed to fetch models from {}", url))?;

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let snippet = body.chars().take(240).collect::<String>();
        return Err(ProviderModelsHttpError {
            status: status.as_u16(),
            body: snippet,
        }
        .into());
    }

    let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body)
        .with_context(|| format!("invalid /models response from {}", url))?;

    let listing = model_listing(parsed);

    if listing.models.is_empty() {
        return Err(anyhow!("provider returned no models"));
    }

    Ok(listing)
}

/// The ids a `/models` answer lists, and the window it declares for each one
/// that says: `data[].context_length` (OpenRouter), `data[].max_context_length`
/// (Mistral), `data[].meta.n_ctx` (llama.cpp) or `models[].context_window` (the
/// ChatGPT subscription).
fn model_listing(parsed: OpenAiCompatModelsResponse) -> ModelListing {
    let mut models = Vec::new();
    let mut contexts = std::collections::BTreeMap::new();
    let mut declared = std::collections::BTreeMap::new();
    for entry in parsed.data {
        let id = entry.id.trim().to_string();
        if id.is_empty() || models.iter().any(|current| current == &id) {
            continue;
        }
        if let Some(window) = entry
            .context_length
            .or(entry.max_context_length)
            .or_else(|| entry.meta.as_ref()?.get("n_ctx")?.as_u64())
            .and_then(|size| u32::try_from(size).ok())
            .filter(|size| *size > 0)
        {
            contexts.insert(id.clone(), window);
        }
        let (architecture_inputs, output_modalities) = entry
            .architecture
            .map(|architecture| {
                (
                    architecture.input_modalities.filter(|list| !list.is_empty()),
                    architecture.output_modalities.filter(|list| !list.is_empty()),
                )
            })
            .unwrap_or_default();
        let has = |name: &str| {
            entry
                .supported_parameters
                .as_ref()
                .map(|list| list.iter().any(|parameter| parameter == name))
        };
        // Mistral's own words, read only where OpenRouter's are silent: what
        // `supported_parameters` or `architecture` say mandates when present.
        // Anything that is not an object of booleans declares nothing.
        let capability = |name: &str| {
            entry
                .capabilities
                .as_ref()
                .and_then(|value| value.as_object())
                .and_then(|object| object.get(name))
                .and_then(|value| value.as_bool())
        };
        let input_modalities = architecture_inputs.or_else(|| match capability("vision") {
            Some(true) => Some(vec!["text".to_string(), "image".to_string()]),
            Some(false) => Some(vec!["text".to_string()]),
            None => None,
        });
        let model = DeclaredModel {
            input_modalities,
            output_modalities,
            tool_call: has("tools").or_else(|| capability("function_calling")),
            reasoning: has("reasoning")
                .map(|yes| yes || has("reasoning_effort") == Some(true))
                .or_else(|| capability("reasoning")),
        };
        if model != DeclaredModel::default() {
            declared.insert(id.clone(), model);
        }
        models.push(id);
    }

    // The ChatGPT shape, in the endpoint's own ranking and without the
    // internals. Appended rather than merged: a response carries one shape or
    // the other, never both.
    let mut listed: Vec<&ChatGptModelEntry> = parsed
        .models
        .iter()
        .filter(|entry| entry.visibility.as_deref() != Some("hide"))
        .collect();
    listed.sort_by_key(|entry| entry.priority.unwrap_or(i64::MAX));
    for entry in listed {
        let slug = entry.slug.trim().to_string();
        if slug.is_empty() || models.iter().any(|current| current == &slug) {
            continue;
        }
        if let Some(window) = entry.context_window.filter(|size| *size > 0) {
            contexts.insert(slug.clone(), window);
        }
        models.push(slug);
    }

    ModelListing { models, contexts, declared }
}

// =============================================================================
// Trait
// =============================================================================

pub trait LlmProvider: Send + Sync {
    fn health(&self) -> Pin<Box<dyn Future<Output = Result<LlmHealth>> + Send + '_>>;

    /// Start a streaming completion. Returns a channel receiver immediately;
    /// tokens arrive as `StreamEvent::Token`, stream ends with `Done` or `Error`.
    fn stream_completion(
        &self,
        input: ChatInput,
        cancel: CancellationToken,
    ) -> mpsc::Receiver<StreamEvent>;

    /// The stream deadlines this provider enforces, when it knows them. The
    /// agent loop says the first-byte allowance out loud when it retries a
    /// stall, and `None` (the default for a provider that has no HTTP stream
    /// of its own) simply means the notice names no figure.
    fn stream_limits(&self) -> Option<crate::stream_guard::StreamLimits> {
        None
    }

    /// Which `modelVariants` entry this client runs, when it runs one.
    ///
    /// A llama-server keeps the KV cache of a slot, and a request that asks
    /// for a different LoRA than the slot's last one throws that cache away.
    /// The one place that knows which adapter a request belongs to without
    /// guessing is the client, whose config carries it — so the slot
    /// bookkeeping asks here (`crate::slots`).
    fn variant_id(&self) -> Option<&str> {
        None
    }
}

// =============================================================================
// Factory
// =============================================================================

pub fn create_provider(config: ProviderConfig) -> Arc<dyn LlmProvider> {
    match config.provider {
        ProviderKind::AnthropicCompat => Arc::new(AnthropicCompatClient::new(config)),
        ProviderKind::OpenAiCompat => Arc::new(OpenAiCompatClient::new(config)),
        ProviderKind::OpenAiResponses => {
            Arc::new(crate::responses::OpenAiResponsesClient::new(config))
        }
    }
}

// =============================================================================
// Native tool-call assembly (shared by both clients)
// =============================================================================

/// Incremental assembly of one streamed tool call: the id/name arrive on the
/// first chunk of each call, the arguments payload is a JSON string fragment
/// concatenated across chunks (OpenAI deltas / Anthropic `input_json_delta`).
#[derive(Default)]
struct PendingToolCall {
    id: String,
    name: String,
    arguments: String,
}

/// Parse a streamed tool-call argument payload as JSON. Empty payloads become
/// `{}`; invalid JSON is kept as a raw string (with a warning) so the model's
/// output is never silently dropped.
fn parse_tool_arguments(raw: &str, tool_name: &str) -> serde_json::Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return serde_json::json!({});
    }
    match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(e) => {
            warn!(
                "native tool call '{}': arguments are not valid JSON ({}); passing raw string",
                tool_name, e
            );
            serde_json::Value::String(raw.to_string())
        }
    }
}

/// Convert a wire `NativeToolCall` into the async-openai request shape
/// (`{"id", "type": "function", "function": {name, arguments}}`). Arguments
/// travel as stringified JSON; a raw-string fallback round-trips unescaped.
fn native_tool_call_to_openai(call: &NativeToolCall) -> ChatCompletionMessageToolCalls {
    let arguments = match &call.arguments {
        serde_json::Value::String(raw) => raw.clone(),
        other => other.to_string(),
    };
    ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
        id: call.id.clone(),
        function: FunctionCall {
            name: call.name.clone(),
            arguments,
        },
    })
}

// =============================================================================
// OpenAiCompatClient — /v1/chat/completions via async-openai
// Supports: LM Studio, Ollama, vLLM, SGLang, Lemonade, llama.cpp /v1, …
// =============================================================================

/// Whether a reasoning item carries the sealed blob its provider gave it.
///
/// The Responses API hands the same item twice — a shell with an id and an
/// empty summary first, the sealed one later — and only the sealed one can be
/// replayed: sending a shell back is a rejected request. It is also the only
/// thing worth putting on a Blazer-only field, which is why the same question
/// is asked when the frame is read and when the item is sent back.
fn carries_encrypted_content(item: &serde_json::Value) -> bool {
    item.get("encrypted_content")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|blob| !blob.is_empty())
}

/// One piece of an OpenAI-compatible `content` value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ContentPart {
    /// The model's trace: it belongs on the reasoning channel, never in the
    /// answer.
    Thinking(String),
    /// Answer text.
    Text(String),
}

/// Split an OpenAI-compatible `content` value into its pieces.
///
/// Chat Completions says a plain string, and every ordinary provider keeps it
/// that way — splitting a string would be a no-op and must stay one. Mistral's
/// reasoning models answer with a LIST of chunks instead
/// (`docs.mistral.ai/capabilities/reasoning`, checked 01-12):
///
/// ```text
/// message.content: [ {"type":"thinking","thinking":[{"type":"text","text":…}]},
///                    {"type":"text","text":…} ]
/// ```
///
/// and while streaming `delta.content` goes through the same list — a list
/// carrying the trace while it thinks, one list carrying the closing
/// ThinkChunk AND the first TextChunk at the transition, and a plain string
/// once the answer is underway. Nothing in the list is dropped, and order is
/// kept: the trace of a delta is always emitted before its answer text.
fn openai_compat_content_parts(value: &serde_json::Value) -> Vec<ContentPart> {
    match value {
        serde_json::Value::String(text) if !text.is_empty() => {
            vec![ContentPart::Text(text.clone())]
        }
        serde_json::Value::Array(chunks) => {
            let mut parts = Vec::new();
            for chunk in chunks {
                match chunk.get("type").and_then(|v| v.as_str()) {
                    Some("thinking") => {
                        let text = chunk
                            .get("thinking")
                            .map(think_chunk_text)
                            .unwrap_or_default();
                        if !text.is_empty() {
                            parts.push(ContentPart::Thinking(text));
                        }
                    }
                    Some("text") => {
                        if let Some(text) = chunk
                            .get("text")
                            .and_then(|v| v.as_str())
                            .filter(|text| !text.is_empty())
                        {
                            parts.push(ContentPart::Text(text.to_string()));
                        }
                    }
                    // A chunk type Blazer does not know is skipped rather
                    // than guessed at.
                    _ => {}
                }
            }
            parts
        }
        _ => Vec::new(),
    }
}

/// The text inside a ThinkChunk: a list of `{"type":"text","text":…}` parts,
/// concatenated in order. A bare string is taken as it comes — some relays
/// skip the inner wrapping.
fn think_chunk_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => {
            let mut text = String::new();
            for part in parts {
                if part.get("type").and_then(|v| v.as_str()) == Some("text") {
                    if let Some(piece) = part.get("text").and_then(|v| v.as_str()) {
                        text.push_str(piece);
                    }
                }
            }
            text
        }
        _ => String::new(),
    }
}

/// Token counts read from one provider usage blob, kept apart wherever the
/// provider keeps them apart.
///
/// A prompt served from cache bills ~120× cheaper than a fresh one (PrimaLabs
/// MiMo V2.6 Pro: 0,435 vs 0,0036 $/M), so collapsing the split into a single
/// "input" number turns an exact figure into an upper bound — which is what
/// `/usage` shows today. `None` always means "the provider said nothing",
/// never zero: a zero here is a real claim that nothing came from cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct CompatUsage {
    prompt: Option<u64>,
    completion: Option<u64>,
    /// Of `prompt`, how many were served from cache
    /// (`prompt_tokens_details.cached_tokens`, llama.cpp `timings.cache_n`).
    cached: Option<u64>,
    /// Of `prompt`, how many were written into the cache this turn
    /// (`prompt_tokens_details.created_cache_tokens`, as LiteLLM and vLLM
    /// report it). No OpenAI standard field exists for this.
    cache_written: Option<u64>,
}

/// Read token counts from OpenAI-compatible streaming chunks.
///
/// Modern Ollama and llama.cpp return standard `usage`; older/local builds
/// often expose only their native counters. Prefer the standard shape, then
/// fall back without turning a missing field into a fabricated zero. The cache
/// split follows the same precedence as the prompt count it belongs to, so the
/// two never come from different shapes.
fn openai_compat_usage_counts(value: &serde_json::Value) -> CompatUsage {
    let usage = value.get("usage");
    let details = usage.and_then(|usage| usage.get("prompt_tokens_details"));
    let standard_prompt = usage
        .and_then(|usage| usage.get("prompt_tokens"))
        .and_then(|value| value.as_u64());
    let standard_completion = usage
        .and_then(|usage| usage.get("completion_tokens"))
        .and_then(|value| value.as_u64());
    let standard_cached = details
        .and_then(|details| details.get("cached_tokens"))
        .and_then(|value| value.as_u64());
    let standard_written = details
        .and_then(|details| details.get("created_cache_tokens"))
        .and_then(|value| value.as_u64());

    let timings = value.get("timings");
    let timing_prompt = timings.and_then(|timings| {
        let prompt = timings.get("prompt_n").and_then(|value| value.as_u64());
        let cached = timings
            .get("cache_n")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        prompt.map(|prompt| prompt.saturating_add(cached))
    });
    let timing_completion = timings
        .and_then(|timings| timings.get("predicted_n"))
        .and_then(|value| value.as_u64());
    let timing_cached = timings
        .and_then(|timings| timings.get("cache_n"))
        .and_then(|value| value.as_u64());

    let native_prompt = value
        .get("prompt_eval_count")
        .or_else(|| value.get("tokens_evaluated"))
        .and_then(|value| value.as_u64());
    let native_completion = value
        .get("eval_count")
        .or_else(|| value.get("tokens_predicted"))
        .and_then(|value| value.as_u64());

    CompatUsage {
        prompt: standard_prompt.or(timing_prompt).or(native_prompt),
        completion: standard_completion
            .or(timing_completion)
            .or(native_completion),
        cached: if standard_prompt.is_some() {
            standard_cached
        } else if timing_prompt.is_some() {
            timing_cached
        } else {
            None
        },
        cache_written: if standard_prompt.is_some() {
            standard_written
        } else {
            None
        },
    }
}

pub struct OpenAiCompatClient {
    config: ProviderConfig,
    http: Client,
    /// Runtime vision flag — starts from config.vision_supported but can be
    /// flipped to false automatically when the backend returns a vision-related
    /// 400 error, so that subsequent requests skip image content blocks.
    vision_supported: Arc<AtomicBool>,
    /// Runtime temperature flag. Some models accept exactly one temperature
    /// and reject any other with a 400 — Kimi's k3 says "only 1 is allowed for
    /// this model". Cleared on that rejection and remembered for the session,
    /// so the cost is one silent retry rather than a dead turn.
    temperature_supported: Arc<AtomicBool>,
    /// Fingerprints of images the provider refused to decode ("cannot identify
    /// image file"). Those images stay in the history and would be re-sent on
    /// every turn, so once refused they are left out for good — by content,
    /// not path, so a new screenshot written to the same path still goes.
    rejected_images: Arc<std::sync::Mutex<std::collections::HashSet<u64>>>,
    /// Lazily-probed reasoning caps for this endpoint (one `/props` call).
    reasoning_caps: Arc<tokio::sync::OnceCell<crate::reasoning::ReasoningCaps>>,
}

/// How many TLS clients this process has actually built, anywhere.
///
/// Building one is not free: reqwest's rustls stack reads the whole system CA
/// store on every `Client::build()` — one `rustls_platform_verifier: Loaded 113
/// CA root certificates` line and ~12 ms each. On 2026-12-02 a single turn of
/// the TUI built 333 of them (4 s with the screen frozen on Enter), which is
/// what this counter exists to catch. The TUI reports the per-turn delta in its
/// `turn build timings` line, and the tests assert on it.
static HTTP_CLIENTS_BUILT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many TLS clients this process has built so far.
pub fn http_clients_built() -> usize {
    HTTP_CLIENTS_BUILT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Count a client built outside this module — the TUI's token-carrying client
/// for `blazer-server`, for instance — so the per-process number covers every
/// one of them and not just the provider clients.
pub fn note_http_client_built() {
    HTTP_CLIENTS_BUILT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// The one HTTP client every LLM call shares.
///
/// A `reqwest::Client` is a connection pool plus a TLS connector. Cloning one
/// shares both; building one pays for both again, and the TLS half means
/// re-reading the system's CA certificates. A per-provider (or per-request)
/// client therefore costs what a shared one costs exactly once, and nothing
/// after that.
///
/// Sets a connect_timeout so a dead/unreachable provider (down host, bad DNS,
/// dropped by a firewall) fails fast instead of hanging the session for the
/// OS-default TCP timeout (can be minutes). NO total request timeout: a
/// streaming completion may legitimately run for a long time (slow local models
/// on the MI50), and connect is instant for those.
pub fn shared_http_client() -> Client {
    static SHARED: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
    SHARED
        .get_or_init(|| {
            note_http_client_built();
            Client::builder()
                .connect_timeout(std::time::Duration::from_secs(30))
                .user_agent(LLM_USER_AGENT)
                .build()
                .unwrap_or_else(|_| Client::new())
        })
        .clone()
}

fn build_llm_http_client() -> Client {
    shared_http_client()
}

/// How Blazer names itself to model providers. OpenCode Go asks every client
/// for its own user agent instead of the HTTP library's, and other providers
/// use it to tell traffic apart too.
pub const LLM_USER_AGENT: &str = concat!("blazer/", env!("CARGO_PKG_VERSION"));

/// The builder every provider client starts from, whatever it is for.
///
/// [`shared_http_client`] already carries the name, but the clients that are
/// not a completion need their own timeout or their own pool: the probe, the
/// balance query, the tokenizer count, the ear, the slot actions, generation.
/// Each of them built a bare `reqwest::Client` and so sent no user agent at
/// all, which is the one thing OpenCode Go asks for and other providers use to
/// tell traffic apart: the same process introduced itself two ways, and half
/// its calls arrived as an anonymous HTTP library.
pub fn provider_client_builder() -> ClientBuilder {
    Client::builder().user_agent(LLM_USER_AGENT)
}

impl OpenAiCompatClient {
    pub fn new(config: ProviderConfig) -> Self {
        let vision = Arc::new(AtomicBool::new(config.vision_supported));
        let temperature_supported = Arc::new(AtomicBool::new(true));
        Self {
            config,
            http: build_llm_http_client(),
            vision_supported: vision,
            temperature_supported,
            rejected_images: Arc::default(),
            reasoning_caps: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    fn model(&self) -> String {
        self.config
            .model_name
            .clone()
            .unwrap_or_else(|| "local-model".into())
    }

    fn models_url(&self) -> String {
        let base = self.config.base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{}/models", base)
        } else {
            format!("{}/v1/models", base)
        }
    }

    fn chat_completions_url(&self) -> String {
        let base = self.config.base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{}/chat/completions", base)
        } else {
            format!("{}/v1/chat/completions", base)
        }
    }

    /// URL of the llama.cpp `/props` endpoint (server root, NOT under `/v1`).
    fn props_url(&self) -> String {
        crate::reasoning::props_url_for_base(&self.config.base_url)
    }

    fn reasoning_effort_for_model(&self, model: &str) -> Option<String> {
        // "none" explicitly disables reasoning — don't fall through to model defaults.
        // Empty/absent means "use model defaults".
        match self.config.reasoning_effort.as_deref().map(str::trim) {
            Some("none") => return Some("none".to_string()),
            Some(v) if !v.is_empty() => return Some(v.to_string()),
            _ => {}
        }
        let id = model.to_ascii_lowercase();
        // OpenCode exposes deepseek-v4 OpenAI-compatible variants with
        // low/medium/high/max reasoning_effort. Without an explicit knob
        // these models can reject or hide thinking output.
        id.contains("deepseek-v4").then(|| "high".to_string())
    }

    fn normalize_stream_error(error: &str) -> String {
        normalize_stream_error_impl(error)
    }

    fn normalize_http_error(status: u16, body: &str) -> String {
        normalize_http_error_impl(status, body)
    }

    fn should_retry_send_error(error: &str) -> bool {
        let lowered = error.to_ascii_lowercase();
        lowered.contains("error sending request")
            || lowered.contains("connection reset")
            || lowered.contains("connection refused")
            || lowered.contains("broken pipe")
            || lowered.contains("unexpected eof")
            || lowered.contains("timed out")
    }

    fn is_loading_model_response(status: u16, body: &str) -> bool {
        status == 503 && body.to_ascii_lowercase().contains("loading model")
    }

    /// Returns true when the backend rejected the request because it does not
    /// support image content blocks. Covers error messages from llama.cpp,
    /// Ollama, vLLM, LM Studio and generic OpenAI-compatible servers.
    fn is_vision_not_supported_error(status: u16, body: &str) -> bool {
        if status != 400 && status != 422 {
            return false;
        }
        let body = body.to_ascii_lowercase();
        // "is not a multimodal model" (LiteLLM) never says "image": the word
        // that identifies the refusal is "multimodal" itself.
        if body.contains("not a multimodal") || body.contains("non-multimodal") {
            return true;
        }
        body.contains("image")
            && (body.contains("not support")
                || body.contains("unsupported")
                || body.contains("does not support")
                || body.contains("no support")
                || body.contains("cannot process")
                || body.contains("multimodal"))
    }

    /// Whether a 400 is the provider failing to decode an image we sent (an
    /// empty or corrupt file), as opposed to refusing images altogether.
    /// LiteLLM/vLLM: "Failed to load image: cannot identify image file";
    /// OpenAI: "The image data you provided does not represent a valid image".
    fn is_bad_image_error(status: u16, body: &str) -> bool {
        if status != 400 && status != 422 {
            return false;
        }
        let body = body.to_ascii_lowercase();
        body.contains("image")
            && [
                "cannot identify image",
                "failed to load image",
                "invalid image",
                "valid image",
                "could not process image",
                "unable to process image",
                "failed to decode",
                "could not decode",
                "cannot decode",
                "corrupt",
                "truncated",
                "invalid base64",
                "unsupported image format",
            ]
            .iter()
            .any(|needle| body.contains(needle))
    }

    /// Whether a 400 is the provider refusing the temperature we asked for.
    ///
    /// Two shapes are covered because two things are going on in the wild: a
    /// model that accepts exactly one value ("only 1 is allowed for this
    /// model"), and a reasoning model that rejects the key outright. Both are
    /// answered the same way — stop sending it and let the API apply its own
    /// default, which for these models is the only value they would accept.
    fn is_temperature_not_supported_error(status: u16, body: &str) -> bool {
        if status != 400 && status != 422 {
            return false;
        }
        let body = body.to_ascii_lowercase();
        body.contains("temperature")
            && (body.contains("only 1")
                || body.contains("only the default")
                || body.contains("invalid temperature")
                || body.contains("not support")
                || body.contains("does not support")
                || body.contains("unsupported"))
    }

    /// Build the messages vec for async-openai from our provider-agnostic ChatInput.
    /// The request's messages, plus the audio/video parts that `async-openai`
    /// cannot express (it has no video at all, and only OpenAI's WAV/MP3 audio).
    /// Those travel as placeholder text parts; `splice_media_parts` swaps them
    /// in once the request is plain JSON.
    ///
    /// `rejected` holds fingerprints of images the provider already refused to
    /// decode; those go out as a note instead (see `is_bad_image_error`).
    fn build_messages(
        input: &ChatInput,
        media: MediaInputs,
        rejected: &std::collections::HashSet<u64>,
    ) -> (Vec<ChatCompletionRequestMessage>, Vec<serde_json::Value>) {
        let vision_supported = media.vision;
        let mut media_parts: Vec<serde_json::Value> = Vec::new();
        let mut msgs: Vec<ChatCompletionRequestMessage> = Vec::new();

        if !input.system.is_empty() {
            if let Ok(m) = ChatCompletionRequestSystemMessageArgs::default()
                .content(input.system.clone())
                .build()
            {
                msgs.push(ChatCompletionRequestMessage::System(m));
            }
        }

        for msg in &input.messages {
            let built: Option<ChatCompletionRequestMessage> = match msg.role.as_str() {
                "tool" => {
                    // Native tool-result turn (only produced in native mode).
                    ChatCompletionRequestToolMessageArgs::default()
                        .content(msg.content.clone())
                        .tool_call_id(msg.tool_call_id.clone().unwrap_or_default())
                        .build()
                        .ok()
                        .map(ChatCompletionRequestMessage::Tool)
                }
                "assistant" => {
                    if let Some(calls) = msg.tool_calls.as_ref().filter(|c| !c.is_empty()) {
                        // Native function-calling turn: tool_calls + optional text.
                        let mut args = ChatCompletionRequestAssistantMessageArgs::default();
                        if !msg.content.is_empty() {
                            args.content(msg.content.clone());
                        }
                        args.tool_calls(
                            calls
                                .iter()
                                .map(native_tool_call_to_openai)
                                .collect::<Vec<_>>(),
                        );
                        args.build()
                            .ok()
                            .map(ChatCompletionRequestMessage::Assistant)
                    } else {
                        // Assistant turns are always text-only
                        ChatCompletionRequestAssistantMessageArgs::default()
                            .content(msg.content.clone())
                            .build()
                            .ok()
                            .map(ChatCompletionRequestMessage::Assistant)
                    }
                }
                _ => {
                    if msg.images.is_empty() {
                        // Fast path: plain text user message
                        ChatCompletionRequestUserMessageArgs::default()
                            .content(msg.content.clone())
                            .build()
                            .ok()
                            .map(ChatCompletionRequestMessage::User)
                    } else {
                        // Multimodal: text + image parts. Nothing typed is no
                        // text part, not an empty one: a voice note is the
                        // whole message.
                        let mut parts: Vec<ChatCompletionRequestUserMessageContentPart> =
                            Vec::new();
                        if !msg.content.is_empty() {
                            parts.push(ChatCompletionRequestUserMessageContentPart::Text(
                                ChatCompletionRequestMessageContentPartText {
                                    text: msg.content.clone(),
                                },
                            ));
                        }
                        for img in &msg.images {
                            if let Some(kind) = MediaKind::of(&img.mime_type) {
                                parts.push(media_part(img, kind, media, &mut media_parts));
                                continue;
                            }
                            if vision_supported {
                                // `image_base64` validates the bytes, so a
                                // broken image becomes a note, not a 400 that
                                // would poison every later turn.
                                let data_url_result: Result<String, String> = image_base64(img)
                                    .and_then(|(mime, data)| {
                                        if rejected.contains(&image_fingerprint(&data)) {
                                            Err(rejected_image_note(img))
                                        } else {
                                            Ok(format!("data:{mime};base64,{data}"))
                                        }
                                    });
                                match data_url_result {
                                    Ok(data_url) => {
                                        parts.push(
                                            ChatCompletionRequestUserMessageContentPart::ImageUrl(
                                                ChatCompletionRequestMessageContentPartImage {
                                                    image_url: ImageUrl {
                                                        url: data_url,
                                                        detail: None,
                                                    },
                                                },
                                            ),
                                        );
                                    }
                                    Err(msg_text) => {
                                        parts.push(
                                            ChatCompletionRequestUserMessageContentPart::Text(
                                                ChatCompletionRequestMessageContentPartText {
                                                    text: msg_text,
                                                },
                                            ),
                                        );
                                    }
                                }
                            } else {
                                // Vision not supported — warn the model so it can tell the user
                                let label = if img.path.starts_with("data:") {
                                    "inline image"
                                } else {
                                    &img.path
                                };
                                parts.push(
                                    ChatCompletionRequestUserMessageContentPart::Text(
                                        ChatCompletionRequestMessageContentPartText {
                                            text: format!(
                                                "[Image attached: '{}' — current model does not support vision, image ignored]",
                                                label
                                            ),
                                        }
                                    )
                                );
                            }
                        }
                        ChatCompletionRequestUserMessageArgs::default()
                            .content(ChatCompletionRequestUserMessageContent::Array(parts))
                            .build()
                            .ok()
                            .map(ChatCompletionRequestMessage::User)
                    }
                }
            };
            if let Some(m) = built {
                msgs.push(m);
            }
        }

        (msgs, media_parts)
    }
}

/// What the model on the other end accepts besides text.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MediaInputs {
    pub vision: bool,
    pub audio: bool,
    pub video: bool,
}

// pub(crate): the Anthropic and Responses paths (different modules) need this
// too, to recognise an audio/video attachment they have no media block for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MediaKind {
    Audio,
    Video,
}

impl MediaKind {
    pub(crate) fn of(mime: &str) -> Option<Self> {
        if mime.starts_with("audio/") {
            Some(Self::Audio)
        } else if mime.starts_with("video/") {
            Some(Self::Video)
        } else {
            None
        }
    }
}

/// The note for an audio/video attachment a path has no media block for (the
/// Anthropic and Responses image paths, unlike Chat Completions' `media_part`
/// above). Same wording, so a user sees one consistent message regardless of
/// which provider dropped the file.
pub(crate) fn media_unsupported_note(path: &str, kind: MediaKind) -> String {
    let word = match kind {
        MediaKind::Audio => "audio",
        MediaKind::Video => "video",
    };
    let name = media_label(path, word);
    format!("[{word} attached: '{name}' — the current model does not accept {word}, file ignored]")
}

/// What a note calls an audio/video attachment: its file name, or "inline
/// audio" when the path IS the recording — a note must never carry megabytes
/// of base64 into the prompt.
fn media_label(path: &str, word: &str) -> String {
    if path.starts_with("data:") {
        return format!("inline {word}");
    }
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// The bytes of an audio/video attachment: from disk, or unpacked from an
/// inline `data:<mime>;base64,<data>` path, which is how one arrives through
/// the relay.
fn media_bytes(path: &str) -> Result<Vec<u8>, String> {
    match path.strip_prefix("data:") {
        Some(inline) => {
            let (_, data) = inline
                .split_once(";base64,")
                .ok_or_else(|| "not a base64 data URI".to_string())?;
            B64.decode(data.trim())
                .map_err(|e| format!("invalid base64 ({e})"))
        }
        None => std::fs::read(path).map_err(|e| e.to_string()),
    }
}

/// The note for an image attachment sent to a model without vision — same
/// wording the Chat Completions path already uses.
pub(crate) fn vision_unsupported_note(img: &ImageAttachment) -> String {
    let label = if img.path.starts_with("data:") {
        "inline image"
    } else {
        img.path.as_str()
    };
    format!("[Image attached: '{label}' — current model does not support vision, image ignored]")
}

/// Base64 image bytes plus the MIME type to send with them: read from disk
/// normally, or unpacked from an inline `data:<mime>;base64,<data>` path. The
/// same fallible shape the Chat Completions path uses, so a missing/unreadable
/// file becomes a text note here too, never a panic.
///
/// The bytes are also checked with [`sniff_image_mime`] before they go out. A
/// broken image (an empty file left by a failed `adb screencap`, a truncated
/// PNG, HTML saved as `.png`...) is refused by the provider with a 400
/// ("cannot identify image file"), and since the attachment stays in the
/// history every later turn is refused too: the session is dead. Discarding
/// it here as a text note keeps the session alive, and it heals sessions that
/// were already broken, because the attachment is re-read on every request.
pub(crate) fn image_base64(img: &ImageAttachment) -> Result<(String, String), String> {
    let prepared = prepared_image_bytes(img)?;
    Ok((prepared.mime, B64.encode(&prepared.bytes)))
}

/// Read an image and reduce it to the per-image limits (side and bytes).
///
/// Split out from [`image_base64`] because the request-level budget needs the
/// prepared SIZE without base64-encoding every image twice. The error text is
/// already a note the model can read, exactly as before.
pub(crate) fn prepared_image_bytes(
    img: &ImageAttachment,
) -> Result<crate::image_limits::PreparedImage, String> {
    if let Some(rest) = img.path.strip_prefix("data:") {
        let (_, data) = rest.split_once(";base64,").ok_or_else(|| {
            "[Inline image could not be read: not a base64 data URI. It was discarded and not sent to the model.]"
                .to_string()
        })?;
        let bytes = B64.decode(data.trim()).map_err(|e| {
            format!(
                "[Inline image was discarded: invalid base64 ({e}). It was not sent to the model.]"
            )
        })?;
        let mime = sniff_image_mime(&bytes).map_err(|reason| {
            format!("[Inline image was discarded: {reason}. It was not sent to the model.]")
        })?;
        return crate::image_limits::prepare_image(mime, bytes).map_err(|reason| {
            format!("[Inline image was discarded: {reason}. It was not sent to the model.]")
        });
    }
    let bytes = std::fs::read(&img.path)
        .map_err(|e| format!("[Image '{}' could not be read: {}]", img.path, e))?;
    let mime = sniff_image_mime(&bytes).map_err(|reason| {
        format!(
            "[Image '{}' was discarded: {reason}. It was not sent to the model.]",
            img.path
        )
    })?;
    crate::image_limits::prepare_image(mime, bytes).map_err(|reason| {
        format!(
            "[Image '{}' was discarded: {reason}. It was not sent to the model.]",
            img.path
        )
    })
}

/// The real MIME type of image bytes, from their signature, or why they are
/// not an image a provider will accept. Cheap (no decoding): it catches the
/// cases that actually happen — empty files, non-image content, PNGs cut off
/// mid-write — without decoding every image in the history on every turn.
///
/// The sniffed type wins over the extension, so a JPEG saved as `.png` goes
/// out labelled correctly instead of being refused.
pub fn sniff_image_mime(bytes: &[u8]) -> Result<&'static str, String> {
    const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if bytes.is_empty() {
        return Err("the file is empty (0 bytes)".into());
    }
    if bytes.starts_with(PNG_SIG) {
        // A complete PNG ends with the IEND chunk; look in a small tail
        // window to tolerate the odd trailing byte some encoders append.
        let tail = &bytes[bytes.len().saturating_sub(64)..];
        if bytes.len() <= PNG_SIG.len() || !tail.windows(4).any(|w| w == b"IEND") {
            return Err(format!(
                "the PNG is truncated ({} bytes, no IEND chunk)",
                bytes.len()
            ));
        }
        return Ok("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Ok("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    Err(format!(
        "not a PNG, JPEG, GIF or WebP image ({} bytes of unrecognised content)",
        bytes.len()
    ))
}

/// Content identity of an image's base64 data, for `rejected_images`.
fn image_fingerprint(data: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut hasher);
    hasher.finish()
}

/// Fingerprints of every image in `input` that would go out as image data.
fn sent_image_fingerprints(input: &ChatInput) -> Vec<u64> {
    input
        .messages
        .iter()
        .flat_map(|m| m.images.iter())
        .filter(|img| MediaKind::of(&img.mime_type).is_none())
        .filter_map(|img| image_base64(img).ok())
        .map(|(_, data)| image_fingerprint(&data))
        .collect()
}

/// The note for an image the provider already refused to decode.
fn rejected_image_note(img: &ImageAttachment) -> String {
    let label = if img.path.starts_with("data:") {
        "inline image"
    } else {
        img.path.as_str()
    };
    format!("[Image '{label}' was discarded: the provider could not decode it. It was not sent to the model.]")
}

/// Marks where a media part goes, inside a text part `async-openai` can carry.
/// The NUL keeps it from ever matching text a person typed.
const MEDIA_PLACEHOLDER: &str = "\u{0}blazer-media:";

/// The content part for one audio or video attachment: a placeholder for the
/// real part (pushed onto `media_parts`), or a plain note when the model
/// cannot take it or the file cannot be read.
fn media_part(
    att: &ImageAttachment,
    kind: MediaKind,
    media: MediaInputs,
    media_parts: &mut Vec<serde_json::Value>,
) -> ChatCompletionRequestUserMessageContentPart {
    let note = |text: String| {
        ChatCompletionRequestUserMessageContentPart::Text(
            ChatCompletionRequestMessageContentPartText { text },
        )
    };
    let (word, supported) = match kind {
        MediaKind::Audio => ("audio", media.audio),
        MediaKind::Video => ("video", media.video),
    };
    let name = media_label(&att.path, word);
    if !supported {
        return note(media_unsupported_note(&att.path, kind));
    }
    let bytes = match media_bytes(&att.path) {
        Ok(bytes) => bytes,
        Err(e) => return note(format!("[{word} '{name}' could not be read: {e}]")),
    };
    // What actually travels is what the destination takes: most endpoints only
    // take wav or mp3, and a phone records m4a, so the conversion happens here
    // — one place, below every surface — and the file on disk stays as it
    // arrived (see `crate::audio_convert`).
    let (bytes, mime_type, audio_format) = match kind {
        MediaKind::Audio => {
            match crate::audio_convert::for_provider(
                &bytes,
                &att.mime_type,
                crate::audio_convert::DEFAULT_ACCEPTED,
            ) {
                Ok(prepared) => (
                    prepared.bytes,
                    prepared.mime_type,
                    Some(prepared.format.as_str()),
                ),
                Err(error) => {
                    return note(format!(
                        "[audio '{name}' cannot be sent to this model: {error}]"
                    ))
                }
            }
        }
        MediaKind::Video => (bytes, att.mime_type.as_str(), None),
    };
    let data = B64.encode(&bytes);
    let data_uri = format!("data:{mime_type};base64,{data}");
    let part = match kind {
        // Bare base64 plus `format` for every provider: measured to work on
        // PrimaLabs and on Xiaomi's own API (both providers' docs,
        // 2026-10-20). The data URI Xiaomi documents is refused by PrimaLabs
        // and was never shown to work anywhere.
        MediaKind::Audio => serde_json::json!({
            "type": "input_audio",
            "input_audio": { "data": data, "format": audio_format.unwrap_or("wav") },
        }),
        MediaKind::Video => serde_json::json!({
            "type": "video_url",
            "video_url": { "url": data_uri },
        }),
    };
    media_parts.push(part);
    note(format!("{MEDIA_PLACEHOLDER}{}", media_parts.len() - 1))
}

/// Replace each media placeholder in the serialized request with its real
/// part (see `build_messages`).
pub(crate) fn splice_media_parts(body: &mut serde_json::Value, parts: &[serde_json::Value]) {
    if parts.is_empty() {
        return;
    }
    let Some(messages) = body.get_mut("messages").and_then(|m| m.as_array_mut()) else {
        return;
    };
    for message in messages {
        let Some(content) = message.get_mut("content").and_then(|c| c.as_array_mut()) else {
            continue;
        };
        for part in content.iter_mut() {
            let index = part
                .get("text")
                .and_then(|t| t.as_str())
                .and_then(|t| t.strip_prefix(MEDIA_PLACEHOLDER))
                .and_then(|i| i.parse::<usize>().ok());
            if let Some(real) = index.and_then(|i| parts.get(i)) {
                *part = real.clone();
            }
        }
    }
}

impl LlmProvider for OpenAiCompatClient {
    fn stream_limits(&self) -> Option<crate::stream_guard::StreamLimits> {
        Some(self.config.stream_limits)
    }

    fn variant_id(&self) -> Option<&str> {
        self.config.variant.as_ref().map(|variant| variant.id.as_str())
    }

    fn health(&self) -> Pin<Box<dyn Future<Output = Result<LlmHealth>> + Send + '_>> {
        Box::pin(async move {
            // GET /v1/models — standard OpenAI-compat health probe
            let url = self.models_url();
            let mut request = self.http.get(&url);
            if let Some(api_key) = self
                .config
                .api_key
                .clone()
                .filter(|value| !value.trim().is_empty())
            {
                request = request.bearer_auth(api_key);
            }
            let resp = request.send().await?;
            let status = if resp.status().is_success() {
                "ok".into()
            } else {
                format!("http_{}", resp.status().as_u16())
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
        // The variant's own system text, when the picked model is a variant
        // that carries one: appended to this request's system prompt at build
        // time (see `variants::prompt_for_binding`), never stored, never
        // twice. Without one the prompt — and the whole body — is unchanged.
        if let Some(system) =
            crate::variants::prompt_for_binding(self.config.variant.as_ref(), &input.system)
        {
            input.system = system;
        }
        // Bound the body before anything is encoded: images that do not fit
        // become notes, and the text conversation is never touched.
        input.apply_image_request_limits();
        // Per-turn wins over the model-wide setting, so a sub-agent or a
        // compaction pass can think less than the user's turn without changing
        // the model's configuration for everyone.
        let reasoning_effort = input
            .reasoning_effort
            .clone()
            .filter(|effort| !effort.trim().is_empty())
            .or_else(|| self.reasoning_effort_for_model(&model));
        // The mode this turn runs in, which decides both the sampling the
        // model's card recommends and whether there is any thinking to cap.
        let thinking = !matches!(
            reasoning_effort.as_deref().map(str::trim),
            Some("none") | Some("off")
        );
        // Every layer, field by field, in the one order that is written down:
        // request (and the agent profile the loop folded into it) → this model's
        // `modelSampling` block for this mode → the family card → the provider's
        // own values → the family table. See `ProviderConfig::turn_sampling`.
        //
        // Then the endpoint's own table: a value the API would refuse is dropped
        // before it reaches the body, with one line in the log saying so.
        let sampling = self
            .config
            .accepted_sampling(&model, self.config.turn_sampling(&model, &input, thinking));
        let temperature = sampling.temperature;
        let top_p = sampling.top_p;
        let top_k = sampling.top_k;
        let presence_penalty = sampling.presence_penalty;
        let min_p = sampling.min_p;
        let frequency_penalty = sampling.frequency_penalty;
        let repeat_penalty = sampling.repeat_penalty;
        let max_tokens = input.max_tokens.or(self.config.max_tokens);
        let stop = self.config.stop_sequences.clone();
        let vision_flag = Arc::clone(&self.vision_supported);
        let audio_supported = self.config.audio_supported;
        let video_supported = self.config.video_supported;
        let temperature_flag = Arc::clone(&self.temperature_supported);
        let rejected_images = Arc::clone(&self.rejected_images);
        let url = self.chat_completions_url();
        let http = self.http.clone();
        let api_key = self.config.api_key.clone().unwrap_or_default();
        let catalog_lists_none = reasoning_effort.as_deref().map(str::trim) == Some("none")
            && catalog_lists_none_for_endpoint(&self.config.base_url, &model);
        let endpoint_base = self.config.base_url.clone();
        let caps_cell = Arc::clone(&self.reasoning_caps);
        let caps_http = self.http.clone();
        let caps_props_url = self.props_url();
        // Raw passthrough layers (TOML provider_options/request_options, or
        // raw relay keys). The request-level one merges first so it wins over
        // the provider-level one; both lose to managed keys (merge_extra_body).
        let input_extra_body = input.extra_body.clone();
        let config_extra_body = self.config.extra_body.clone();
        // What this MODEL's own variant adds (a LoRA, say). Merged before the
        // raw layers: per model is more specific than per provider, and the
        // guarded merge keeps Blazer's own keys out of both.
        let variant_body = self.config.variant.as_ref().and_then(|v| v.body.clone());
        let extra_headers = self.config.extra_headers.clone();
        // Which conversation this turn belongs to, for the OpenCode session
        // header (see opencode_session_header). Per-request: the client we are
        // running on is shared by every session.
        let session_id = input.session_id.clone();
        // The round-trip toggle for this provider (see ProviderConfig). Copied
        // out of `self` before the spawn: the task must not borrow the client.
        let preserve_reasoning = self.config.preserve_reasoning;
        let stream_limits = self.config.stream_limits;
        // Whether this endpoint is Blazer's own relay, which books the call and
        // is the only peer that understands Blazer's own request fields.
        let blazer_relay = self.config.blazer_relay;

        tokio::spawn(async move {
            let start = Instant::now();
            let mut tok_pred: usize = 0;
            let mut tok_eval: usize = 0;
            // When the server provides usage counts we trust those and stop counting manually.
            let mut got_server_usage = false;
            // The cache split of `tok_eval`, when the provider reports one.
            // Stays `None` (not 0) while nobody says anything.
            let mut tok_cached: Option<u64> = None;
            let mut tok_cache_written: Option<u64> = None;

            let reasoning_caps = caps_cell
                .get_or_init(|| async {
                    // A capability probe, not the answer: a host that accepts the
                    // connection and then says nothing must not hold the turn
                    // hostage before the stream limits even start.
                    let probe = async {
                        match caps_http.get(&caps_props_url).send().await {
                            Ok(resp) => match resp.text().await {
                                Ok(b) => crate::reasoning::parse_props_caps(&b),
                                Err(_) => crate::reasoning::ReasoningCaps::default(),
                            },
                            Err(_) => crate::reasoning::ReasoningCaps::default(),
                        }
                    };
                    tokio::time::timeout(Duration::from_secs(20), probe)
                        .await
                        .unwrap_or_default()
                })
                .await
                .clone();
            let reasoning_style = crate::reasoning::style_for_openai_compat(&reasoning_caps);

            let res: Result<Option<String>, String> = async {
                // vision_flag may be flipped to false mid-session if the backend
                // rejects an image-bearing request (auto-detection below).
                let mut vision_active = vision_flag.load(Ordering::Relaxed);
                let mut vision_retry = false; // set true to rebuild body without images
                let mut temperature_active = temperature_flag.load(Ordering::Relaxed);
                let mut temperature_retry = false; // set true to rebuild without temperature
                let mut bad_image_retry = false; // set true to rebuild without refused images
                let mut bad_image_retried = false; // only once per request

                let build_body =
                    |vision: bool, send_temperature: bool| -> Result<serde_json::Value, String> {
                    let rejected = rejected_images
                        .lock()
                        .map(|set| set.clone())
                        .unwrap_or_default();
                    let (messages, media_parts) = Self::build_messages(
                        &input,
                        MediaInputs {
                            vision,
                            audio: audio_supported,
                            video: video_supported,
                        },
                        &rejected,
                    );
                    let mut builder = CreateChatCompletionRequestArgs::default();
                    builder.model(&model).messages(messages).stream(true);
                    // Only sent when a model or provider actually declared
                    // stop sequences — no built-in default list. An empty
                    // `stop` array is not the same as an absent key to every
                    // backend, so this is a skip, not an empty-array send.
                    if !stop.is_empty() {
                        builder.stop(StopConfiguration::StringArray(stop.clone()));
                    }
                    // Left out rather than pinned to 1: a model that refuses our
                    // value either takes only its own default or rejects the key
                    // outright, and omitting it satisfies both. Also left out
                    // entirely when nothing (request, model, provider, family
                    // table) declared a temperature.
                    if send_temperature {
                        if let Some(temperature) = temperature {
                            builder.temperature(temperature);
                        }
                    }
                    // Only a declared cap hits the wire: when nothing declares
                    // max_tokens the key is omitted and the upstream API
                    // applies its own ceiling. No artificial floor.
                    if let Some(max_tokens) = max_tokens {
                        builder.max_tokens(max_tokens);
                    }
                    let request = builder
                        .build()
                        .map_err(|e| format!("request build error: {e}"))?;
                    let mut body = serde_json::to_value(&request)
                        .map_err(|e| format!("request serialization error: {e}"))?;
                    splice_media_parts(&mut body, &media_parts);
                    // Whether a prior turn's plain reasoning may ride back on
                    // this request: the provider's toggle AND the endpoint's
                    // own answer (or, for a model whose card says it keeps its
                    // thinking, the card).
                    let plain_replay = crate::reasoning::plain_replay_allowed(
                        preserve_reasoning,
                        reasoning_style,
                        &reasoning_caps,
                        &model,
                    ) && !crate::reasoning::endpoint_rejects_unknown_fields(&endpoint_base);
                    if blazer_relay {
                        // The relay translates the level against the real
                        // endpoint's own capabilities; this client has none to
                        // translate with, so it must not swallow the word.
                        crate::reasoning::forward_effort_to_relay(
                            &mut body,
                            reasoning_effort.as_deref(),
                        );
                    } else {
                        crate::reasoning::apply_reasoning(
                            &mut body,
                            reasoning_style,
                            reasoning_effort.as_deref(),
                            &reasoning_caps,
                            max_tokens,
                        );
                        // llama.cpp only renders the reasoning of a prior turn
                        // when the template is told to keep it: the field
                        // alone is not enough on every image. A model whose
                        // card asks for it gets both names.
                        crate::reasoning::apply_preserve_thinking(
                            &mut body,
                            reasoning_style,
                            &model,
                            plain_replay,
                        );
                        // Thinking and answering have their own budgets on a
                        // model that declares them: one cap for both is what
                        // truncates a 160k-token thought, or its answer.
                        crate::reasoning::apply_reasoning_budget(
                            &mut body,
                            reasoning_style,
                            &model,
                            reasoning_effort.as_deref(),
                            max_tokens.is_some(),
                        );
                        crate::reasoning::say_none_if_catalogue_vouches(
                            &mut body,
                            reasoning_style,
                            catalog_lists_none,
                        );
                    }
                    crate::reasoning::drop_fields_the_endpoint_rejects(&mut body, &endpoint_base);
                    body["stream_options"] = serde_json::json!({"include_usage": true});
                    if let Some(top_p) = top_p {
                        body["top_p"] = serde_json::Value::from(top_p);
                    }
                    if let Some(top_k) = top_k {
                        body["top_k"] = serde_json::Value::from(top_k);
                    }
                    if let Some(pp) = presence_penalty {
                        body["presence_penalty"] = serde_json::Value::from(pp);
                    }
                    if let Some(min_p) = min_p {
                        body["min_p"] = serde_json::Value::from(min_p);
                    }
                    // The two penalty knobs the block added. Only a model whose
                    // configuration names them sends them, and the endpoint's
                    // table above has already dropped the ones it refuses:
                    // `repeat_penalty` is llama.cpp's name, `frequency_penalty`
                    // is the OpenAI one, and a local runtime takes both.
                    if let Some(frequency_penalty) = frequency_penalty {
                        body["frequency_penalty"] = serde_json::Value::from(frequency_penalty);
                    }
                    if let Some(repeat_penalty) = repeat_penalty {
                        body["repeat_penalty"] = serde_json::Value::from(repeat_penalty);
                    }
                    if let Some(ref kwargs) = input.chat_template_kwargs {
                        // Merge, key by key, instead of replacing the object:
                        // the reasoning translation above lives in the same
                        // place (the model's own rung, its off word, the flag
                        // that keeps its thinking), and replacing the object is
                        // how a per-request `enable_thinking` silently dropped
                        // all three. The request still wins on every key it
                        // names.
                        let merged_in_place =
                            match (kwargs, body.get_mut("chat_template_kwargs")) {
                                (
                                    serde_json::Value::Object(extra),
                                    Some(serde_json::Value::Object(existing)),
                                ) => {
                                    for (key, value) in extra {
                                        existing.insert(key.clone(), value.clone());
                                    }
                                    true
                                }
                                _ => false,
                            };
                        if !merged_in_place {
                            body["chat_template_kwargs"] = kwargs.clone();
                        }
                    }
                    if let Some(tools) = input.tools.as_ref().filter(|tools| !tools.is_empty()) {
                        body["tools"] = serde_json::json!(tools
                            .iter()
                            .map(|tool| {
                                serde_json::json!({
                                    "type": "function",
                                    "function": {
                                        "name": tool.name,
                                        "description": tool.description,
                                        "parameters": tool.parameters,
                                    }
                                })
                            })
                            .collect::<Vec<_>>());
                        body["tool_choice"] = input
                            .tool_choice
                            .clone()
                            .unwrap_or_else(|| serde_json::json!("auto"));
                    }
                    if input.messages.iter().any(|m| m.tool_calls.is_some()) {
                        // OpenAI expects explicit `content: null` (not a missing
                        // key) on assistant turns that only carry tool_calls.
                        if let Some(messages) =
                            body.get_mut("messages").and_then(|m| m.as_array_mut())
                        {
                            for message in messages.iter_mut() {
                                if message.get("tool_calls").is_some()
                                    && message.get("content").is_none()
                                {
                                    message["content"] = serde_json::Value::Null;
                                }
                            }
                        }
                    }
                    // The Chat Completions half of the round-trip: a prior
                    // assistant turn's reasoning rides back as
                    // `reasoning_content`. Alignment is by role scan, not by
                    // index — `build_messages` can skip a message whose builder
                    // failed, and prepends the system message.
                    //
                    // Not to a host that 422s on fields it never declared:
                    // Mistral replays its trace inside `message.content` as
                    // ThinkChunks, and `reasoning_content` is not in its
                    // schema, so sending it would cost the whole call.
                    if plain_replay {
                        if let Some(messages) =
                            body.get_mut("messages").and_then(|m| m.as_array_mut())
                        {
                            let mut body_idx =
                                if input.system.trim().is_empty() { 0 } else { 1 };
                            for msg in &input.messages {
                                if msg.role == "assistant" {
                                    while let Some(message) = messages.get(body_idx) {
                                        if message.get("role").and_then(serde_json::Value::as_str)
                                            == Some("assistant")
                                        {
                                            break;
                                        }
                                        body_idx += 1;
                                    }
                                    if let Some(ReasoningTrace::Plain { text }) =
                                        msg.reasoning_trace.as_ref()
                                    {
                                        if let Some(message) = messages.get_mut(body_idx) {
                                            message["reasoning_content"] =
                                                serde_json::json!(text);
                                        }
                                    }
                                    body_idx += 1;
                                }
                            }
                        }
                    }
                    // The model's own variant first, then the raw passthrough
                    // LAST: everything managed is already in the body, so rule
                    // (b) protects it; request-level wins over provider-level
                    // on raw-key collisions.
                    merge_extra_body(&mut body, variant_body.as_ref());
                    merge_extra_body(&mut body, input_extra_body.as_ref());
                    merge_extra_body(&mut body, config_extra_body.as_ref());
                    // The reserved llama-server slot goes AFTER the raw layer so
                    // neither a TOML request_option nor a relayed key can move a
                    // conversation out of the slot its KV cache lives in.
                    if let Some(id_slot) = input.id_slot {
                        body["id_slot"] = serde_json::json!(id_slot);
                    }
                    // Blazer's own fields go to a Blazer relay and nowhere else:
                    // a real provider would see unknown keys, and a strict one
                    // refuses the whole turn. The relay books this call and is
                    // the only thing that needs the parent conversation.
                    //
                    // The conversation is the REQUEST's, not the client's, and
                    // it is written here — after the raw layers — so it wins:
                    // the client that carries one was built once for one
                    // conversation and is then handed to a child running the
                    // same provider and model (`provider_for_runtime`). A child
                    // arriving as its parent displaces the parent's answer: the
                    // relay keeps one live call per conversation and cancels the
                    // one it replaces (P18, 2026-12-03: 43 of ~450 calls empty,
                    // nearly all sub-agents). A caller that names no
                    // conversation keeps the client's, which is how an
                    // auxiliary call still says which conversation it serves.
                    if blazer_relay {
                        if let Some(own) = session_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|id| !id.is_empty())
                        {
                            body["blazer_session_id"] = serde_json::json!(own);
                        }
                        if let Some(parent) = input
                            .session_parent
                            .as_deref()
                            .map(str::trim)
                            .filter(|id| !id.is_empty())
                        {
                            body["blazer_session_parent"] = serde_json::json!(parent);
                        }
                        // What the call is FOR, and the relay's answer differs:
                        // a conversation's turn may replace the conversation's
                        // previous answer, a one-shot (a title, a recap) may
                        // not. It used to travel only in the client's
                        // `extra_body`, where every request of a relay client
                        // said "session" — so a title arriving while the person
                        // waited cancelled the turn, and a turn cancelled the
                        // title (03-12). The request's own kind wins, exactly
                        // like its conversation.
                        body["blazer_call_kind"] = serde_json::json!(input.slot_call_kind.as_str());
                        // The turn's routing token, when this client has one:
                        // the relay replays it on the provider's own header, so
                        // a turn that began on a direct connection and goes on
                        // through the relay stays on the same backend.
                        if let Some(token) = input
                            .turn_state
                            .as_deref()
                            .and_then(TurnState::token)
                        {
                            body["blazer_turn_state"] = serde_json::json!(token);
                        }
                        // The provider's own reasoning items, back to the relay
                        // that handed them over. Chat Completions has no field
                        // for a sealed blob, and without them a server-mode turn
                        // reasons from scratch on every tool round.
                        //
                        // Each group travels under the id of the first call of
                        // the response that produced it: that is the only name
                        // for a response that survives a compaction, and it is
                        // what lets the relay put the items back ahead of that
                        // call — the provider refuses reasoning out of place.
                        if preserve_reasoning {
                            let groups: serde_json::Map<String, serde_json::Value> = input
                                .messages
                                .iter()
                                .filter(|message| message.role == "assistant")
                                .filter_map(|message| {
                                    let ReasoningTrace::Encrypted { items } =
                                        message.reasoning_trace.as_ref()?
                                    else {
                                        return None;
                                    };
                                    let call = message.tool_calls.as_ref()?.first()?;
                                    let sealed: Vec<&serde_json::Value> = items
                                        .iter()
                                        .filter(|item| carries_encrypted_content(item))
                                        .collect();
                                    (!sealed.is_empty())
                                        .then(|| (call.id.clone(), serde_json::json!(sealed)))
                                })
                                .collect();
                            if !groups.is_empty() {
                                body["blazer_reasoning_items"] =
                                    serde_json::Value::Object(groups);
                            }
                        }
                    }
                    Ok(body)
                };

                let mut body = build_body(vision_active, temperature_active)?;
                if crate::wire_log::enabled() {
                    crate::wire_log::record(
                        crate::wire_log::Wire::Request,
                        &url,
                        &model,
                        &serde_json::to_string(&body).unwrap_or_default(),
                    );
                }

                let (resp, mut clock) = {
                    let mut send_attempt: usize = 0;
                    loop {
                        if vision_retry || temperature_retry || bad_image_retry {
                            vision_retry = false;
                            temperature_retry = false;
                            bad_image_retry = false;
                            body = build_body(vision_active, temperature_active)?;
                        }

                        if cancel.is_cancelled() {
                            return Ok(None);
                        }

                        let mut req = http
                            .post(&url)
                            .header("content-type", "application/json")
                            .json(&body);
                        if !api_key.trim().is_empty() {
                            req = req.bearer_auth(&api_key);
                        }
                        req = apply_extra_headers(req, &extra_headers);
                        req = apply_opencode_session_header(
                            req,
                            &url,
                            session_id.as_deref(),
                            &extra_headers,
                        );

                        // The first-byte limit starts here and covers the wait
                        // for the response head too: llama.cpp may send its
                        // headers only once the first token is ready, after a
                        // prefill that can take minutes. Cancellable, so a
                        // pause does not have to wait that out.
                        let clock = crate::stream_guard::StreamClock::start(stream_limits);
                        let sent = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Ok(None),
                            sent = tokio::time::timeout_at(clock.deadline(), req.send()) => sent,
                        };
                        let sent = match sent {
                            Ok(sent) => sent,
                            Err(_) => return Err(clock.stall_message()),
                        };
                        match sent {
                            Ok(resp) if resp.status().is_success() => break (resp, clock),
                            Ok(resp) => {
                                let status = resp.status().as_u16();
                                let hint = retry_hint_prefix(resp.headers());
                                let body = resp.text().await.unwrap_or_default();
                                let snippet: String = body.chars().take(500).collect();

                                // The provider could not decode an image (empty or
                                // corrupt file). It sits in the history, so without
                                // this every later turn fails the same way and the
                                // session is dead. Leave out the images this request
                                // carried — vision stays on, new images still go —
                                // and retry once. Checked before the vision test so a
                                // decode error never switches vision off.
                                if vision_active
                                    && !bad_image_retried
                                    && Self::is_bad_image_error(status, &body)
                                {
                                    let fingerprints = sent_image_fingerprints(&input);
                                    let added = rejected_images
                                        .lock()
                                        .map(|mut set| {
                                            fingerprints.into_iter().filter(|f| set.insert(*f)).count()
                                        })
                                        .unwrap_or(0);
                                    if added > 0 {
                                        warn!(
                                            "Backend could not decode an image ({}); retrying without the {} image(s) this request carried",
                                            status, added
                                        );
                                        bad_image_retried = true;
                                        bad_image_retry = true;
                                        continue;
                                    }
                                }

                                // Auto-detect vision rejection: retry once without images
                                // and remember the flag for the rest of this session.
                                if vision_active
                                    && Self::is_vision_not_supported_error(status, &body)
                                {
                                    warn!(
                                        "Backend rejected image content ({}); retrying without images and disabling vision for this session",
                                        status
                                    );
                                    vision_active = false;
                                    vision_flag.store(false, Ordering::Relaxed);
                                    vision_retry = true;
                                    continue;
                                }

                                // The model takes exactly one temperature, or
                                // none. Drop ours, retry, and remember it so the
                                // rest of the session costs nothing.
                                if temperature_active
                                    && Self::is_temperature_not_supported_error(status, &body)
                                {
                                    warn!(
                                        "Backend rejected the temperature ({}); retrying without it and leaving it out for this session",
                                        status
                                    );
                                    temperature_active = false;
                                    temperature_flag.store(false, Ordering::Relaxed);
                                    temperature_retry = true;
                                    continue;
                                }

                                if Self::is_loading_model_response(status, &body)
                                    && send_attempt < 30
                                {
                                    send_attempt += 1;
                                    warn!(
                                        "OpenAI-compatible provider is still loading the model; retry attempt {}",
                                        send_attempt
                                    );
                                    sleep(Duration::from_secs(2)).await;
                                    continue;
                                }

                                crate::wire_log::record(
                                    crate::wire_log::Wire::HttpError,
                                    &url,
                                    &model,
                                    &format!("HTTP {status} {snippet}"),
                                );
                                return Err(format!(
                                    "{hint}{}{}",
                                    Self::normalize_http_error(status, &snippet),
                                    no_key_note(status, &api_key, &extra_headers)
                                ));
                            }
                            Err(error) => {
                                let message = Self::normalize_stream_error(&error.to_string());
                                if Self::should_retry_send_error(&message) && send_attempt < 5 {
                                    send_attempt += 1;
                                    warn!(
                                        "OpenAI-compatible send error; retry attempt {}: {}",
                                        send_attempt, message
                                    );
                                    sleep(Duration::from_millis(750)).await;
                                    continue;
                                }

                                return Err(format!("stream error: {}", message));
                            }
                        }
                    }
                };

                let mut stream = resp.bytes_stream();
                let mut buf = String::new();
                let mut byte_carry: Vec<u8> = Vec::new();
                let mut reasoning_open = false;
                // Accumulated `reasoning_content` for the round-trip: the same
                // deltas rendered as `<think>` tokens above, stored whole for
                // the next request to send back on this assistant message.
                let mut plain_reasoning = String::new();
                // The provider's own reasoning items, when a relay hands them
                // back on its own frame: a sealed blob that must reach the next
                // request untouched. Kept apart from the text above because it
                // is not text — nothing here is painted.
                let mut native_reasoning: Vec<serde_json::Value> = Vec::new();
                let mut done = false;
                let mut finish_reason: Option<String> = None;
                // Whether any answer text has reached the token stream yet.
                // Once it has, a `<think>` opened afterwards meets a renderer
                // whose thinking block is already closed, and the tags come out
                // as literal text in the reply.
                let mut emitted_text = false;
                let mut last_stream_detail: Option<String> = None;
                // The `event:` line that announced the next `data:` frame, if
                // any — `event: error` is how some providers say it failed.
                let mut pending_event: Option<String> = None;
                // Native tool-call deltas indexed by their `index` field.
                let mut tool_calls_acc: BTreeMap<u64, PendingToolCall> = BTreeMap::new();

                loop {
                    // A surface that stops reading has hung up, and that has to
                    // end the request: draining an answer into a channel nobody
                    // reads keeps the provider generating into a socket nobody
                    // holds, which on llama.cpp is a slot busy until the prompt
                    // finishes (`P18`, 29-11). The caller's token covers the
                    // surfaces that fire it; this covers a caller that only drops
                    // the receiver. `is_closed` and not a watcher holding a
                    // `Sender` clone: the clone would keep the channel open and
                    // hang the drain the caller runs after cancelling.
                    if tx.is_closed() {
                        debug!("openai-compat: the surface hung up");
                        break;
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            debug!("openai-compat: cancelled");
                            break;
                        }
                        item = tokio::time::timeout_at(clock.deadline(), stream.next()) => match item {
                            Err(_) => return Err(clock.stall_message()),
                            Ok(Some(Ok(bytes))) => {
                                // Anything at all — a keep-alive comment, a
                                // reasoning chunk, a tool-call fragment — is
                                // proof the provider is alive.
                                clock.touch();
                                push_utf8_streaming(&mut byte_carry, &bytes, &mut buf);
                                while let Some(nl) = buf.find('\n') {
                                    let line = buf[..nl].trim_end_matches('\r').to_string();
                                    buf = buf[nl + 1..].to_string();
                                    if !line.starts_with("data:") {
                                        if let Some(name) = line.strip_prefix("event:") {
                                            pending_event = Some(name.trim().to_string());
                                        }
                                        let detail = line.trim();
                                        if !detail.is_empty() {
                                            last_stream_detail = Some(detail.chars().take(500).collect());
                                        }
                                        continue;
                                    }
                                    let event_name = pending_event.take();
                                    let data = line["data:".len()..].trim();
                                    if data == "[DONE]" {
                                        done = true;
                                        break;
                                    }
                                    // The subscription's windows, when this is
                                    // a relay that has them: same instrument as
                                    // the ChatGPT client reads from headers in
                                    // direct mode, one frame here because the
                                    // answer already started (decided 03-12).
                                    if event_name.as_deref() == Some("blazer-usage") {
                                        if let Ok(windows) = serde_json::from_str::<
                                            Vec<crate::usage::UsageWindow>,
                                        >(data)
                                        {
                                            if !windows.is_empty() {
                                                let _ = tx
                                                    .send(StreamEvent::Usage(windows))
                                                    .await;
                                            }
                                        }
                                        continue;
                                    }
                                    // The relay's frame for the reasoning it
                                    // cannot write as Chat Completions text: the
                                    // provider's own items, sealed. They reach
                                    // the next request only if this turn keeps
                                    // them, and keeping them is exactly what a
                                    // server-mode tool loop was losing — the
                                    // model reasoned again from nothing on every
                                    // round.
                                    //
                                    // Nothing is rendered from here: the summary
                                    // already arrived as `thinking` content, and
                                    // the blob has no text form.
                                    if event_name.as_deref() == Some("blazer-reasoning") {
                                        if let Ok(items) = serde_json::from_str::<
                                            Vec<serde_json::Value>,
                                        >(data)
                                        {
                                            native_reasoning.extend(
                                                items
                                                    .into_iter()
                                                    .filter(|item| {
                                                        carries_encrypted_content(item)
                                                    }),
                                            );
                                        }
                                        continue;
                                    }
                                    let value: serde_json::Value = match serde_json::from_str(data) {
                                        Ok(value) => {
                                            // An error can arrive inside a 200:
                                            // the status line was already sent
                                            // when the provider failed.
                                            if let Some(detail) =
                                                crate::stream_guard::stream_error_in_frame(
                                                    event_name.as_deref(),
                                                    &value,
                                                )
                                            {
                                                return Err(crate::stream_guard::stream_error_message(&detail));
                                            }
                                            last_stream_detail = Some(data.chars().take(500).collect());
                                            if crate::wire_log::enabled() {
                                                crate::wire_log::record(
                                                    crate::wire_log::Wire::Frame,
                                                    &url,
                                                    &model,
                                                    data,
                                                );
                                            }
                                            value
                                        }
                                        Err(_) => {
                                            // `event: error` with a body that
                                            // is not JSON at all.
                                            if event_name
                                                .as_deref()
                                                .is_some_and(|n| n.eq_ignore_ascii_case("error"))
                                            {
                                                return Err(crate::stream_guard::stream_error_message(
                                                    &data.chars().take(500).collect::<String>(),
                                                ));
                                            }
                                            continue;
                                        }
                                    };
                                    // The turn's routing token, when this is a
                                    // Blazer relay that learned one from the
                                    // provider. It rides the terminal chunk
                                    // because the response head went out with
                                    // the first token.
                                    if let Some(state) = input.turn_state.as_deref() {
                                        if let Some(token) = value
                                            .get("blazer_turn_state")
                                            .and_then(|v| v.as_str())
                                        {
                                            state.remember(token);
                                        }
                                    }
                                    let counts = openai_compat_usage_counts(&value);
                                    if let Some(prompt) = counts.prompt {
                                        tok_eval = prompt as usize;
                                        // Same blob, same source: the split only
                                        // means anything next to the total it
                                        // belongs to.
                                        tok_cached = counts.cached;
                                        tok_cache_written = counts.cache_written;
                                    }
                                    if let Some(completion) = counts.completion {
                                        tok_pred = completion as usize;
                                        got_server_usage = true;
                                    }
                                    if let Some(choices) = value.get("choices").and_then(|v| v.as_array()) {
                                        for choice in choices {
                                            let delta = choice.get("delta").unwrap_or(&serde_json::Value::Null);
                                            // The trace this delta carries. `reasoning_content`
                                            // (and its two aliases) is the plain Chat
                                            // Completions field; Mistral's reasoning models
                                            // say the same thing in `content`, as a list of
                                            // chunks (`{"type":"thinking",…}` for the trace,
                                            // `{"type":"text",…}` for the answer). Both take
                                            // the reasoning branch below, so the trace reaches
                                            // the reasoning channel and the answer the text one.
                                            let mut reasoning_deltas: Vec<String> = delta
                                                .get("reasoning_content")
                                                .or_else(|| delta.get("reasoning_text"))
                                                .or_else(|| delta.get("reasoning"))
                                                .and_then(|v| v.as_str())
                                                .filter(|text| !text.is_empty())
                                                .map(str::to_string)
                                                .into_iter()
                                                .collect();
                                            let mut content_deltas: Vec<String> = Vec::new();
                                            if let Some(content) = delta.get("content") {
                                                for part in openai_compat_content_parts(content) {
                                                    match part {
                                                        ContentPart::Thinking(text) => {
                                                            reasoning_deltas.push(text)
                                                        }
                                                        ContentPart::Text(text) => {
                                                            content_deltas.push(text)
                                                        }
                                                    }
                                                }
                                            }
                                            for reasoning in reasoning_deltas {
                                                // A new summary heading starts its own
                                                // paragraph.
                                                //
                                                // Relays that hand us whole summary PARTS
                                                // rather than a character stream deliver
                                                // "**Planning the swarm**" and "**Designing
                                                // the roles**" as two deltas, and appending
                                                // them raw produced "**A****B**" — which
                                                // markdown reads as one unterminated bold
                                                // run, so the whole rest of the block came
                                                // out mangled. Only a delta that OPENS with
                                                // `**` is treated this way, so a provider
                                                // streaming character by character is
                                                // untouched.
                                                let starts_heading = reasoning.starts_with("**")
                                                    && !plain_reasoning.is_empty()
                                                    && !plain_reasoning.ends_with('\n');
                                                let separator = if starts_heading { "\n\n" } else { "" };
                                                plain_reasoning.push_str(separator);
                                                plain_reasoning.push_str(&reasoning);
                                                // Reasoning that arrives AFTER the answer has
                                                // started never reaches the token stream.
                                                //
                                                // A turn with tool calls reasons again once
                                                // the reply is underway, and a `<think>`
                                                // opened at that point meets a renderer whose
                                                // thinking block is already closed — so the
                                                // tags land in the answer as literal
                                                // `<think>…</think>`, which is what came back
                                                // on 2026-09-12. responses.rs already
                                                // refuses this; the chat-completions path
                                                // never learned. It is still accumulated
                                                // above, so the trace keeps it; only the
                                                // rendering is dropped.
                                                if !emitted_text {
                                                    if !reasoning_open {
                                                        let _ = tx.send(StreamEvent::Token { content: "<think>".into() }).await;
                                                        reasoning_open = true;
                                                    }
                                                    let _ = tx
                                                        .send(StreamEvent::Token {
                                                            content: format!("{separator}{reasoning}"),
                                                        })
                                                        .await;
                                                }
                                            }

                                            for content in content_deltas {
                                                emitted_text = true;
                                                if reasoning_open {
                                                    let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                                                    reasoning_open = false;
                                                }
                                                if !got_server_usage {
                                                    tok_pred += 1;
                                                }
                                                let _ = tx.send(StreamEvent::Token { content }).await;
                                            }
                                            // Native function-calling deltas: id/name arrive on
                                            // the first chunk of each index; arguments is a
                                            // fragmented JSON string concatenated here.
                                            if let Some(tool_calls) =
                                                delta.get("tool_calls").and_then(|v| v.as_array())
                                            {
                                                for call in tool_calls {
                                                    let index = call
                                                        .get("index")
                                                        .and_then(|v| v.as_u64())
                                                        .unwrap_or(0);
                                                    let pending =
                                                        tool_calls_acc.entry(index).or_default();
                                                    if let Some(id) = call
                                                        .get("id")
                                                        .and_then(|v| v.as_str())
                                                        .filter(|s| !s.is_empty())
                                                    {
                                                        pending.id = id.to_string();
                                                    }
                                                    if let Some(function) = call.get("function") {
                                                        if let Some(name) = function
                                                            .get("name")
                                                            .and_then(|v| v.as_str())
                                                            .filter(|s| !s.is_empty())
                                                        {
                                                            pending.name = name.to_string();
                                                        }
                                                        if let Some(args) = function
                                                            .get("arguments")
                                                            .and_then(|v| v.as_str())
                                                        {
                                                            pending.arguments.push_str(args);
                                                            if !args.is_empty() {
                                                                let _ = tx
                                                                    .send(StreamEvent::ToolCallDelta {
                                                                        index,
                                                                        name: pending.name.clone(),
                                                                        fragment: args.to_string(),
                                                                    })
                                                                    .await;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            if let Some(reason) = choice
                                                .get("finish_reason")
                                                .and_then(|v| v.as_str())
                                                .filter(|value| !value.is_empty())
                                            {
                                                finish_reason = Some(reason.to_string());
                                                if reasoning_open {
                                                    let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                                                    reasoning_open = false;
                                                }
                                            }
                                        }
                                    }
                                }
                                if done {
                                    break;
                                }
                            }
                            Ok(Some(Err(e))) => {
                                let message = Self::normalize_stream_error(&e.to_string());
                                return Err(format!("stream chunk error: {}", message));
                            }
                            Ok(None) => break, // stream ended normally
                        }
                    }
                }
                if reasoning_open {
                    let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                }
                // The captured reasoning rides on the assistant message this
                // call produces, ready for the next request to send back.
                let reasoning_chars = plain_reasoning.chars().count();
                let had_tool_calls = !tool_calls_acc.is_empty();
                // A relayed item wins over the text: it is the shape the
                // provider itself accepts back, and a trace can only be one of
                // the two. The text that was asked for is still on screen — it
                // came in as `thinking` content, not from here.
                if !native_reasoning.is_empty() {
                    let _ = tx
                        .send(StreamEvent::Reasoning(ReasoningTrace::Encrypted {
                            items: native_reasoning,
                        }))
                        .await;
                } else if !plain_reasoning.is_empty() {
                    let _ = tx
                        .send(StreamEvent::Reasoning(ReasoningTrace::Plain {
                            text: plain_reasoning,
                        }))
                        .await;
                }
                if !tool_calls_acc.is_empty() {
                    // Native tool calls are emitted right before `Done`.
                    let calls = tool_calls_acc
                        .into_values()
                        .map(|pending| NativeToolCall {
                            id: pending.id,
                            arguments: parse_tool_arguments(&pending.arguments, &pending.name),
                            name: pending.name,
                        })
                        .collect::<Vec<_>>();
                    let _ = tx.send(StreamEvent::ToolCalls(calls)).await;
                }
                // No text and no tool calls: say WHY rather than hand back an
                // empty answer — unless it is reasoning that ended on a natural
                // stop, which the agent nudges to continue (see
                // `is_empty_stream_failure`).
                if !cancel.is_cancelled() && !emitted_text && !had_tool_calls {
                    let trailing = buf.trim();
                    if !trailing.is_empty() {
                        last_stream_detail = Some(trailing.chars().take(500).collect());
                    }
                    // A plain JSON error body (no `data:` framing) inside a 200.
                    if let Some(detail) = last_stream_detail
                        .as_deref()
                        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                        .and_then(|value| crate::stream_guard::stream_error_in_frame(None, &value))
                    {
                        return Err(crate::stream_guard::stream_error_message(&detail));
                    }
                    let empty = crate::stream_guard::EmptyStream {
                        reasoning_chars,
                        reasoning_hidden: false,
                        finish_reason: finish_reason.as_deref(),
                        detail: last_stream_detail.as_deref(),
                    };
                    if crate::stream_guard::is_empty_stream_failure(&empty) {
                        return Err(crate::stream_guard::diagnose_empty_stream(&empty));
                    }
                }
                Ok(finish_reason)
            }
            .await;

            let dur = start.elapsed().as_millis() as u64;
            if crate::wire_log::enabled() {
                // The whole point of the capture: what the client concluded,
                // right next to the frames it concluded it from.
                crate::wire_log::record(
                    crate::wire_log::Wire::StreamEnd,
                    &url,
                    &model,
                    &match res.as_ref() {
                        Ok(finish_reason) => format!(
                            "ok finish_reason={} tokens_predicted={tok_pred} duration_ms={dur}",
                            finish_reason.as_deref().unwrap_or("<none>")
                        ),
                        Err(message) => format!("error {message}"),
                    },
                );
            }
            match res {
                Ok(finish_reason) => {
                    // Before `Done`, so whoever collects the turn can read the
                    // split and still see the totals arrive last, unchanged.
                    if tok_cached.is_some() || tok_cache_written.is_some() {
                        let _ = tx
                            .send(StreamEvent::CacheUsage {
                                read: tok_cached,
                                written: tok_cache_written,
                            })
                            .await;
                    }
                    let _ = tx
                        .send(StreamEvent::Done {
                            tokens_predicted: tok_pred,
                            tokens_evaluated: tok_eval,
                            duration_ms: dur,
                            finish_reason,
                        })
                        .await;
                }
                Err(msg) => {
                    warn!("OpenAiCompat error: {}", msg);
                    let _ = tx.send(StreamEvent::Error { message: msg }).await;
                }
            }
        });

        rx
    }
}

/// Returns the list of reasoning effort values that are valid for the given
/// provider + model combination, plus a human-readable provider name for error messages.
///
/// Effort levels for a (provider, model), refined by what the endpoint said
/// about itself.
///
/// The static table below can only know models someone wrote down; everything
/// else falls to the generic OpenAI-compatible ladder and is offered five tiers
/// nobody verified. A llama.cpp endpoint is the common case where that is simply
/// wrong: its models are thinking on/off, so "low/medium/high" are settings it
/// silently ignores. The `/props` probe already establishes this at runtime —
/// this is where that answer beats the table.
pub fn valid_efforts_with_caps(
    provider_id: &str,
    model: &str,
    caps: &crate::reasoning::ReasoningCaps,
) -> (Vec<String>, String) {
    let entry = catalog_entry_for(provider_id);
    valid_efforts_with_caps_and_entry(provider_id, model, caps, entry.as_ref())
}

/// [`valid_efforts_with_caps`] for a caller that already holds the provider's
/// catalogue entry.
///
/// The snapshot asks this once per model of every provider it knows — 300-odd
/// providers, thousands of models — and each `catalog_effort_ladder` call used
/// to clone the whole baked catalogue. One shared entry is the difference
/// between a snapshot that answers and one that takes minutes.
pub fn valid_efforts_with_caps_and_entry(
    provider_id: &str,
    model: &str,
    caps: &crate::reasoning::ReasoningCaps,
    entry: Option<&DirectProviderCatalogEntry>,
) -> (Vec<String>, String) {
    // A model whose own card names its rungs answers for itself, and it answers
    // first: `manual` is the person's word (handled by the caller), this is the
    // model's, and both beat what a probe or a catalogue guess says. A failed
    // `/props` — or an image serving the compatibility template — used to paint
    // a local model the generic five tiers, and on Qwen4 a tier its template
    // does not know is a rejected request, not a setting it ignores.
    if let Some(card) = crate::reasoning::reasoning_card_for(model) {
        if !card.tiers.is_empty() {
            let mut efforts = vec!["none".to_string()];
            efforts.extend(card.tiers.iter().map(|tier| tier.to_string()));
            return (efforts, "Local (escalera del modelo)".to_string());
        }
    }
    if caps.is_llamacpp {
        // The model names its own tiers, so we offer those and not a table
        // written here — a level this template does not know is a template
        // error, not a level it ignores.
        if caps.supports_reasoning_effort() {
            let mut efforts = vec!["none".to_string()];
            efforts.extend(caps.effort_ladder.iter().cloned());
            return (efforts, "Local (escalera del modelo)".to_string());
        }
        // The template names no ladder, only a toggle. A catalogue entry that
        // lists this exact model's rungs says more than "on/off" does — and
        // `on` is not one of its rungs, so offering it is offering a word the
        // model never uses (lote 66: Inkling answered none/on while the
        // catalogue lists none…max). Facts about this model first.
        if let Some(ladder) = entry.and_then(|entry| effort_ladder_of(entry, model)) {
            return (ladder, model.to_string());
        }
        return if caps.supports_enable_thinking {
            // Three answers, not two. "Auto" sends nothing and keeps whatever
            // the container was started with, so on a server whose default is
            // thinking-off the picker could only confirm it off — never turn it
            // back on. "on" is that missing answer.
            (
                vec!["none".to_string(), "on".to_string()],
                "Local (thinking on/off)".to_string(),
            )
        } else {
            // The template has no toggle, so nothing we send changes anything.
            (Vec::new(), "Local (no reasoning control)".to_string())
        };
    }
    if let Some(ladder) = entry.and_then(|entry| effort_ladder_of(entry, model)) {
        return (ladder, model.to_string());
    }
    let (efforts, name) = valid_efforts_for_provider(provider_id, model);
    (
        efforts.iter().map(|e| e.to_string()).collect(),
        name.to_string(),
    )
}

/// The levels models.dev lists for this exact model, if it lists any. "Off" is
/// in it when the catalogue says so or we know this model's way of saying it.
pub fn catalog_effort_ladder(provider_id: &str, model: &str) -> Option<Vec<String>> {
    let entry = catalog_entry_for(provider_id)?;
    effort_ladder_of(&entry, model)
}

/// The baked catalogue's entry for a provider id, from ONE shared read: the
/// entry is cloned, not the whole catalogue. Every per-model question of one
/// provider takes this entry, which is what keeps a snapshot of 300 providers
/// from cloning 300 catalogues.
pub fn catalog_entry_for(provider_id: &str) -> Option<DirectProviderCatalogEntry> {
    if provider_id.is_empty() {
        return None;
    }
    let cwd = std::env::current_dir().ok();
    let catalog = load_direct_provider_catalog_shared(cwd.as_deref());
    let wanted = crate::models_dev::normalize_provider_id(provider_id);
    catalog.iter().find(|entry| entry.id == wanted).cloned()
}

/// [`catalog_effort_ladder`] for a catalogue entry the caller already has, so
/// a screen that gathered its providers once does not reload the catalogue per
/// model. Same rule, same values.
pub fn effort_ladder_of(entry: &DirectProviderCatalogEntry, model: &str) -> Option<Vec<String>> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    // The model's own card first, for the same reason as
    // `valid_efforts_with_caps_and_entry`: the TUI in direct mode has no
    // endpoint to ask, and one model must not answer two ladders.
    if let Some(card) = crate::reasoning::reasoning_card_for(model) {
        if !card.tiers.is_empty() {
            let mut values = vec!["none".to_string()];
            values.extend(card.tiers.iter().map(|tier| tier.to_string()));
            return Some(values);
        }
    }
    let mut values = entry
        .model_effort_values
        .get(model)
        .cloned()
        .filter(|values| !values.is_empty())?;
    if crate::reasoning::openai_off_is_known(model) && !values.iter().any(|value| value == "none") {
        values.insert(0, "none".to_string());
    }
    Some(values)
}

/// Does the catalogue say the model behind this endpoint takes the word `none`?
fn catalog_lists_none_for_endpoint(base_url: &str, model: &str) -> bool {
    let wanted = base_url.trim_end_matches('/');
    let cwd = std::env::current_dir().ok();
    load_direct_provider_catalog_shared(cwd.as_deref())
        .iter()
        .filter(|entry| entry.base_url.trim_end_matches('/') == wanted)
        .any(|entry| {
            entry
                .model_effort_values
                .get(model)
                .is_some_and(|values| values.iter().any(|value| value == "none"))
        })
}

/// For models the catalogue says nothing about. `none` only where there is a
/// known way to turn reasoning off: elsewhere the option would change nothing,
/// and it is better not offered (OpenCode's rule, `variant.ts`).
pub fn valid_efforts_for_provider<'a>(provider_id: &str, model: &str) -> (&'a [&'a str], &'a str) {
    let pid = provider_id.to_ascii_lowercase();
    let mid = model.to_ascii_lowercase();

    // DeepSeek: low/medium silently map to high, xhigh silently maps to max.
    if mid.contains("deepseek") {
        return (&["none", "high", "max"], "DeepSeek");
    }
    // Kimi (MoonshotAI) — compatible effort levels
    if mid.contains("kimi") || mid.contains("moonshot") {
        return (&["low", "medium", "high"], "Kimi");
    }
    // OpenRouter used to answer `low|medium|high` for every model of it that no
    // row above named, "because OpenRouter passes reasoning.effort upstream".
    // True of the relay, false of the model: Ember, an id the catalogue does
    // not know, showed Bajo/Medio/Alto it never published (08-12). A model of
    // OpenRouter whose own family or catalogue entry says nothing falls through
    // to the empty answer at the bottom, like any other.
    // MiniMax exposes no reasoning knob at all: the m2 line is thinking-only, so
    // it cannot be turned off and has no tiers to pick between. Offering "none"
    // here was backwards — it advertised the one setting the model can't honour.
    // Empty means the UI keeps only "Auto" (use the provider's own default),
    // which is the truth. Matches opencode `transform.ts`, which returns no
    // reasoning options for minimax.
    if pid == "minimax" || mid.contains("minimax") {
        return (&[], "MiniMax");
    }
    // Anthropic. Adaptive models decide *whether* to think on their own, so the
    // ladder only sets how hard — and `xhigh` only exists from 4.7. The authoritative
    // answer is per-model: GET /v1/models/{id} reports `capabilities.effort.<level>`
    // and `capabilities.thinking.types`, which is what should eventually replace
    // this (claude-opus-4-8 already reports `thinking.types.enabled: false`).
    if pid.contains("anthropic") || mid.contains("claude-") {
        if crate::reasoning::anthropic_uses_adaptive_thinking(&mid) {
            return (
                &["none", "low", "medium", "high", "xhigh", "max"],
                "Anthropic (adaptive)",
            );
        }
        // 4.6 took adaptive but never had xhigh; older models use token budgets.
        return (&["none", "low", "medium", "high", "max"], "Anthropic");
    }
    // OpenAI GPT-5 family: accepted tiers depend on the minor version. 5.1
    // replaced GPT-5's `minimal` with `none`; 5.2 added `xhigh`; 5.6 added a
    // literal `max` rung. Keep this model-specific: sending max to a pre-5.6
    // API can produce a 400.
    if crate::reasoning::is_openai_reasoning_family(&mid) {
        return match crate::reasoning::openai_family_version(&mid) {
            // 5.6 and every GPT-6 id: the full ladder, `max` included. The
            // label stays the family's, because which generation an id is
            // names no user-facing concept.
            Some(v) if v >= 6 => (&["none", "low", "medium", "high", "xhigh", "max"], "OpenAI"),
            Some(1) => (&["none", "low", "medium", "high"], "OpenAI GPT-5.1"),
            Some(_) => (
                &["none", "low", "medium", "high", "xhigh"],
                "OpenAI GPT-5.2+",
            ),
            None => (&["minimal", "low", "medium", "high"], "OpenAI GPT-5"),
        };
    }
    // Nobody describes this model: no levels are invented for it. This row used
    // to answer `low|medium|high|max` for everything it did not recognise, so a
    // model with no catalogue entry, no endpoint ladder and no hand-written one
    // still offered «Bajo/Medio/Alto» in the picker (web, 08-12) — levels that
    // change nothing or are rejected by the provider's own 400. An empty ladder
    // leaves «Auto», which is the truth: send nothing, use the provider's
    // default. A hand-written `effortValues`, a catalogue entry or llama.cpp's
    // `/props` all answer before this point and keep their rungs.
    (&[], "OpenAI-compatible")
}

#[cfg(test)]
mod openai_compat_tests {
    use super::*;

    /// 2026-12-09: a model nobody describes offered `low|medium|high|max`,
    /// invented by the generic OpenAI-compatible row. The picker painted
    /// «Bajo/Medio/Alto» for a model no catalogue entry, no `/props` and no
    /// hand-written ladder said anything about, and choosing one sent a rung
    /// the model may reject. With nothing said, «Auto» — send nothing, use the
    /// provider's own default — is the only honest answer.
    ///
    /// The hand-written ladder, the catalogue and the endpoint still answer
    /// above this point, which is why this is about the LAST branch only.
    #[test]
    fn a_model_nobody_describes_gets_no_invented_tiers() {
        // The family rows below are name-based statements about the model, so
        // they stay; a provider-wide default is not about the model at all.
        for (provider, model) in [
            ("opencode-go", "glm-5.2"),
            // OpenRouter hosts everything under one id, so its catch-all row
            // was the widest guess of all: Ember, described only as
            // `supported_parameters: [..., reasoning_effort]`, showed
            // Bajo/Medio/Alto (08-12).
            ("openrouter", "meta/muse-ember-1.1:free"),
        ] {
            let (levels, family) = valid_efforts_for_provider(provider, model);
            assert!(
                levels.is_empty(),
                "{provider}/{model}: nobody describes its rungs, so none are invented: {levels:?}"
            );
            // The family is still named: it is what the surface says instead of
            // a ladder, not a reason to make one up.
            assert!(!family.is_empty());
        }
    }

    /// 2026-12-03: the ChatGPT subscription's `gpt-6.2-sol` was offered
    /// `low|medium|high|max` — the generic OpenAI-compatible ladder — because
    /// the catalogue this build carries predates it and the family test only
    /// knew `gpt-5`. It takes the 5.6+ ladder, `max` included.
    #[test]
    fn a_gpt6_model_gets_the_openai_ladder_not_the_generic_one() {
        assert_eq!(
            valid_efforts_for_provider("chatgpt", "gpt-6.2-sol").0,
            &["none", "low", "medium", "high", "xhigh", "max"]
        );
        // The older shape is untouched.
        assert_eq!(
            valid_efforts_for_provider("chatgpt", "gpt-6.1-sol").0,
            &["none", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            valid_efforts_for_provider("openai", "gpt-5.2").0,
            &["none", "low", "medium", "high", "xhigh"]
        );
    }

    /// HOME and the explicit-catalog env vars are process-global. A test that
    /// redirects them must not overlap with one that inspects the catalog
    /// cache's identity, or the cache legitimately sees a different set of
    /// source files mid-test. The lock is shared with the rest of the crate
    /// (see `env::test_env`), because they redirect the same variable.
    fn lock_catalog_env() -> std::sync::MutexGuard<'static, ()> {
        crate::env::test_env::home_lock()
    }

    /// Measured 2026-10-08 with `strace` on a quiet TUI: the header asked for
    /// the model name, and every answer re-read and re-parsed ~8 MB of model
    /// catalog (the baked snapshot plus `~/.blazer/models.json`), 26 times in
    /// 35 seconds. That was most of a 50-250 ms frame. The catalog only changes
    /// when one of its files does, so it is kept until then.
    /// A provider models.dev does not list (PrimaLabs) names only some of the
    /// models it serves in `models`; the rest (GLM-5.3-Flash, picked later
    /// from the live list) never had their origin looked up, so their
    /// tool-call flag was unknown and the TUI fell back to the text protocol,
    /// where GLM narrated instead of calling tools (2026-10-05).
    #[test]
    fn a_served_model_missing_from_the_list_still_inherits_its_tool_call_flag() {
        let catalog = load_direct_provider_catalog_shared(None);
        let mut primalabs = DirectProviderCatalogEntry {
            id: "primalabs-test".into(),
            base_url: "https://api.primalabs.ai/v1".into(),
            models: vec!["primalabs-ai/MiMo-V2.6-Pro".into()],
            ..Default::default()
        };
        crate::models_dev::fill_model_metadata_from_origins(&mut primalabs, &catalog);
        assert_eq!(
            model_tool_call_flag(&primalabs, "primalabs-ai/GLM-5.3-Flash", &catalog),
            Some(true)
        );
        assert_eq!(
            model_tool_call_flag(&primalabs, "primalabs-ai/MiMo-V2.6-Pro", &catalog),
            Some(true)
        );
        assert_eq!(
            model_tool_call_flag(&primalabs, "primalabs-ai/TotallyMadeUpModel-9000", &catalog),
            None
        );
    }

    /// The same loss, one step earlier. Picking a provider in the picker and
    /// typing its key writes an entry to `providers.json` with the id, the base
    /// url and the model — nothing more. That entry REPLACED the models.dev one
    /// for the same id, so every per-model fact models.dev vouches for (the
    /// native tool-call flag among them) vanished, and `zai-glm-5-3-flash` went
    /// out as prose with no `tools` in the request (lote 117: GLM 5.3 Flash by
    /// the Mistral API answered «Voy a obtener el contenido de la página…» and
    /// ended the turn). A file that does not mention a fact is not denying it.
    #[test]
    fn a_providers_file_that_redeclares_a_catalogue_provider_keeps_its_tool_call_flags() {
        let _env = lock_catalog_env();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("blazer-providers.json");
        std::fs::write(
            &file,
            r#"{"providers":[{"id":"mistral","baseUrl":"https://api.mistral.ai/v1",
               "defaultModel":"zai-glm-5-3-flash","models":["zai-glm-5-3-flash"],
               "apiKeyEnv":"MISTRAL_API_KEY"}]}"#,
        )
        .unwrap();

        let catalog = load_direct_provider_catalog_shared(Some(dir.path()));
        assert_eq!(
            direct_connection_tool_mode(
                None,
                Some("mistral"),
                "openai",
                "zai-glm-5-3-flash",
                &catalog
            ),
            ToolMode::Native,
            "models.dev flags zai-glm-5-3-flash for native tool calls; a providers \
             file that only re-declares the endpoint does not deny it"
        );
    }

    #[test]
    fn the_catalog_is_reused_until_one_of_its_files_changes() {
        let _env = lock_catalog_env();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("blazer-providers.json");
        let write = |id: &str| {
            std::fs::write(
                &file,
                format!(r#"{{"providers":[{{"id":"{id}","baseUrl":"http://localhost:1/v1"}}]}}"#),
            )
            .unwrap();
        };
        write("cache-probe-one");

        let first = load_direct_provider_catalog_shared(Some(dir.path()));
        let second = load_direct_provider_catalog_shared(Some(dir.path()));
        assert!(
            Arc::ptr_eq(&first, &second),
            "nothing changed on disk, so the second load must not rebuild"
        );
        assert!(first.iter().any(|e| e.id == "cache-probe-one"));

        // A different length is enough to change the fingerprint even on a
        // filesystem with coarse timestamps.
        write("cache-probe-number-two");
        let third = load_direct_provider_catalog_shared(Some(dir.path()));
        assert!(
            !Arc::ptr_eq(&first, &third),
            "an edited file must be read again"
        );
        assert!(third.iter().any(|e| e.id == "cache-probe-number-two"));
        assert!(!third.iter().any(|e| e.id == "cache-probe-one"));
    }

    #[test]
    fn endpoint_caps_beat_the_static_table() {
        use crate::reasoning::ReasoningCaps;

        // A local model nobody wrote into the table: the table itself says
        // nothing (no invented tiers), so the endpoint's answer is the only one
        // there is — not a generic five-tier ladder a thinking on/off model
        // would ignore.
        let (table_only, _) = valid_efforts_for_provider("local", "ornith-1.0-35b");
        assert!(
            table_only.is_empty(),
            "baseline: the table knows nothing about this model"
        );

        let toggle = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: true,
            effort_ladder: Vec::new(),
        };
        let (efforts, label) = valid_efforts_with_caps("local", "ornith-1.0-35b", &toggle);
        assert_eq!(
            efforts,
            &["none", "on"],
            "no tiers in between, but on AND off — `auto` alone could not turn \
             thinking back on where the container had started with it off"
        );
        assert!(label.contains("on/off"));

        // llama.cpp whose template has no toggle: nothing we send changes anything.
        let no_toggle = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: false,
            supports_preserve_reasoning: false,
            effort_ladder: Vec::new(),
        };
        assert!(valid_efforts_with_caps("local", "whatever", &no_toggle)
            .0
            .is_empty());

        // Not a llama.cpp endpoint: the table still decides.
        let unknown = ReasoningCaps::default();
        assert_eq!(
            valid_efforts_with_caps("openai", "gpt-5.6", &unknown).0,
            valid_efforts_for_provider("openai", "gpt-5.6").0
        );
    }

    /// A template that only flips thinking on and off is a coarser statement
    /// than a catalogue entry naming the model's rungs, and `on` is not one of
    /// them. Inkling in server mode answered «none, on» — the web painted
    /// «Auto, Desactivado, Activado» — while the catalogue lists seven rungs
    /// (lote 66).
    #[test]
    fn the_catalogues_rungs_beat_a_bare_thinking_toggle() {
        use crate::reasoning::ReasoningCaps;

        let toggle = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: false,
            effort_ladder: Vec::new(),
        };

        let (efforts, _label) =
            valid_efforts_with_caps("abliteration-ai", "abliterated-model", &toggle);

        assert_eq!(
            efforts,
            ["none", "minimal", "low", "medium", "high", "xhigh", "max"],
            "the rungs the catalogue lists for this model, not on/off"
        );
    }

    /// The snapshot holds one catalogue entry per provider and the endpoint
    /// looks its own up; both have to answer the same, or the field a surface
    /// reads and the endpoint it fell back to disagree again (lote 66).
    #[test]
    fn the_entry_the_snapshot_holds_answers_like_the_endpoint() {
        use crate::reasoning::ReasoningCaps;

        let caps = ReasoningCaps::default();
        let entry = catalog_entry_for("abliteration-ai");
        assert!(
            entry.is_some(),
            "the baked catalogue knows the provider this test leans on"
        );

        assert_eq!(
            valid_efforts_with_caps_and_entry(
                "abliteration-ai",
                "abliterated-model",
                &caps,
                entry.as_ref(),
            ),
            valid_efforts_with_caps("abliteration-ai", "abliterated-model", &caps),
        );
        // And an entry that is not there answers like no catalogue at all.
        assert_eq!(
            valid_efforts_with_caps_and_entry("nadie", "nada", &caps, None),
            valid_efforts_with_caps("nadie", "nada", &caps),
        );
    }

    /// Qwen4's four rungs are the model's own, not a table's. The day the local
    /// model is Qwen4, `/effort` has to offer exactly what its template takes —
    /// `off`, `low`, `high`, `xhigh`, and no `medium` — with the probe silent
    /// (a `/props` that failed, or an image serving the compatibility template)
    /// and with the endpoint announcing something else.
    #[test]
    fn a_qwen4_model_offers_its_own_four_rungs() {
        use crate::reasoning::ReasoningCaps;

        let silent = ReasoningCaps::default();
        assert_eq!(
            valid_efforts_with_caps_and_entry("local", "qwen4-35b-a3b", &silent, None).0,
            ["none", "low", "high", "xhigh"],
            "off/low/high/xhigh, and no medium"
        );

        // A compatibility template that still announces the old five rungs does
        // not get to widen it: `medium` is a failed request on this family.
        let announced = ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            supports_preserve_reasoning: false,
            effort_ladder: vec!["low".into(), "medium".into(), "high".into()],
        };
        assert_eq!(
            valid_efforts_with_caps("local", "qwen4-35b-a3b", &announced).0,
            ["none", "low", "high", "xhigh"]
        );
    }

    /// The TUI in direct mode asks `effort_ladder_of`, not the endpoint: one
    /// model has to answer the same one ladder whichever question was asked
    /// (lote 66's rule). A model nobody wrote down still answers `None` here.
    #[test]
    fn the_qwen4_ladder_reaches_the_catalogue_reader() {
        let entry = DirectProviderCatalogEntry {
            id: "local".into(),
            ..Default::default()
        };
        assert_eq!(
            effort_ladder_of(&entry, "qwen4-35b-a3b"),
            Some(
                ["none", "low", "high", "xhigh"]
                    .iter()
                    .map(|rung| rung.to_string())
                    .collect::<Vec<_>>()
            )
        );
        assert_eq!(effort_ladder_of(&entry, "inkling-2-mini"), None);
    }

    /// An "off" that does nothing is worse than none: the option was there and
    /// the model kept thinking. No known way, no option.
    #[test]
    fn off_is_offered_only_where_we_know_how_to_do_it() {
        for (provider, model) in [
            ("some-reseller", "GLM-5.3-Flash"),
            ("openrouter", "z-ai/glm-5"),
            ("moonshot", "kimi-k3"),
            ("openai", "gpt-5"),
        ] {
            let (efforts, _) = valid_efforts_for_provider(provider, model);
            assert!(
                !efforts.contains(&"none"),
                "{provider}/{model}: {efforts:?}"
            );
        }
        for (provider, model) in [
            ("deepseek", "deepseek-v4-pro"),
            ("openai", "gpt-5.6"),
            ("anthropic", "claude-opus-5"),
        ] {
            let (efforts, _) = valid_efforts_for_provider(provider, model);
            assert!(efforts.contains(&"none"), "{provider}/{model}: {efforts:?}");
        }
    }

    #[test]
    fn thinking_only_models_offer_no_effort_levels() {
        // MiniMax m2.x always thinks. Advertising "none" invited the user to pick
        // a setting the model cannot honour; an empty set leaves only "Auto".
        for model in ["minimax-m2.5", "minimax-m2.7", "opencode-go/minimax-m3"] {
            let (efforts, label) = valid_efforts_for_provider("opencode-go", model);
            assert!(efforts.is_empty(), "{model} should expose no effort levels");
            assert_eq!(label, "MiniMax");
        }
    }

    #[test]
    fn gpt5_efforts_track_the_minor_version() {
        // 5.1 dropped `minimal` for `none` and tops out at high.
        assert_eq!(
            valid_efforts_for_provider("openai", "gpt-5.1").0,
            &["none", "low", "medium", "high"]
        );
        // 5.2+ gained xhigh — the tier that was invisible before.
        for model in ["gpt-5.2", "gpt-5.6", "openai/gpt-5.4-codex"] {
            assert!(
                valid_efforts_for_provider("openai", model)
                    .0
                    .contains(&"xhigh"),
                "{model} should expose xhigh"
            );
        }
        // GPT-5.6 added a real `max` rung above xhigh. This applies to all
        // family tiers and to provider-qualified model ids.
        for model in [
            "gpt-5.6",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
            "openai/gpt-5.6-sol",
        ] {
            assert_eq!(
                valid_efforts_for_provider("openai", model).0,
                &["none", "low", "medium", "high", "xhigh", "max"],
                "{model} must advertise the complete GPT-5.6 ladder"
            );
        }
        assert_eq!(
            valid_efforts_for_provider("openrouter", "openai/gpt-5.6-luna").0,
            &["none", "low", "medium", "high", "xhigh", "max"],
            "a provider-qualified GPT-5.6 route keeps the model's real ladder"
        );
        // Unversioned gpt-5 keeps `minimal` and never offered xhigh.
        let (plain, _) = valid_efforts_for_provider("openai", "gpt-5");
        assert!(plain.contains(&"minimal") && !plain.contains(&"xhigh"));
        // Not a family member: falls through to the generic set.
        assert_eq!(
            valid_efforts_for_provider("opencode-go", "glm-5.2").1,
            "OpenAI-compatible"
        );
    }

    /// The subscription's GPT-6 models keep the ladder the reference had.
    ///
    /// Audited 03-12 against 223b1dff (22-09, the last tree in which ChatGPT
    /// was used daily): then `gpt-6.2-sol` fell through to the generic row,
    /// which offered `none`, `max` and no `xhigh`. Today it still falls
    /// through, but that row lost `none`, so «do not think» stopped being an
    /// option for the subscription's own models. `gpt-6*` is an OpenAI
    /// reasoning family and this table is the only place it is not read as
    /// one; the rung `xhigh` is missing too, which the model does take.
    #[test]
    fn a_gpt6_subscription_model_keeps_the_ladder_it_had() {
        for model in ["gpt-6.2-sol", "gpt-6.1-terra", "gpt-6-luna", "gpt-6-astra"] {
            let (efforts, label) = valid_efforts_for_provider("chatgpt", model);
            assert!(
                efforts.contains(&"none"),
                "{model} lost `none` (label: {label}): {efforts:?}"
            );
            assert!(
                efforts.contains(&"max"),
                "{model} lost `max` (label: {label}): {efforts:?}"
            );
        }
    }

    #[test]
    fn props_url_drops_the_openai_compat_v1_suffix() {
        // Providers are configured with the `/v1` base, but `/props` is served
        // from the server root. Probing `/v1/props` 404s, which left the caps
        // empty and made reasoning control a no-op on local models.
        for base in ["http://192.0.2.10:11434/v1", "http://192.0.2.10:11434/v1/"] {
            let client = OpenAiCompatClient::new(ProviderConfig {
                base_url: base.into(),
                ..ProviderConfig::default()
            });
            assert_eq!(client.props_url(), "http://192.0.2.10:11434/props");
        }

        // A base that is already the server root keeps working.
        let client = OpenAiCompatClient::new(ProviderConfig {
            base_url: "http://192.0.2.10:11434".into(),
            ..ProviderConfig::default()
        });
        assert_eq!(client.props_url(), "http://192.0.2.10:11434/props");
    }

    #[test]
    fn deepseek_v4_gets_default_reasoning_effort() {
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("opencode-go/deepseek-v4-pro".into()),
            ..ProviderConfig::default()
        });

        assert_eq!(
            client.reasoning_effort_for_model("opencode-go/deepseek-v4-pro"),
            Some("high".into())
        );
    }

    #[test]
    fn explicit_reasoning_effort_wins() {
        let client = OpenAiCompatClient::new(ProviderConfig {
            reasoning_effort: Some("max".into()),
            ..ProviderConfig::default()
        });

        assert_eq!(
            client.reasoning_effort_for_model("opencode-go/deepseek-v4-flash"),
            Some("max".into())
        );
    }

    #[test]
    fn explicit_none_reasoning_effort_is_preserved() {
        let client = OpenAiCompatClient::new(ProviderConfig {
            reasoning_effort: Some("none".into()),
            ..ProviderConfig::default()
        });

        assert_eq!(
            client.reasoning_effort_for_model("opencode-go/deepseek-v4-flash"),
            Some("none".into())
        );
    }

    #[test]
    fn server_relay_base_url_adds_v1_once() {
        assert_eq!(
            server_relay_base_url("http://server:8181").unwrap(),
            "http://server:8181/v1"
        );
        assert_eq!(
            server_relay_base_url("http://server:8181/v1").unwrap(),
            "http://server:8181/v1"
        );
    }

    /// The `server_url` of a `client.toml` written before the rename points at
    /// the machine's old DNS entry. It is a URL and nothing rewrites it: the
    /// relay dials the address the person's file has, whatever it is called.
    #[test]
    fn a_server_url_naming_the_old_host_still_resolves_to_itself() {
        let host = "server"; // blazer-lint: private-name: the host an older client.toml carries
        assert_eq!(
            server_relay_base_url(&format!("http://{host}:8181")).unwrap(),
            format!("http://{host}:8181/v1")
        );
    }

    #[test]
    fn server_relay_provider_config_is_keyless_openai_compat() {
        let config = server_relay_provider_config("http://server:8181", "qwen3.6-35b").unwrap();

        assert_eq!(config.provider, ProviderKind::OpenAiCompat);
        assert_eq!(config.base_url, "http://server:8181/v1");
        assert_eq!(config.model_name.as_deref(), Some("qwen3.6-35b"));
        assert!(config.api_key.is_none());
        assert!(config.vision_supported);
    }

    /// The relay carries audio and video now (`de70590b`), and the server knows
    /// what the real model takes. A client that drops them first tells the
    /// model "the current model does not accept video" for Ember, which does.
    #[test]
    fn a_relay_client_hands_audio_and_video_to_the_server_to_judge() {
        let config = server_relay_provider_config("http://server:8181", "meta/muse-ember-1.1").unwrap();

        assert!(config.audio_supported, "audio must reach the relay");
        assert!(config.video_supported, "video must reach the relay");
    }

    #[test]
    fn chat_input_default_generation_is_none() {
        let input = ChatInput::default();
        assert!(input.temperature.is_none());
        assert!(input.top_p.is_none());
    }

    /// `load_direct_provider_catalog_shared` is what the TUI (direct mode)
    /// reads its per-model data from. A user-configured PrimaLabs connection
    /// has none of its own — models.dev has neither the "primalabs" id nor its
    /// base_url — but the fill pass wired into this function must resolve
    /// its models against their real origin elsewhere in the merged
    /// catalog, the same way the server does.
    #[test]
    fn load_direct_provider_catalog_fills_primalabs_models_from_their_origins() {
        // The refreshed models.dev cache lives in `$HOME/.blazer/models.json`,
        // and the catalogue reads it too. Once that cache lists a `primalabs`
        // provider of its own, the id counts as models.dev-described and the
        // origin fill this test checks is skipped, so the answer depended on
        // whose machine ran it. A home of its own leaves only the baked
        // snapshot (which carries the xiaomi origin) and this providers file.
        // Same lock and guard as the other tests that redirect HOME.
        let _home_lock = crate::env::test_env::home_lock();
        let dir = crate::machine_guard::unique_temp_dir("blazer-catalog-test-primalabs");
        let _home = crate::env::test_env::HomeGuard::with_home(&dir);
        let blazer_dir = dir.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::write(
            blazer_dir.join("providers.json"),
            r#"{"providers": [{
                "id": "primalabs",
                "baseUrl": "https://api.primalabs.ai/v1",
                "models": ["primalabs-ai/MiMo-V2.6-Pro-RL", "primalabs-ai/DeepSeek-V4-Flash-0731"]
            }]}"#,
        )
        .unwrap();

        let catalog = load_direct_provider_catalog_shared(Some(&dir));
        let primalabs = catalog
            .iter()
            .find(|e| e.id == "primalabs")
            .expect("primalabs entry present");

        let mimo_context = primalabs
            .model_context_sizes
            .get("primalabs-ai/MiMo-V2.6-Pro-RL")
            .copied();
        assert!(
            mimo_context.is_some_and(|c| c >= 1_000_000),
            "MiMo should resolve to its real ~1M context, got {mimo_context:?}"
        );

        assert_eq!(
            primalabs
                .model_vision_support
                .get("primalabs-ai/DeepSeek-V4-Flash-0731"),
            Some(&false),
            "DeepSeek V4 Flash must end up WITHOUT vision, even though nothing \
             in this hand-written providers.json said so"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The agents form and the per-task model modal offered the whole
    /// models.dev catalogue (morph included), though only the providers on
    /// this machine can be dialled. The source marker they filtered on was
    /// wrong — models.dev marks itself "cloud" — so the question has to be
    /// answered from the providers files and the keys.
    #[test]
    fn only_providers_declared_on_this_machine_are_configured() {
        let _env = lock_catalog_env();
        let dir = crate::machine_guard::unique_temp_dir("blazer-configured-providers");
        let blazer_dir = dir.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::write(
            blazer_dir.join("providers.json"),
            r#"{"providers": [{
                "id": "opencode-go",
                "baseUrl": "https://opencode.example/v1",
                "defaultModel": "deepseek-v4.1-flash",
                "models": ["deepseek-v4.1-flash"]
            }]}"#,
        )
        .unwrap();

        // A temporary HOME, so the real ~/.blazer/providers.json (this
        // developer's own providers) does not answer the question for the
        // test. Restored even if an assertion below fails.
        struct HomeGuard(Option<std::ffi::OsString>);
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("HOME", home),
                    None => std::env::remove_var("HOME"),
                }
            }
        }
        let previous_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &dir);
        let _guard = HomeGuard(previous_home);

        let configured = load_configured_provider_catalog(Some(&dir));
        let ids: Vec<&str> = configured.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["opencode-go"],
            "only the provider this machine declared has an endpoint to call"
        );
        assert!(
            !ids.iter().any(|id| *id == "morph"),
            "morph exists in models.dev, not on this machine"
        );
        // The entry is the real merged one, models included.
        let entry = configured
            .iter()
            .find(|entry| entry.id == "opencode-go")
            .unwrap();
        assert_eq!(entry.models, vec!["deepseek-v4.1-flash".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The "add provider" form listed the id someone had typed (`mistral-1`)
    /// as a second template next to the real models.dev `Mistral`, because the
    /// endpoint it reads served the merged catalog. Resolving a configured
    /// provider by id still needs the merge; offering it as a *template* does
    /// not — the provider already has its row in "Mis providers".
    #[test]
    fn the_template_catalog_does_not_offer_the_users_own_ids() {
        let _env = lock_catalog_env();
        let dir = crate::machine_guard::unique_temp_dir("blazer-catalog-templates");
        let blazer_dir = dir.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::write(
            blazer_dir.join("providers.json"),
            r#"{"providers": [{
                "id": "mistral-1",
                "label": "Mistral-1",
                "baseUrl": "https://api.mistral.ai/v1",
                "defaultModel": "mistral-large-latest"
            }]}"#,
        )
        .unwrap();

        // A temporary HOME, so the real ~/.blazer/providers.json (this
        // developer's own providers) does not answer the question for the
        // test. Restored even if an assertion below fails.
        struct HomeGuard(Option<std::ffi::OsString>);
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("HOME", home),
                    None => std::env::remove_var("HOME"),
                }
            }
        }
        let previous_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &dir);
        let _guard = HomeGuard(previous_home);

        let templates = load_provider_catalog_templates(Some(&dir));
        let ids: Vec<&str> = templates.iter().map(|entry| entry.id.as_str()).collect();
        assert!(
            !ids.contains(&"mistral-1"),
            "a provider the user already configured is not a template: {ids:?}"
        );
        // The real template survives: what goes is the user's own id, not
        // models.dev's entry.
        assert!(
            ids.contains(&"mistral"),
            "models.dev's Mistral is still a template: {ids:?}"
        );

        // The merged catalog keeps the user's entry, because resolving a
        // configured provider by id goes through it.
        let merged = load_direct_provider_catalog_shared(Some(&dir));
        assert!(
            merged.iter().any(|entry| entry.id == "mistral-1"),
            "the merged catalog still resolves the provider the user configured"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression: the origin fallback originally ran over EVERY entry in the
    /// merged catalog, not just the ones models.dev doesn't know — so a
    /// single call did an O(total_models²) scan (~7,600 models against
    /// themselves) for the ~200 models.dev entries that never needed it.
    /// That turned a normal catalog load into a multi-minute stall
    /// indistinguishable from a hang (it was mistaken for exactly that while
    /// debugging this feature). Bounded generously so this fails fast, long
    /// before anything downstream would time out.
    #[test]
    fn the_catalog_load_is_fast_even_with_the_full_baked_snapshot() {
        let start = std::time::Instant::now();
        let _ = load_direct_provider_catalog_shared(None);
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "the catalog load took {elapsed:?} — the origin fallback is \
             probably running over models.dev's own entries again, not just the \
             uncatalogued ones"
        );
    }

    #[test]
    fn local_providers_present_in_catalog() {
        let cat = load_direct_provider_catalog_shared(None);
        assert!(cat
            .iter()
            .any(|e| e.id == "ollama" && e.base_url == "http://localhost:11434/v1"));
        assert!(cat
            .iter()
            .any(|e| e.id == "lmstudio" && e.base_url.contains("1234")));
    }

    // Bug: each SSE network chunk was decoded independently with from_utf8_lossy,
    // so a multi-byte char split across a chunk boundary became `�`. These verify
    // the carry-buffer reassembly.
    #[test]
    fn utf8_streaming_reassembles_multibyte_split_across_chunks() {
        // Every multi-byte char fed ONE byte at a time — the most adversarial
        // chunking — must reassemble losslessly, with no U+FFFD.
        let original = "café ☕ ñoño ¿qué tal? 🚀🔥 端末 fin";
        let mut carry = Vec::new();
        let mut out = String::new();
        for b in original.as_bytes() {
            push_utf8_streaming(&mut carry, &[*b], &mut out);
        }
        assert_eq!(out, original);
        assert!(carry.is_empty(), "carry should be drained: {carry:?}");
        assert!(!out.contains('\u{FFFD}'), "no replacement chars: {out}");
    }

    #[test]
    fn utf8_streaming_split_mid_char_matches_whole() {
        // Splitting mid-'é' must yield the same text as decoding the whole input.
        let original = "áéíóú 🌙 español";
        let bytes = original.as_bytes();
        let mut carry = Vec::new();
        let mut out = String::new();
        push_utf8_streaming(&mut carry, &bytes[..3], &mut out); // 'á' + first byte of 'é'
        push_utf8_streaming(&mut carry, &bytes[3..], &mut out);
        assert_eq!(out, original);
        assert!(carry.is_empty());
    }

    #[test]
    fn utf8_streaming_invalid_byte_does_not_stall() {
        // A genuinely invalid byte is replaced and skipped, not retained forever
        // in the carry (which would swallow the rest of the stream).
        let mut carry = Vec::new();
        let mut out = String::new();
        push_utf8_streaming(&mut carry, b"ok", &mut out);
        push_utf8_streaming(&mut carry, &[0xFF], &mut out);
        push_utf8_streaming(&mut carry, b"go", &mut out);
        assert!(out.starts_with("ok"), "out: {out}");
        assert!(out.ends_with("go"), "out: {out}");
        assert!(carry.is_empty(), "bad byte must not be retained: {carry:?}");
    }
}

// =============================================================================
// AnthropicCompatClient — /v1/messages via reqwest (SSE)
// Supports: Anthropic, MiniMax (/anthropic), Ollama, LM Studio (anthropic mode), …
//
// Auth: sends both `x-api-key` and `Authorization: Bearer` so it works with
// providers that expect either form (Anthropic uses x-api-key; MiniMax uses Bearer).
// =============================================================================

pub struct AnthropicCompatClient {
    config: ProviderConfig,
    http: Client,
}

// ── SSE response types ────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct AnthropicSseEvent {
    #[serde(rename = "type")]
    kind: String,
    // content_block_start
    index: Option<u32>,
    content_block: Option<AnthropicContentBlockInfo>,
    // content_block_delta
    delta: Option<AnthropicDelta>,
    // message_delta (usage)
    usage: Option<AnthropicUsageInfo>,
    // message_start → message.usage
    message: Option<AnthropicMessageStart>,
}

#[derive(Deserialize)]
struct AnthropicContentBlockInfo {
    #[serde(rename = "type")]
    kind: String,
    // tool_use blocks carry id + name on content_block_start.
    id: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicDelta {
    // `message_delta` carries a delta with a `stop_reason` and no `type`.
    #[serde(rename = "type", default)]
    kind: String,
    stop_reason: Option<String>,
    text: Option<String>,
    thinking: Option<String>,
    // signature_delta carries the cryptographic signature of a thinking block.
    // It arrives AFTER the thinking text, as its own delta type, so it cannot be
    // read off content_block_start — which is why it used to be dropped.
    signature: Option<String>,
    // input_json_delta carries a fragment of a tool_use input JSON string.
    partial_json: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicUsageInfo {
    output_tokens: Option<u64>,
    #[allow(dead_code)]
    input_tokens: Option<u64>,
    /// Prefix served from cache. Billed at roughly a tenth of a fresh read, and
    /// reported separately from `input_tokens` — so without reading it there is
    /// no way to tell a working cache from a silently broken one.
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    /// Prefix written into the cache this request. Costs more than a fresh read
    /// (1.25x for the 5-minute TTL), which is what makes a cache that never gets
    /// read a net loss rather than merely useless.
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct AnthropicMessageStart {
    usage: Option<AnthropicUsageInfo>,
}

// ── Request body types ────────────────────────────────────────────────────────

#[derive(Serialize)]
struct AnthropicRequest<'a> {
    model: &'a str,
    /// Declared output cap only — when nothing declares one the key is
    /// omitted entirely (no artificial floor; the API applies its own).
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<&'a str>,
    messages: Vec<AnthropicMessage<'a>>,
    /// Omitted, not defaulted, when nothing (request, model, provider, family
    /// table) declared one — see `blazer_common::llm::resolve_sampling`.
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    /// The two truncation filters this API does accept, when the model's own
    /// block (or any layer above it) names them. Omitted rather than defaulted,
    /// same rule as `temperature`.
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u32>,
    stream: bool,
}

#[derive(Serialize)]
struct AnthropicMessage<'a> {
    role: &'a str,
    /// Bare string for plain turns (unchanged request shape); a content-block
    /// array for native tool turns (`tool_use` / `tool_result`).
    content: serde_json::Value,
}

/// Build the Anthropic `content` value for one outgoing message. Plain turns
/// keep the bare string form; native tool turns become content-block arrays:
/// assistant tool calls → `tool_use` blocks, tool results → `tool_result`.
/// The signed thinking blocks to replay at the head of an assistant turn, if
/// this message carries any.
///
/// Only `Signed` traces belong on the Anthropic wire — an `Encrypted` or
/// `Plain` trace came from another wire format, and emitting it here would
/// produce a block Anthropic cannot verify. Blocks go out **verbatim**: the
/// signature is cryptographic, so re-encoding the text is itself a 400.
///
/// `emit_signed` is the `preserve_reasoning` toggle — with ONE hard exception
/// folded in at the call site: on Anthropic with native tools, off is not an
/// option, because the API refuses an assistant turn that lacks the blocks.
fn anthropic_thinking_blocks(msg: &ChatMessage, emit_signed: bool) -> Vec<serde_json::Value> {
    if !emit_signed {
        return Vec::new();
    }
    let Some(ReasoningTrace::Signed { blocks }) = msg.reasoning_trace.as_ref() else {
        return Vec::new();
    };
    blocks
        .iter()
        .map(|block| match block.redacted_data.as_ref() {
            // Anthropic withheld the chain; only the opaque payload comes back,
            // under a different block type and a different key.
            Some(data) => serde_json::json!({
                "type": "redacted_thinking",
                "data": data,
            }),
            None => serde_json::json!({
                "type": "thinking",
                "thinking": block.thinking,
                "signature": block.signature,
            }),
        })
        .collect()
}

fn anthropic_message_content(
    msg: &ChatMessage,
    emit_signed: bool,
    vision_supported: bool,
) -> serde_json::Value {
    if msg.role == "tool" {
        return serde_json::json!([{
            "type": "tool_result",
            "tool_use_id": msg.tool_call_id.clone().unwrap_or_default(),
            "content": msg.content,
        }]);
    }
    // Thinking blocks lead the turn — Anthropic rejects an assistant message
    // that starts with anything else once extended thinking is on.
    let thinking = anthropic_thinking_blocks(msg, emit_signed);
    if let Some(calls) = msg.tool_calls.as_ref().filter(|c| !c.is_empty()) {
        let mut blocks = thinking;
        if !msg.content.is_empty() {
            blocks.push(serde_json::json!({ "type": "text", "text": msg.content }));
        }
        for call in calls {
            blocks.push(serde_json::json!({
                "type": "tool_use",
                "id": call.id,
                "name": call.name,
                "input": call.arguments,
            }));
        }
        return serde_json::Value::Array(blocks);
    }
    // A signed turn has to use the block form even with no tool calls, because
    // the thinking block cannot be expressed as a bare string. Without a trace
    // the bare string stays — which is what every text-protocol user sends
    // today, unchanged.
    if !thinking.is_empty() {
        let mut blocks = thinking;
        if !msg.content.is_empty() {
            blocks.push(serde_json::json!({ "type": "text", "text": msg.content }));
        }
        return serde_json::Value::Array(blocks);
    }
    // Images turn the content into a block array too — text first, then one
    // "image" block per attachment (or a text note when the attachment is
    // audio/video, vision is off, or the file could not be read). A plain
    // turn with no images at all keeps the bare string above, unchanged.
    if !msg.images.is_empty() {
        let mut blocks = vec![serde_json::json!({ "type": "text", "text": msg.content })];
        blocks.extend(
            msg.images
                .iter()
                .map(|img| anthropic_image_block(img, vision_supported)),
        );
        return serde_json::Value::Array(blocks);
    }
    serde_json::Value::String(msg.content.clone())
}

/// One image attachment as an Anthropic content block: an `"image"` block with
/// inline base64 data, or a text note when it cannot be sent — the attachment
/// is audio/video (this path has no media block at all, unlike Chat
/// Completions), vision is off, or the file could not be read. Never a panic.
fn anthropic_image_block(img: &ImageAttachment, vision_supported: bool) -> serde_json::Value {
    if let Some(kind) = MediaKind::of(&img.mime_type) {
        return serde_json::json!({ "type": "text", "text": media_unsupported_note(&img.path, kind) });
    }
    if !vision_supported {
        return serde_json::json!({ "type": "text", "text": vision_unsupported_note(img) });
    }
    match image_base64(img) {
        Ok((media_type, data)) => serde_json::json!({
            "type": "image",
            "source": { "type": "base64", "media_type": media_type, "data": data },
        }),
        Err(note) => serde_json::json!({ "type": "text", "text": note }),
    }
}

// ── Implementation ────────────────────────────────────────────────────────────

impl AnthropicCompatClient {
    pub fn new(config: ProviderConfig) -> Self {
        Self {
            config,
            http: build_llm_http_client(),
        }
    }

    fn messages_url(&self) -> String {
        let base = self.config.base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{}/messages", base)
        } else {
            format!("{}/v1/messages", base)
        }
    }

    fn model(&self) -> String {
        self.config
            .model_name
            .clone()
            .unwrap_or_else(|| "claude-sonnet-4-5".into())
    }
}

impl LlmProvider for AnthropicCompatClient {
    fn stream_limits(&self) -> Option<crate::stream_guard::StreamLimits> {
        Some(self.config.stream_limits)
    }

    fn variant_id(&self) -> Option<&str> {
        self.config.variant.as_ref().map(|variant| variant.id.as_str())
    }

    fn health(&self) -> Pin<Box<dyn Future<Output = Result<LlmHealth>> + Send + '_>> {
        Box::pin(async move {
            Ok(LlmHealth {
                status: "ok".into(),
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

        let url = self.messages_url();
        let model = self.model();
        input.apply_image_request_limits();
        let max_tokens = input.max_tokens.or(self.config.max_tokens);
        let api_key = self.config.api_key.clone().unwrap_or_default();
        let http = self.http.clone();
        // Raw passthrough layers (see merge_extra_body).
        let input_extra_body = input.extra_body.clone();
        let config_extra_body = self.config.extra_body.clone();
        // What this MODEL's own variant adds (a LoRA, say). Merged before the
        // raw layers: per model is more specific than per provider, and the
        // guarded merge keeps Blazer's own keys out of both.
        let variant_body = self.config.variant.as_ref().and_then(|v| v.body.clone());
        // The variant's system text, resolved against this request's prompt
        // before the spawn: appended at the end, behind a blank line, and
        // only here (see `variants::prompt_for_binding`). `None` leaves the
        // prompt exactly as it was; an empty prompt still gets a `system`.
        let variant_system = crate::variants::prompt_for_binding(
            self.config.variant.as_ref(),
            &input.system,
        );
        let extra_headers = self.config.extra_headers.clone();
        let stream_limits = self.config.stream_limits;
        // See opencode_session_header — per-request, never off the shared config.
        let session_id = input.session_id.clone();
        // Per-turn wins over the model-wide setting (see ChatInput).
        let reasoning_effort = input
            .reasoning_effort
            .clone()
            .filter(|effort| !effort.trim().is_empty())
            .or_else(|| self.config.reasoning_effort.clone());
        // The same chain the Chat Completions path runs (see
        // `ProviderConfig::turn_sampling`), then what this API will take.
        // Extended thinking is the exception on this endpoint: it pins
        // temperature to 1 and does not read `top_p`/`top_k`, so a request that
        // thinks carries no sampling at all — sending one is a 400, not a
        // preference.
        let thinking = !matches!(
            reasoning_effort.as_deref().map(str::trim),
            Some("none") | Some("off")
        );
        let support = if thinking {
            crate::sampling::SamplingSupport::NONE
        } else {
            crate::sampling::sampling_support(&self.config, &model)
        };
        let sampling = crate::sampling::enforce_support(
            self.config.turn_sampling(&model, &input, thinking),
            support,
            &self.config.base_url,
        );
        let temperature = sampling.temperature;
        let top_p = sampling.top_p;
        let top_k = sampling.top_k;
        // The round-trip toggle, with its one hard exception: on Anthropic
        // with native tools, `preserve_reasoning` is NOT a toggle, because
        // "off" means the API refuses the turn — every assistant message must
        // begin with its thinking blocks when extended thinking is on. There
        // is no cost saving in a mode that refuses to run.
        let native_tools = input.tools.as_ref().is_some_and(|tools| !tools.is_empty());
        let emit_signed = self.config.preserve_reasoning || native_tools;
        // Same vision gate the Chat Completions path applies — a model without
        // it still gets a text note instead of an image block it would 400 on.
        let vision_supported = self.config.vision_supported;
        if !self.config.preserve_reasoning
            && native_tools
            && input
                .messages
                .iter()
                .any(|m| matches!(m.reasoning_trace, Some(ReasoningTrace::Signed { .. })))
        {
            warn!(
                "preserve_reasoning is off, but this is an Anthropic native-tools \
                 request: the signed thinking blocks are sent anyway, because \
                 omitting them is an HTTP 400, not a cost saving"
            );
        }

        tokio::spawn(async move {
            let start = Instant::now();

            // The variant's system text rides the `system` field like any
            // other: appended here, at build time, so the text, the cache
            // control and the tools below all see the final prompt. An empty
            // prompt with a variant text still gets a `system` — the text
            // alone.
            let system_text = variant_system.unwrap_or_else(|| input.system.clone());
            let system = if system_text.trim().is_empty() {
                None
            } else {
                Some(system_text.as_str())
            };

            let messages: Vec<AnthropicMessage> = input
                .messages
                .iter()
                .map(|m| AnthropicMessage {
                    // Anthropic has no "tool" role: tool results travel as a
                    // user message carrying tool_result content blocks.
                    role: if m.role == "tool" { "user" } else { &m.role },
                    content: anthropic_message_content(m, emit_signed, vision_supported),
                })
                .collect();

            let typed = AnthropicRequest {
                model: &model,
                max_tokens,
                system,
                messages,
                temperature,
                top_p,
                top_k,
                stream: true,
            };
            let mut body = match serde_json::to_value(&typed) {
                Ok(v) => v,
                Err(e) => {
                    let _ = tx
                        .send(StreamEvent::Error {
                            message: format!("request serialization error: {e}"),
                        })
                        .await;
                    return;
                }
            };
            crate::reasoning::apply_reasoning(
                &mut body,
                crate::reasoning::ReasoningStyle::Anthropic,
                reasoning_effort.as_deref(),
                &crate::reasoning::ReasoningCaps::default(),
                max_tokens,
            );
            if let Some(tools) = input.tools.as_ref().filter(|tools| !tools.is_empty()) {
                body["tools"] = serde_json::json!(tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "name": tool.name,
                            "description": tool.description,
                            "input_schema": tool.parameters,
                        })
                    })
                    .collect::<Vec<_>>());
            }
            crate::reasoning::apply_anthropic_cache_control(&mut body);
            // The model's own variant, then raw passthrough LAST (see the
            // OpenAI client for the rules).
            merge_extra_body(&mut body, variant_body.as_ref());
            merge_extra_body(&mut body, input_extra_body.as_ref());
            merge_extra_body(&mut body, config_extra_body.as_ref());

            let res: Result<(), String> = async {
                let mut req = http
                    .post(&url)
                    .header("anthropic-version", "2023-06-01")
                    .header("content-type", "application/json");

                if !api_key.trim().is_empty() {
                    req = req
                        .header("x-api-key", &api_key)
                        .bearer_auth(&api_key);
                }
                req = apply_extra_headers(req, &extra_headers);
                req = apply_opencode_session_header(
                    req,
                    &url,
                    session_id.as_deref(),
                    &extra_headers,
                );

                // First-byte limit starts with the request (see the OpenAI
                // client); cancellable so a pause need not wait it out.
                let mut clock = crate::stream_guard::StreamClock::start(stream_limits);
                let sent = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        let _ = tx
                            .send(StreamEvent::Done {
                                tokens_predicted: 0,
                                tokens_evaluated: 0,
                                duration_ms: start.elapsed().as_millis() as u64,
                                finish_reason: None,
                            })
                            .await;
                        return Ok(());
                    }
                    sent = tokio::time::timeout_at(clock.deadline(), req.json(&body).send()) => sent,
                };
                let resp = match sent {
                    Ok(sent) => sent.map_err(|e| format!("request error: {e}"))?,
                    Err(_) => return Err(clock.stall_message()),
                };

                if !resp.status().is_success() {
                    let status = resp.status().as_u16();
                    let hint = retry_hint_prefix(resp.headers());
                    let body = resp.text().await.unwrap_or_default();
                    let snippet: String = body.chars().take(300).collect();
                    return Err(format!(
                        "{hint}{}{}",
                        normalize_http_error_impl(status, &snippet),
                        no_key_note(status, &api_key, &extra_headers)
                    ));
                }

                let mut stream = resp.bytes_stream();
                // What the answer amounted to, for the empty-stream diagnosis.
                let mut emitted_text = false;
                let mut thinking_chars: usize = 0;
                let mut redacted_thinking = false;
                let mut stop_reason: Option<String> = None;
                let mut pending_event: Option<String> = None;
                // Buffer to accumulate partial lines across chunks.
                let mut buf = String::new();
                let mut byte_carry: Vec<u8> = Vec::new();
                // Track open content blocks: index → "text" | "thinking"
                let mut block_types: std::collections::HashMap<u32, String> =
                    std::collections::HashMap::new();
                // In-progress native tool_use blocks: index → (id, name, input JSON).
                let mut tool_blocks: std::collections::HashMap<u32, (String, String, String)> =
                    std::collections::HashMap::new();
                // Thinking blocks being accumulated for REPLAY (text + signature),
                // keyed by block index. BTreeMap, not HashMap: Anthropic requires
                // the blocks back in the order it sent them, and a HashMap would
                // reorder them at random.
                let mut thinking_blocks: std::collections::BTreeMap<u32, SignedThinkingBlock> =
                    std::collections::BTreeMap::new();
                let mut tool_calls: Vec<NativeToolCall> = Vec::new();
                let mut tok_out: u64 = 0;
                let mut tok_in: u64 = 0;
                // The split behind `tok_in`. `None` while the provider has
                // said nothing — never a guessed zero.
                let mut tok_cached: Option<u64> = None;
                let mut tok_cache_written: Option<u64> = None;

                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            debug!("anthropic-compat: cancelled");
                            break;
                        }
                        chunk = tokio::time::timeout_at(clock.deadline(), stream.next()) => {
                            let bytes = match chunk {
                                Err(_) => return Err(clock.stall_message()),
                                Ok(Some(Ok(b))) => b,
                                Ok(Some(Err(e))) => return Err(format!("stream chunk error: {e}")),
                                Ok(None) => break,
                            };
                            // Pings, thinking and tool-input fragments all count.
                            clock.touch();

                            push_utf8_streaming(&mut byte_carry, &bytes, &mut buf);

                            // Process all complete lines in the buffer.
                            while let Some(nl) = buf.find('\n') {
                                let line = buf[..nl].trim_end_matches('\r').to_string();
                                buf = buf[nl + 1..].to_string();

                                if !line.starts_with("data:") {
                                    if let Some(name) = line.strip_prefix("event:") {
                                        pending_event = Some(name.trim().to_string());
                                    }
                                    continue;
                                }
                                let event_name = pending_event.take();
                                let data = line["data:".len()..].trim();
                                if data == "[DONE]" {
                                    break;
                                }

                                // `event: error` (Anthropic's overloaded_error
                                // and friends) arrives inside a 200.
                                let announced_error = event_name
                                    .as_deref()
                                    .is_some_and(|n| n.eq_ignore_ascii_case("error"));
                                if announced_error || data.contains("\"error\"") {
                                    match serde_json::from_str::<serde_json::Value>(data) {
                                        Ok(value) => {
                                            if let Some(detail) =
                                                crate::stream_guard::stream_error_in_frame(
                                                    event_name.as_deref(),
                                                    &value,
                                                )
                                            {
                                                return Err(crate::stream_guard::stream_error_message(&detail));
                                            }
                                        }
                                        Err(_) if announced_error => {
                                            return Err(crate::stream_guard::stream_error_message(
                                                &data.chars().take(500).collect::<String>(),
                                            ));
                                        }
                                        Err(_) => {}
                                    }
                                }

                                let event: AnthropicSseEvent = match serde_json::from_str(data) {
                                    Ok(e) => e,
                                    Err(_) => continue,
                                };

                                match event.kind.as_str() {
                                    "message_start" => {
                                        if let Some(msg) = event.message {
                                            if let Some(u) = msg.usage {
                                                // Cached prefix is reported apart
                                                // from input_tokens, so counting
                                                // only the latter understates the
                                                // context by everything the cache
                                                // served — which on a long session
                                                // is most of it.
                                                let cache_read =
                                                    u.cache_read_input_tokens.unwrap_or(0);
                                                let cache_written =
                                                    u.cache_creation_input_tokens.unwrap_or(0);
                                                tok_in = u.input_tokens.unwrap_or(0)
                                                    + cache_read
                                                    + cache_written;
                                                // Keep the split the sum just
                                                // flattened: the totals go on
                                                // `Done`, these ride alongside.
                                                if u.cache_read_input_tokens.is_some()
                                                    || u
                                                        .cache_creation_input_tokens
                                                        .is_some()
                                                {
                                                    tok_cached = u.cache_read_input_tokens;
                                                    tok_cache_written =
                                                        u.cache_creation_input_tokens;
                                                }
                                                if cache_read > 0 || cache_written > 0 {
                                                    debug!(
                                                        cache_read,
                                                        cache_written,
                                                        fresh = u.input_tokens.unwrap_or(0),
                                                        "anthropic prompt cache"
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    "content_block_start" => {
                                        if let (Some(idx), Some(block)) =
                                            (event.index, event.content_block)
                                        {
                                            block_types.insert(idx, block.kind.clone());
                                            if block.kind == "redacted_thinking" {
                                                redacted_thinking = true;
                                            }
                                            if block.kind == "thinking"
                                                || block.kind == "redacted_thinking"
                                            {
                                                thinking_blocks.insert(
                                                    idx,
                                                    SignedThinkingBlock {
                                                        thinking: String::new(),
                                                        signature: String::new(),
                                                        redacted_data: None,
                                                    },
                                                );
                                            }
                                            if block.kind == "thinking" {
                                                let _ = tx
                                                    .send(StreamEvent::Token {
                                                        content: "<think>".into(),
                                                    })
                                                    .await;
                                            } else if block.kind == "tool_use" {
                                                tool_blocks.insert(
                                                    idx,
                                                    (
                                                        block.id.unwrap_or_default(),
                                                        block.name.unwrap_or_default(),
                                                        String::new(),
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                    "content_block_delta" => {
                                        let index = event.index;
                                        if let Some(delta) = event.delta {
                                            match delta.kind.as_str() {
                                                "text_delta" => {
                                                    if let Some(text) = delta.text {
                                                        if !text.is_empty() {
                                                            emitted_text = true;
                                                            let _ = tx
                                                                .send(StreamEvent::Token {
                                                                    content: text,
                                                                })
                                                                .await;
                                                        }
                                                    }
                                                }
                                                "thinking_delta" => {
                                                    if let Some(text) = delta.thinking {
                                                        if !text.is_empty() {
                                                            thinking_chars += text.chars().count();
                                                            // Accumulate for replay as well as
                                                            // render: the block must go back
                                                            // whole, and the rendered stream is
                                                            // interleaved with everything else.
                                                            if let Some(idx) = index {
                                                                if let Some(block) =
                                                                    thinking_blocks.get_mut(&idx)
                                                                {
                                                                    block.thinking.push_str(&text);
                                                                }
                                                            }
                                                            let _ = tx
                                                                .send(StreamEvent::Token {
                                                                    content: text,
                                                                })
                                                                .await;
                                                        }
                                                    }
                                                }
                                                "signature_delta" => {
                                                    // Never rendered — this is the proof the
                                                    // block is Claude's own, and it goes
                                                    // straight to the replay buffer.
                                                    if let (Some(idx), Some(signature)) =
                                                        (index, delta.signature)
                                                    {
                                                        if let Some(block) =
                                                            thinking_blocks.get_mut(&idx)
                                                        {
                                                            block.signature.push_str(&signature);
                                                        }
                                                    }
                                                }
                                                "input_json_delta" => {
                                                    // Fragment of a tool_use input JSON string.
                                                    if let (Some(idx), Some(fragment)) =
                                                        (index, delta.partial_json)
                                                    {
                                                        if let Some((_, _, json)) =
                                                            tool_blocks.get_mut(&idx)
                                                        {
                                                            json.push_str(&fragment);
                                                        }
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    "content_block_stop" => {
                                        if let Some(idx) = event.index {
                                            if block_types.get(&idx).map(|t| t == "thinking").unwrap_or(false) {
                                                let _ = tx
                                                    .send(StreamEvent::Token {
                                                        content: "</think>".into(),
                                                    })
                                                    .await;
                                            }
                                            // A closed tool_use block becomes a native tool call.
                                            if let Some((id, name, json)) = tool_blocks.remove(&idx)
                                            {
                                                tool_calls.push(NativeToolCall {
                                                    id,
                                                    arguments: parse_tool_arguments(&json, &name),
                                                    name,
                                                });
                                            }
                                            block_types.remove(&idx);
                                        }
                                    }
                                    "message_delta" => {
                                        if let Some(u) = event.usage {
                                            tok_out = u.output_tokens.unwrap_or(0);
                                        }
                                        if let Some(reason) =
                                            event.delta.and_then(|d| d.stop_reason)
                                        {
                                            stop_reason = Some(reason);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }

                // No text and no tool call: say why instead of returning an
                // empty answer.
                if !cancel.is_cancelled() && !emitted_text && tool_calls.is_empty() {
                    let empty = crate::stream_guard::EmptyStream {
                        reasoning_chars: thinking_chars,
                        reasoning_hidden: redacted_thinking,
                        finish_reason: stop_reason.as_deref(),
                        detail: None,
                    };
                    if crate::stream_guard::is_empty_stream_failure(&empty) {
                        return Err(crate::stream_guard::diagnose_empty_stream(&empty));
                    }
                }

                let dur = start.elapsed().as_millis() as u64;
                // Only blocks that actually carry a signature are replayable, and
                // an unsigned one would be rejected — so a stream that produced
                // thinking text without a signature emits nothing here rather
                // than something Anthropic will refuse.
                let signed: Vec<SignedThinkingBlock> = thinking_blocks
                    .into_values()
                    .filter(|block| !block.signature.is_empty())
                    .collect();
                if !signed.is_empty() {
                    let _ = tx
                        .send(StreamEvent::Reasoning(ReasoningTrace::Signed {
                            blocks: signed,
                        }))
                        .await;
                }
                if !tool_calls.is_empty() {
                    // Native tool calls are emitted right before `Done`.
                    let _ = tx.send(StreamEvent::ToolCalls(tool_calls)).await;
                }
                if tok_cached.is_some() || tok_cache_written.is_some() {
                    let _ = tx
                        .send(StreamEvent::CacheUsage {
                            read: tok_cached,
                            written: tok_cache_written,
                        })
                        .await;
                }
                let _ = tx
                    .send(StreamEvent::Done {
                        tokens_predicted: tok_out as usize,
                        tokens_evaluated: tok_in as usize,
                        duration_ms: dur,
                        finish_reason: None,
                    })
                    .await;
                Ok(())
            }
            .await;

            if let Err(msg) = res {
                warn!("AnthropicCompat error: {}", msg);
                let _ = tx.send(StreamEvent::Error { message: msg }).await;
            }
        });

        rx
    }
}

// =============================================================================
// Native tool-calling tests: mode resolution, wire shapes, and SSE assembly
// driven end-to-end through a one-shot local HTTP server.
// =============================================================================

#[cfg(test)]
mod native_tool_tests {
    /// The two tags the client brackets a trace with, built from pieces so no
    /// writer, formatter or diff can quietly eat the literal pair.
    const THINK_OPEN: &str = concat!("<", "think", ">");
    const THINK_CLOSE: &str = concat!("<", "/think", ">");
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // ── Test HTTP server ─────────────────────────────────────────────────────

    /// Spin up a one-shot HTTP server that answers any probe (the OpenAI client
    /// issues a GET /props before streaming) with a 404 and the first POST it
    /// receives with the given SSE fixture. Returns the base URL and a handle
    /// resolving to the captured POST body.
    async fn spawn_sse_server(sse: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let (base_url, full) = spawn_sse_server_full(sse).await;
        let handle = tokio::spawn(async move { full.await.expect("server task panicked").1 });
        (base_url, handle)
    }

    /// The `/props` of a Qwen4 image: an effort ladder and no reasoning-preserve
    /// advertisement, which is what the MI50 will answer on the day of the switch.
    const QWEN4_PROPS: &str = r#"{"chat_template": "{{ messages }}", "chat_template_caps": {"supports_preserve_reasoning": false, "supports_reasoning_effort": true, "reasoning_effort_levels": ["low", "high", "xhigh"], "reasoning_effort_rejected": []}}"#;

    /// A llama.cpp-shaped endpoint: `/props` answers, so the client picks the
    /// local reasoning style instead of the OpenAI one, and the POST is
    /// captured as usual. Without an answer the probe 404s and every request
    /// takes the `OpenAi` arm — which is why this exists.
    async fn spawn_sse_server_with_props(
        sse: &'static str,
        props: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut captured = String::new();
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let (head, body) = read_http_request(&mut socket).await;
                if head.starts_with("POST") {
                    captured = body;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{sse}"
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                    let _ = socket.shutdown().await;
                    break;
                }
                if head.contains("/props") {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{props}",
                        props.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                    let _ = socket.shutdown().await;
                    continue;
                }
                socket
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                let _ = socket.shutdown().await;
            }
            captured
        });
        (format!("http://{addr}"), handle)
    }

    /// Same as `spawn_sse_server` but the handle resolves to (head, body), so
    /// tests can also assert on the request headers.
    async fn spawn_sse_server_full(
        sse: &'static str,
    ) -> (String, tokio::task::JoinHandle<(String, String)>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut captured = (String::new(), String::new());
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let (head, body) = read_http_request(&mut socket).await;
                if head.starts_with("POST") {
                    captured = (head, body);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{sse}"
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                    let _ = socket.shutdown().await;
                    break;
                }
                socket
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                let _ = socket.shutdown().await;
            }
            captured
        });
        (format!("http://{addr}"), handle)
    }

    /// Read one HTTP request: returns (head, body) — head covers everything up
    /// to the blank line, body is Content-Length bytes after it.
    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> (String, String) {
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
        let content_length: usize = head
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse().ok())
            })
            .unwrap_or(0);
        while buf.len() < head_end + content_length {
            match socket.read(&mut chunk).await {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        let body_end = (head_end + content_length).min(buf.len());
        let body = String::from_utf8_lossy(&buf[head_end..body_end]).to_string();
        (head, body)
    }

    /// Drain the event channel until the terminal Done/Error event.
    /// The stream's events without the `ToolCallDelta` fragments, which every
    /// test but the one about fragments does not care about.
    async fn collect_events(rx: mpsc::Receiver<StreamEvent>) -> Vec<StreamEvent> {
        collect_all_events(rx)
            .await
            .into_iter()
            .filter(|e| !matches!(e, StreamEvent::ToolCallDelta { .. }))
            .collect()
    }

    async fn collect_all_events(mut rx: mpsc::Receiver<StreamEvent>) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        loop {
            let event = match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(_) => panic!("timed out waiting for stream event"),
            };
            let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    }

    async fn captured_body(server: tokio::task::JoinHandle<String>) -> serde_json::Value {
        let raw = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("server timed out")
            .expect("server task panicked");
        serde_json::from_str(&raw).expect("request body is valid JSON")
    }

    fn test_config(base_url: String) -> ProviderConfig {
        ProviderConfig {
            base_url,
            model_name: Some("test-model".into()),
            ..ProviderConfig::default()
        }
    }

    fn sample_tools() -> Vec<NativeToolDef> {
        vec![
            NativeToolDef {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }),
            },
            NativeToolDef {
                name: "bash".into(),
                description: "Run a command".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": { "command": { "type": "string" } },
                    "required": ["command"]
                }),
            },
        ]
    }

    // ── ToolMode / resolve_tool_mode ─────────────────────────────────────────

    fn catalog_with_tool_modes(modes: &[(&str, ToolMode)]) -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: "provider".into(),
            base_url: "http://localhost".into(),
            model_tool_modes: modes
                .iter()
                .map(|(model, mode)| (model.to_string(), *mode))
                .collect(),
            ..Default::default()
        }
    }

    // ── direct_connection_tool_mode: one rule for the TUI and the headless host ──

    #[test]
    fn a_direct_model_the_catalogue_flags_for_tool_calls_runs_native() {
        // The headless host (encargo 39) built its agent without a tool mode,
        // fell back to the text protocol, and DeepSeek answered with its own
        // DSML markup that nobody parsed: the run "finished" on its first turn.
        let mut entry = catalog_with_tool_modes(&[]);
        entry
            .model_tool_call
            .insert("deepseek-v4.1-flash".into(), true);
        let catalog = vec![entry];
        assert_eq!(
            direct_connection_tool_mode(
                None,
                Some("provider"),
                "openai",
                "deepseek-v4.1-flash",
                &catalog
            ),
            ToolMode::Native
        );
    }

    #[test]
    fn the_users_forced_tool_mode_wins_over_the_catalogue() {
        let mut entry = catalog_with_tool_modes(&[]);
        entry.model_tool_call.insert("m".into(), true);
        let catalog = vec![entry];
        assert_eq!(
            direct_connection_tool_mode(
                Some(ToolMode::Text),
                Some("provider"),
                "openai",
                "m",
                &catalog
            ),
            ToolMode::Text
        );
    }

    #[test]
    fn an_unknown_direct_provider_follows_its_api_format() {
        let catalog: Vec<DirectProviderCatalogEntry> = Vec::new();
        assert_eq!(
            direct_connection_tool_mode(None, Some("custom"), "responses", "m", &catalog),
            ToolMode::Native
        );
        assert_eq!(
            direct_connection_tool_mode(None, Some("custom"), "openai", "m", &catalog),
            ToolMode::Text
        );
        assert_eq!(
            direct_connection_tool_mode(None, None, "responses", "m", &catalog),
            ToolMode::Text
        );
    }

    /// The literal body Kimi returns. Every Kimi model on the official
    /// endpoint takes exactly one temperature, and `kimi-for-coding` is just
    /// another name for k2.7-code — so this is detected from the provider's
    /// own words rather than from a list of model ids we would have to keep.
    #[test]
    fn kimis_temperature_refusal_is_recognised() {
        let body = r#"{"error":{"message":"invalid temperature: only 1 is allowed for this model","type":"invalid_request_error"}}"#;
        assert!(OpenAiCompatClient::is_temperature_not_supported_error(
            400, body
        ));
    }

    #[test]
    fn a_reasoning_model_that_rejects_the_key_outright_is_recognised() {
        let body = r#"{"error":{"message":"Unsupported parameter: 'temperature' is not supported with this model."}}"#;
        assert!(OpenAiCompatClient::is_temperature_not_supported_error(
            400, body
        ));
    }

    /// It must not swallow unrelated 400s, or a real request error would turn
    /// into a silent retry that changes the request and fails differently.
    #[test]
    fn an_unrelated_bad_request_is_not_a_temperature_refusal() {
        assert!(!OpenAiCompatClient::is_temperature_not_supported_error(
            400,
            r#"{"error":{"message":"messages: at least one message is required"}}"#
        ));
        // Right words, wrong status: a 500 mentioning temperature is an outage.
        assert!(!OpenAiCompatClient::is_temperature_not_supported_error(
            500,
            r#"{"error":{"message":"invalid temperature"}}"#
        ));
    }

    #[test]
    fn tool_mode_serde_is_snake_case_and_defaults_to_text() {
        assert_eq!(ToolMode::default(), ToolMode::Text);
        assert_eq!(serde_json::to_string(&ToolMode::Text).unwrap(), "\"text\"");
        assert_eq!(
            serde_json::to_string(&ToolMode::Native).unwrap(),
            "\"native\""
        );
        assert_eq!(serde_json::to_string(&ToolMode::Auto).unwrap(), "\"auto\"");
        assert_eq!(
            serde_json::from_str::<ToolMode>("\"auto\"").unwrap(),
            ToolMode::Auto
        );
    }

    #[test]
    fn auto_as_the_provider_default_is_what_makes_the_flag_matter() {
        // The gap this closes. `resolved_tool_mode` handed this function a
        // provider default of `None`, so the ladder could only reach `Auto`
        // through a per-model catalogue override — and no provider has one. The
        // whole mechanism resolved to `Text` for every model on earth while 200
        // providers' `modelToolCall` flags sat in the cache unread.
        assert_eq!(
            resolve_tool_mode(None, None, Some(true), "m"),
            ToolMode::Native,
            "the flag alone now decides: a supported model gets native"
        );
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Auto), Some(true), "m"),
            ToolMode::Native,
            "with Auto as the default the flag finally decides"
        );
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Auto), Some(false), "m"),
            ToolMode::Text,
            "and a model that cannot do it stays on the text protocol"
        );
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Auto), None, "m"),
            ToolMode::Text,
            "an unknown model is not a guess — text is the safe floor"
        );
    }

    #[test]
    fn resolve_tool_mode_prefers_per_model_override() {
        let entry = catalog_with_tool_modes(&[("m1", ToolMode::Native), ("m2", ToolMode::Text)]);
        // Per-model override beats the provider default, in both directions.
        assert_eq!(
            resolve_tool_mode(Some(&entry), Some(ToolMode::Text), None, "m1"),
            ToolMode::Native
        );
        assert_eq!(
            resolve_tool_mode(Some(&entry), Some(ToolMode::Native), None, "m2"),
            ToolMode::Text
        );
        // A model without an override falls through to the provider default.
        assert_eq!(
            resolve_tool_mode(Some(&entry), Some(ToolMode::Native), None, "other"),
            ToolMode::Native
        );
    }

    #[test]
    fn resolve_tool_mode_provider_default_applies_without_override() {
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Native), None, "m"),
            ToolMode::Native
        );
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Text), Some(true), "m"),
            ToolMode::Text
        );
        assert_eq!(resolve_tool_mode(None, None, None, "m"), ToolMode::Text);
    }

    // ── resolve_max_output_tokens ────────────────────────────────────────────

    #[test]
    fn resolve_max_output_tokens_user_override_wins() {
        assert_eq!(
            resolve_max_output_tokens(Some(8_192), Some(131_072), Some(32_768)),
            Some(8_192)
        );
        assert_eq!(
            resolve_max_output_tokens(Some(8_192), None, None),
            Some(8_192)
        );
    }

    #[test]
    fn resolve_max_output_tokens_catalog_beats_provider() {
        // models.dev `limit.output` beats the provider-level maxTokens.
        assert_eq!(
            resolve_max_output_tokens(None, Some(131_072), Some(32_768)),
            Some(131_072)
        );
        assert_eq!(
            resolve_max_output_tokens(None, Some(131_072), None),
            Some(131_072)
        );
    }

    #[test]
    fn resolve_max_output_tokens_provider_is_the_last_declared_tier() {
        assert_eq!(
            resolve_max_output_tokens(None, None, Some(32_768)),
            Some(32_768)
        );
    }

    #[test]
    fn resolve_max_output_tokens_none_when_nothing_declared_and_skips_zeros() {
        // Nothing declared at any level → None (request omits max_tokens).
        assert_eq!(resolve_max_output_tokens(None, None, None), None);
        // Zero means "unset" at every tier.
        assert_eq!(resolve_max_output_tokens(Some(0), Some(0), Some(0)), None);
        assert_eq!(
            resolve_max_output_tokens(Some(0), Some(65_536), None),
            Some(65_536)
        );
        assert_eq!(
            resolve_max_output_tokens(None, Some(0), Some(8_192)),
            Some(8_192)
        );
    }

    #[test]
    fn provider_config_default_declares_no_output_cap() {
        assert_eq!(ProviderConfig::default().max_tokens, None);
    }

    #[test]
    fn provider_config_default_declares_no_sampling_values() {
        // The old bug: every provider got temperature 0.7/0.2, top_p 0.95 and
        // a Qwen stop token regardless of what it actually was. Nothing
        // should be baked in anymore.
        let defaults = ProviderConfig::default();
        assert_eq!(defaults.temperature, None);
        assert_eq!(defaults.top_p, None);
        assert_eq!(defaults.top_k, None);
        assert!(defaults.stop_sequences.is_empty());
    }

    /// The per-provider image ceiling is written by hand in providers.json
    /// (camelCase) and must reach the ProviderConfig the agent reads. Without
    /// this the value would be ignored and the built-in 8 MB would win.
    #[test]
    fn max_request_image_bytes_round_trips_and_reaches_the_provider_config() {
        let entry: DirectProviderCatalogEntry = serde_json::from_str(
            r#"{"id":"opencode-go","baseUrl":"https://example.invalid/v1","maxRequestImageBytes":1048576}"#,
        )
        .unwrap();
        assert_eq!(entry.max_request_image_bytes, Some(1_048_576));
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json["maxRequestImageBytes"], 1_048_576);

        let config = provider_config_for_entry(&entry, Some("deepseek-v4.1-flash"), None);
        assert_eq!(config.max_request_image_bytes, Some(1_048_576));

        // Absent means the built-in default, not zero.
        let without: DirectProviderCatalogEntry =
            serde_json::from_str(r#"{"id":"x","baseUrl":"https://example.invalid/v1"}"#).unwrap();
        assert_eq!(without.max_request_image_bytes, None);
        assert_eq!(
            provider_config_for_entry(&without, None, None).max_request_image_bytes,
            None
        );
    }

    // ── family_sampling_defaults ────────────────────────────────────────────

    #[test]
    fn ornith_and_qwen3_5_get_the_qwen_thinking_coding_recommendation() {
        for id in ["ornith-1.0-35b", "Qwen3.5-35B-A3B", "qwen3-5-instruct"] {
            let got = family_sampling_defaults(id);
            assert_eq!(got.temperature, Some(0.6), "id: {id}");
            assert_eq!(got.top_p, Some(0.95), "id: {id}");
            assert_eq!(got.top_k, Some(20), "id: {id}");
        }
    }

    #[test]
    fn an_unknown_model_gets_no_family_defaults() {
        let unknown = family_sampling_defaults("some-totally-unheard-of-model-42");
        assert_eq!(unknown, FamilySamplingDefaults::default());
        assert_eq!(unknown.temperature, None);
        assert_eq!(unknown.top_p, None);
        assert_eq!(unknown.top_k, None);
    }

    #[test]
    fn deepseek_v4_flash_preview_gets_top_p_only() {
        let got = family_sampling_defaults("deepseek/deepseek-v4-flash-0731");
        assert_eq!(got.top_p, Some(0.95));
        assert_eq!(got.temperature, None);
        assert_eq!(got.top_k, None);
    }

    #[test]
    fn kimi_k2_base_wants_a_lower_temperature_than_its_thinking_sibling() {
        let base = family_sampling_defaults("moonshot/kimi-k2");
        assert_eq!(base.temperature, Some(0.6));
        assert_eq!(base.top_p, None);

        let thinking = family_sampling_defaults("moonshot/kimi-k2-thinking");
        assert_eq!(thinking.temperature, Some(1.0));
    }

    // ── is_legacy_baked_sampling ────────────────────────────────────────────

    #[test]
    fn the_exact_legacy_triple_is_recognised() {
        assert!(is_legacy_baked_sampling(
            Some(0.2),
            Some(0.95),
            &["<|im_end|>".to_string()]
        ));
    }

    #[test]
    fn a_deliberate_user_value_is_never_mistaken_for_the_legacy_triple() {
        // Same temperature, different top_p — a real choice.
        assert!(!is_legacy_baked_sampling(Some(0.2), Some(0.6), &[]));
        // Same top_p, different temperature — a real choice (e.g. the Qwen
        // family recommendation).
        assert!(!is_legacy_baked_sampling(
            Some(0.6),
            Some(0.95),
            &["<|im_end|>".to_string()]
        ));
        // The triple's numbers but a different stop token.
        assert!(!is_legacy_baked_sampling(
            Some(0.2),
            Some(0.95),
            &["<|end|>".to_string()]
        ));
        // Nothing set at all.
        assert!(!is_legacy_baked_sampling(None, None, &[]));
    }

    // ── resolve_sampling precedence ─────────────────────────────────────────

    #[test]
    fn resolve_sampling_precedence_provider_beats_family_beats_omitted() {
        let no_stops: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();

        // 1) Provider-level set and not the legacy triple → wins over the
        // family table, which has numbers for this model.
        let (temperature, top_p, top_k, _stop) = resolve_sampling(
            Some("ornith-1.0-35b"),
            Some(0.9), // provider-level, would otherwise be the family's 0.6
            None,
            &[],
            &no_stops,
        );
        assert_eq!(temperature, Some(0.9));
        // top_p: no provider-level → falls to the family table.
        assert_eq!(top_p, Some(0.95));
        assert_eq!(top_k, Some(20));

        // 2) Nothing provider-level → the family table.
        let (temperature, top_p, top_k, _stop) =
            resolve_sampling(Some("ornith-1.0-35b"), None, None, &[], &no_stops);
        assert_eq!(temperature, Some(0.6));
        assert_eq!(top_p, Some(0.95));
        assert_eq!(top_k, Some(20));

        // 3) An unknown model with nothing set anywhere → fully omitted.
        let (temperature, top_p, top_k, stop) =
            resolve_sampling(Some("some-unheard-of-model"), None, None, &[], &no_stops);
        assert_eq!(temperature, None);
        assert_eq!(top_p, None);
        assert_eq!(top_k, None);
        assert!(stop.is_empty());
    }

    /// The per-model layer is NOT here any more: it sits above the family card
    /// and is resolved per turn by mode (`sampling::resolve_turn_sampling`).
    /// What this function answers is the provider's own numbers, so a model map
    /// cannot change them.
    #[test]
    fn resolve_sampling_no_longer_answers_with_the_per_model_layer() {
        let no_stops: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let (temperature, top_p, _top_k, _stop) =
            resolve_sampling(Some("ornith-1.0-35b"), Some(0.2), None, &[], &no_stops);
        assert_eq!(temperature, Some(0.2));
        assert_eq!(top_p, Some(0.95));
    }

    #[test]
    fn resolve_sampling_treats_the_legacy_triple_as_unset_but_keeps_real_values() {
        let no_stops: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();

        // The exact legacy triple on a model the family table has no opinion
        // on → falls all the way through to omitted, not carried forward.
        let (temperature, top_p, _top_k, stop) = resolve_sampling(
            Some("some-unheard-of-model"),
            Some(0.2),
            Some(0.95),
            &["<|im_end|>".to_string()],
            &no_stops,
        );
        assert_eq!(temperature, None);
        assert_eq!(top_p, None);
        assert!(stop.is_empty());

        // A real user value (0.6) must be respected untouched, even though it
        // shares a number with the legacy top_p.
        let (temperature, top_p, _top_k, stop) = resolve_sampling(
            Some("some-unheard-of-model"),
            Some(0.6),
            Some(0.95),
            &["<|end|>".to_string()],
            &no_stops,
        );
        assert_eq!(temperature, Some(0.6));
        assert_eq!(top_p, Some(0.95));
        assert_eq!(stop, vec!["<|end|>".to_string()]);
    }

    #[test]
    fn resolve_sampling_stop_sequences_have_no_family_fallback() {
        // Rule: stop sequences are only ever per-model or provider-level —
        // never a family default, even for a family whose temperature/top_p
        // ARE defaulted (ornith/qwen3.5).
        let no_stops: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let (_t, _p, _k, stop) =
            resolve_sampling(Some("ornith-1.0-35b"), None, None, &[], &no_stops);
        assert!(stop.is_empty());
    }

    #[test]
    fn a_replayed_assistant_turn_starts_with_its_signed_thinking_block() {
        // Anthropic requires that an assistant message BEGIN with a thinking or
        // redacted_thinking block when extended thinking is on, and that the
        // blocks come back when tool results do. Missing them is a 400;
        // altering them is a 400 too, because the signature is cryptographic.
        let mut msg = ChatMessage::assistant_tool_calls(
            "Reading it now.",
            vec![NativeToolCall {
                id: "toolu_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "/a"}),
            }],
        );
        msg.reasoning_trace = Some(ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: "I should read the file.".into(),
                signature: "sig-abc==".into(),
                redacted_data: None,
            }],
        });

        let content = anthropic_message_content(&msg, true, true);
        let blocks = content.as_array().expect("a tool turn is a block array");
        assert_eq!(blocks[0]["type"], "thinking", "thinking must come FIRST");
        assert_eq!(blocks[0]["thinking"], "I should read the file.");
        assert_eq!(blocks[0]["signature"], "sig-abc==");
        // …and the rest of the turn is unchanged, in order.
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[2]["type"], "tool_use");
    }

    #[test]
    fn a_redacted_block_is_replayed_as_redacted_thinking() {
        let mut msg = ChatMessage::text("assistant", "Done.");
        msg.reasoning_trace = Some(ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: String::new(),
                signature: "sig".into(),
                redacted_data: Some("opaque-payload".into()),
            }],
        });
        let content = anthropic_message_content(&msg, true, true);
        let blocks = content.as_array().expect("a trace forces the block form");
        assert_eq!(blocks[0]["type"], "redacted_thinking");
        assert_eq!(blocks[0]["data"], "opaque-payload");
    }

    #[test]
    fn a_turn_without_a_trace_keeps_exactly_todays_shape() {
        // The regression guard that matters most: everyone is on the text tool
        // protocol today, and their request must not change by one byte.
        let plain = ChatMessage::text("assistant", "Hello.");
        assert_eq!(
            anthropic_message_content(&plain, true, true),
            serde_json::Value::String("Hello.".into()),
            "a plain turn stays a bare string, not a block array"
        );

        let with_tools = ChatMessage::assistant_tool_calls(
            "Sure.",
            vec![NativeToolCall {
                id: "toolu_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "/a"}),
            }],
        );
        let blocks = anthropic_message_content(&with_tools, true, true);
        let blocks = blocks.as_array().unwrap();
        assert_eq!(blocks.len(), 2, "text + tool_use, no thinking block");
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[1]["type"], "tool_use");
    }

    #[test]
    fn anthropic_sends_image_attachments_as_base64_blocks() {
        // Anthropic wants a content-block array with the text first, then one
        // "image" block per attachment — never a bare string once there is an
        // image to send, or the attachment silently never reaches the model.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("foto.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xaeB`\x82").unwrap();
        let msg = ChatMessage::with_images(
            "user",
            "mira esto",
            vec![ImageAttachment::from_path(
                path.to_string_lossy().into_owned(),
            )],
        );

        let content = anthropic_message_content(&msg, true, true);
        let blocks = content
            .as_array()
            .expect("images force the block array form");
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "mira esto");
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["source"]["type"], "base64");
        assert_eq!(blocks[1]["source"]["media_type"], "image/png");
        assert_eq!(
            blocks[1]["source"]["data"],
            B64.encode(b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xaeB`\x82")
        );
    }

    #[test]
    fn anthropic_notes_when_vision_is_unsupported() {
        // Same courtesy the Chat Completions path gives: without vision, the
        // model is told an image was dropped rather than the file vanishing
        // with no explanation.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("foto.png");
        std::fs::write(&path, b"PNG").unwrap();
        let image_path = path.to_string_lossy().into_owned();
        let msg = ChatMessage::with_images(
            "user",
            "mira esto",
            vec![ImageAttachment::from_path(image_path.clone())],
        );

        let content = anthropic_message_content(&msg, true, false);
        let blocks = content.as_array().unwrap();
        assert!(blocks.iter().all(|b| b["type"] == "text"));
        assert!(
            blocks[1]["text"]
                .as_str()
                .unwrap()
                .contains("does not support vision"),
            "{blocks:?}"
        );
        assert!(blocks[1]["text"].as_str().unwrap().contains(&image_path));
    }

    #[test]
    fn anthropic_notes_audio_and_video_instead_of_sending_them() {
        // The Anthropic image path has no audio/video block at all — sending
        // either as an "image" block would just get the whole turn rejected,
        // so both become a text note instead.
        let dir = tempfile::tempdir().unwrap();
        let audio_path = dir.path().join("nota.mp3");
        std::fs::write(&audio_path, b"ID3").unwrap();
        let msg = ChatMessage::with_images(
            "user",
            "escucha esto",
            vec![ImageAttachment::from_path(
                audio_path.to_string_lossy().into_owned(),
            )],
        );

        let content = anthropic_message_content(&msg, true, true);
        let blocks = content.as_array().unwrap();
        assert!(blocks.iter().all(|b| b["type"] == "text"));
        let note = blocks[1]["text"].as_str().unwrap();
        assert!(note.contains("audio"), "{note}");
        assert!(note.contains("nota.mp3"), "{note}");
        assert!(note.contains("does not accept audio"), "{note}");
    }

    #[test]
    fn anthropic_notes_when_image_file_cannot_be_read() {
        // A missing/unreadable file must never panic — it degrades to a note,
        // same as the Chat Completions path.
        let msg = ChatMessage::with_images(
            "user",
            "mira esto",
            vec![ImageAttachment::from_path(
                "/does/not/exist/foto.png".to_string(),
            )],
        );

        let content = anthropic_message_content(&msg, true, true);
        let blocks = content.as_array().unwrap();
        assert!(blocks.iter().all(|b| b["type"] == "text"));
        assert!(
            blocks[1]["text"]
                .as_str()
                .unwrap()
                .contains("could not be read"),
            "{blocks:?}"
        );
    }

    #[test]
    fn preserve_off_drops_the_thinking_blocks() {
        // The toggle governs cost: off means the signed blocks do not travel.
        let mut msg = ChatMessage::text("assistant", "Hello.");
        msg.reasoning_trace = Some(ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: "I should check first.".into(),
                signature: "sig-abc==".into(),
                redacted_data: None,
            }],
        });
        // Off + no native tools → the turn goes back to the bare string, even
        // though a trace is present.
        assert_eq!(
            anthropic_message_content(&msg, false, true),
            serde_json::Value::String("Hello.".into()),
            "off: the signed blocks must not travel"
        );
    }

    #[test]
    fn preserve_off_still_emits_blocks_on_a_native_tool_turn() {
        // The hard exception: with native tools, "off" means 400 — the API
        // refuses an assistant tool_use message that lacks the thinking
        // blocks. The exception is applied at the request level (the client
        // passes emit_signed=true for native-tools requests), and this test
        // pins the message-level contract it depends on.
        let mut msg = ChatMessage::assistant_tool_calls(
            "Reading it.",
            vec![NativeToolCall {
                id: "toolu_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "/a"}),
            }],
        );
        msg.reasoning_trace = Some(ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: "I should read the file.".into(),
                signature: "sig-abc==".into(),
                redacted_data: None,
            }],
        });

        // `emit_signed` is true because native tools are active — what the
        // client computes for a native-tools request.
        let content = anthropic_message_content(&msg, true, true);
        let blocks = content.as_array().expect("a tool turn is a block array");
        assert_eq!(blocks[0]["type"], "thinking");
        assert_eq!(blocks[0]["signature"], "sig-abc==");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[2]["type"], "tool_use");
    }

    #[test]
    fn a_non_anthropic_trace_is_not_replayed_as_thinking_blocks() {
        // An Encrypted or Plain trace belongs to another wire format. Emitting
        // it here would produce a block Anthropic cannot verify.
        let mut msg = ChatMessage::text("assistant", "Hello.");
        msg.reasoning_trace = Some(ReasoningTrace::Plain {
            text: "some reasoning".into(),
        });
        assert_eq!(
            anthropic_message_content(&msg, true, true),
            serde_json::Value::String("Hello.".into())
        );
    }

    #[test]
    fn a_signed_trace_survives_serde_with_its_signature_byte_for_byte() {
        // Anthropic's signature is cryptographic: anything that re-encodes the
        // block invalidates it and the API answers 400 "Invalid signature in
        // thinking block". So the round trip has to be exact, not merely
        // equivalent.
        let trace = ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: "Let me check the file first.".to_string(),
                signature: "ErUBCkYIBRgCIkDx7+sig+bytes/that==".to_string(),
                redacted_data: None,
            }],
        };
        let json = serde_json::to_string(&trace).unwrap();
        let back: ReasoningTrace = serde_json::from_str(&json).unwrap();
        assert_eq!(back, trace);
    }

    #[test]
    fn a_signature_cannot_survive_being_flattened_to_text() {
        // This test exists to stop a refactor, not to prove a feature. Collapsing
        // the three variants into one `String` looks like a tidy-up and is
        // exactly what breaks Anthropic: the thinking text survives, the
        // signature does not, and the request is refused while looking correct.
        let signed = ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: "same words".to_string(),
                signature: "the-part-that-matters".to_string(),
                redacted_data: None,
            }],
        };
        let plain = ReasoningTrace::Plain {
            text: "same words".to_string(),
        };
        assert_ne!(
            signed, plain,
            "a signed trace and its text are not interchangeable; if this ever \
             passes, the signature has been dropped somewhere"
        );
    }

    #[test]
    fn a_redacted_block_keeps_its_opaque_data_instead_of_text() {
        // Anthropic returns `redacted_thinking` when it will not show the chain.
        // It still has to be echoed back, and there is no readable text to carry.
        let trace = ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: String::new(),
                signature: "sig".to_string(),
                redacted_data: Some("EroBCkYIBRgCKkBopaque".to_string()),
            }],
        };
        let back: ReasoningTrace =
            serde_json::from_str(&serde_json::to_string(&trace).unwrap()).unwrap();
        assert_eq!(back, trace);
    }

    #[test]
    fn encrypted_items_are_carried_opaquely_and_never_inspected() {
        // Responses reasoning items are encrypted blobs. Blazer's only job is to
        // hand them back unchanged; parsing them into a typed shape would mean
        // re-serialising, and re-serialising an opaque blob is how it stops
        // decrypting on the other side.
        let items = vec![serde_json::json!({
            "type": "reasoning",
            "id": "rs_abc",
            "encrypted_content": "gAAAAABm...opaque..."
        })];
        let trace = ReasoningTrace::Encrypted {
            items: items.clone(),
        };
        let back: ReasoningTrace =
            serde_json::from_str(&serde_json::to_string(&trace).unwrap()).unwrap();
        assert_eq!(back, ReasoningTrace::Encrypted { items });
    }

    #[test]
    fn a_fresh_chat_message_carries_no_trace() {
        // Every existing call site builds messages this way, and none of them
        // knows about reasoning. Absent must stay the default.
        let msg = ChatMessage::text("user", "hola");
        assert!(msg.reasoning_trace.is_none());
    }

    #[test]
    fn resolve_tool_mode_prefers_native_when_the_catalog_says_so() {
        // Auto + flag true → Native.
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Auto), Some(true), "m"),
            ToolMode::Native
        );
        // Auto + flag false or unknown → Text.
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Auto), Some(false), "m"),
            ToolMode::Text
        );
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Auto), None, "m"),
            ToolMode::Text
        );
        // The flag alone is enough now: a model with native tool calling must
        // never be dropped into the prose protocol just because nobody wrote
        // a config line. The prose parser is where 2026-10-21 went wrong.
        assert_eq!(
            resolve_tool_mode(None, None, Some(true), "m"),
            ToolMode::Native
        );
        // An explicit Text pin stays the escape hatch, flag notwithstanding.
        assert_eq!(
            resolve_tool_mode(None, Some(ToolMode::Text), Some(true), "m"),
            ToolMode::Text
        );
        // A per-model Auto override also resolves through the flag.
        let entry = catalog_with_tool_modes(&[("m", ToolMode::Auto)]);
        assert_eq!(
            resolve_tool_mode(Some(&entry), None, Some(true), "m"),
            ToolMode::Native
        );
        assert_eq!(
            resolve_tool_mode(Some(&entry), None, Some(false), "m"),
            ToolMode::Text
        );
    }

    // ── Wire types ───────────────────────────────────────────────────────────

    #[test]
    fn chat_message_constructors_cover_tool_turns() {
        let plain = ChatMessage::text("user", "hi");
        assert!(plain.tool_calls.is_none());
        assert!(plain.tool_call_id.is_none());

        let calls = vec![NativeToolCall {
            id: "c1".into(),
            name: "bash".into(),
            arguments: serde_json::json!({}),
        }];
        let assistant = ChatMessage::assistant_tool_calls("", calls);
        assert_eq!(assistant.role, "assistant");
        assert_eq!(assistant.tool_calls.as_ref().map(Vec::len), Some(1));
        assert!(assistant.tool_call_id.is_none());

        let result = ChatMessage::tool_result("c1", "ok");
        assert_eq!(result.role, "tool");
        assert_eq!(result.tool_call_id.as_deref(), Some("c1"));
        assert!(result.tool_calls.is_none());
    }

    /// The literal 400 from Kimi's k3, which killed every request before a
    /// single token: our schemas start at `properties` (or at a `oneOf`) and
    /// Moonshot requires the top-level `type`.
    #[test]
    fn every_native_tool_declares_an_object_schema() {
        for tool in crate::tools::ToolType::all() {
            let def = NativeToolDef::from_tool_type(&tool);
            assert_eq!(
                def.parameters.get("type").and_then(|t| t.as_str()),
                Some("object"),
                "{} must declare parameters.type = object",
                def.name
            );
        }
    }

    /// Lote 154 (07-12, production, web chat against a local
    /// `llama-server --jinja`): `web_fetch` and `web_search` came out with
    /// `arguments: {}` on every call — "Missing 'url' argument", "Missing
    /// 'query' argument" — while `workspace_exec` kept its own in the same
    /// session. Those two were the only schemas in the list shaped as a *root*
    /// `anyOf`, and llama.cpp converts a tool's parameters into the grammar
    /// that steers the native call: a root alternative becomes a grammar that
    /// admits nothing but the empty object.
    ///
    /// Probed against the server that failed: root `anyOf` or `oneOf` → `{}`,
    /// even with a `required` list alongside and even when the prompt spells
    /// the argument out; the same schema with its alternatives one level down,
    /// under `allOf`, → `{"query": "raspberry pi 5 precio"}`. `allOf: [{anyOf:
    /// […]}]` says what the root `anyOf` said, so nothing is lost on the wire.
    #[test]
    fn no_native_tool_goes_out_with_a_root_alternative() {
        for tool in crate::tools::ToolType::all() {
            let def = NativeToolDef::from_tool_type(&tool);
            for key in ["anyOf", "oneOf"] {
                assert!(
                    def.parameters.get(key).is_none(),
                    "{} goes out with a root {key}, and llama-server answers every call with \
                     arguments {{}}: {}",
                    def.name,
                    def.parameters
                );
            }
        }
    }

    /// Adding the key must not rewrite a schema that already says something.
    #[test]
    fn an_existing_schema_shape_is_left_alone() {
        let with_oneof = object_schema(serde_json::json!({
            "oneOf": [{"properties": {"a": {"type": "string"}}}]
        }));
        assert_eq!(with_oneof["type"], "object");
        assert!(with_oneof["oneOf"].is_array(), "the alternatives survive");

        let already = object_schema(serde_json::json!({"type": "object", "properties": {}}));
        assert_eq!(already["type"], "object");
    }

    /// The root alternative moves; everything else stays where it was, and a
    /// schema that had no alternative is byte-for-byte what it was.
    #[test]
    fn a_root_alternative_moves_under_an_all_of_that_was_already_there() {
        let hoisted = wire_parameters(serde_json::json!({
            "type": "object",
            "properties": { "url": { "type": "string" } },
            "anyOf": [{ "required": ["url"] }, { "required": ["urls"] }]
        }));
        assert!(hoisted.get("anyOf").is_none(), "a root anyOf stays broken");
        assert_eq!(hoisted["type"], "object");
        assert!(hoisted["properties"]["url"].is_object());
        assert_eq!(
            hoisted["allOf"],
            serde_json::json!([{ "anyOf": [{ "required": ["url"] }, { "required": ["urls"] }] }])
        );

        let appended = wire_parameters(serde_json::json!({
            "type": "object",
            "properties": {},
            "allOf": [{ "required": ["a"] }],
            "oneOf": [{ "required": ["b"] }]
        }));
        assert_eq!(
            appended["allOf"],
            serde_json::json!([{ "required": ["a"] }, { "oneOf": [{ "required": ["b"] }] }]),
            "the allOf it already had comes first"
        );

        let untouched = serde_json::json!({"type": "object", "properties": {}, "required": ["a"]});
        assert_eq!(wire_parameters(untouched.clone()), untouched);
    }

    #[test]
    fn native_tool_def_from_tool_type_uses_wire_name_and_schema() {
        let def = NativeToolDef::from_tool_type(&crate::tools::ToolType::ReadFile);
        assert_eq!(def.name, "read_file");
        assert!(!def.description.is_empty());
        assert_eq!(def.parameters["type"], "object");
        assert!(def.parameters["properties"].get("path").is_some());
    }

    /// Decision 10.3: the client says at the start what it can paint, and the
    /// description of `ask_user` is what tells the model which kind to write.
    /// A terminal is offered text alone; a web tab is offered both.
    #[test]
    fn ask_user_is_described_with_the_previews_this_surface_can_paint() {
        use crate::ask::AskPreviewKind;

        let terminal = NativeToolDef::for_surface(
            &crate::tools::ToolType::AskUser,
            &[AskPreviewKind::Text],
        );
        let kinds = &terminal.parameters["properties"]["questions"]["items"]["properties"]
            ["options"]["items"]["properties"]["preview"]["properties"]["type"]["enum"];
        assert_eq!(kinds, &serde_json::json!(["text"]));
        assert!(
            terminal.description.contains("never for a yes/no"),
            "the rule of use travels with the tool: {}",
            terminal.description
        );

        let web = NativeToolDef::for_surface(
            &crate::tools::ToolType::AskUser,
            &[AskPreviewKind::Text, AskPreviewKind::Html],
        );
        let kinds = &web.parameters["properties"]["questions"]["items"]["properties"]["options"]
            ["items"]["properties"]["preview"]["properties"]["type"]["enum"];
        assert_eq!(kinds, &serde_json::json!(["text", "html"]));
        assert!(web.description.contains("isolated frame"), "{}", web.description);

        // A surface that declared nothing is promised nothing: no previews at
        // all, and the model is told so.
        let silent = NativeToolDef::for_surface(&crate::tools::ToolType::AskUser, &[]);
        assert!(
            silent.description.contains("cannot show previews"),
            "{}",
            silent.description
        );

        // Every other tool is what it always was.
        let read = NativeToolDef::for_surface(&crate::tools::ToolType::ReadFile, &[]);
        assert_eq!(
            read,
            NativeToolDef::from_tool_type(&crate::tools::ToolType::ReadFile)
        );
    }

    /// The four questions of a call are in the schema the model reads, so it
    /// can see how many fit and what each option carries.
    #[test]
    fn the_ask_user_schema_documents_the_questions_of_a_call() {
        let schema = crate::ask::ask_user_parameters(&[crate::ask::AskPreviewKind::Text]);
        let questions = &schema["properties"]["questions"];
        assert_eq!(questions["type"], "array");
        let properties = &questions["items"]["properties"];
        for field in ["header", "question", "options", "multiple"] {
            assert!(properties.get(field).is_some(), "missing {field}: {schema}");
        }
        assert_eq!(properties["options"]["items"]["properties"]["label"]["type"], "string");
        // The old shape is still documented, so a model from a session in
        // progress can keep answering the way it learned.
        assert!(schema["properties"].get("question").is_some());
    }

    #[test]
    fn parse_tool_arguments_handles_empty_valid_and_invalid() {
        assert_eq!(parse_tool_arguments("", "t"), serde_json::json!({}));
        assert_eq!(parse_tool_arguments("   ", "t"), serde_json::json!({}));
        assert_eq!(
            parse_tool_arguments("{\"a\": 1}", "t"),
            serde_json::json!({"a": 1})
        );
        // Invalid JSON is kept as a raw string, not dropped.
        assert_eq!(
            parse_tool_arguments("not json{", "t"),
            serde_json::Value::String("not json{".into())
        );
    }

    #[test]
    fn native_tool_call_to_openai_stringifies_arguments() {
        let object_call = NativeToolCall {
            id: "c1".into(),
            name: "bash".into(),
            arguments: serde_json::json!({"command": "ls"}),
        };
        let ChatCompletionMessageToolCalls::Function(call) =
            native_tool_call_to_openai(&object_call)
        else {
            panic!("expected a function tool call");
        };
        assert_eq!(call.id, "c1");
        assert_eq!(call.function.name, "bash");
        assert_eq!(call.function.arguments, "{\"command\":\"ls\"}");

        // Raw-string arguments (invalid-JSON fallback) round-trip unescaped.
        let raw_call = NativeToolCall {
            id: "c2".into(),
            name: "bash".into(),
            arguments: serde_json::Value::String("not json{".into()),
        };
        let ChatCompletionMessageToolCalls::Function(call) = native_tool_call_to_openai(&raw_call)
        else {
            panic!("expected a function tool call");
        };
        assert_eq!(call.function.arguments, "not json{");
    }

    // ── OpenAI-compatible client ─────────────────────────────────────────────

    #[test]
    fn openai_compat_usage_prefers_the_standard_shape() {
        let value = serde_json::json!({
            "usage": {"prompt_tokens": 120, "completion_tokens": 7},
            "timings": {"prompt_n": 2, "cache_n": 3, "predicted_n": 4},
            "prompt_eval_count": 5,
            "eval_count": 6
        });
        let counts = openai_compat_usage_counts(&value);
        assert_eq!(counts.prompt, Some(120));
        assert_eq!(counts.completion, Some(7));
        // No `prompt_tokens_details` in this shape: nothing is known about the
        // cache, and the `timings` fields the standard shape overrides must not
        // leak into it either.
        assert_eq!(counts.cached, None);
        assert_eq!(counts.cache_written, None);
    }

    #[test]
    fn openai_compat_usage_reads_llamacpp_timings_including_cached_context() {
        let value = serde_json::json!({
            "timings": {"prompt_n": 31, "cache_n": 236, "predicted_n": 35}
        });
        let counts = openai_compat_usage_counts(&value);
        // llama.cpp reports the fresh and the cached half separately; the prompt
        // total is their sum and the cached half stays available on its own.
        assert_eq!(counts.prompt, Some(267));
        assert_eq!(counts.completion, Some(35));
        assert_eq!(counts.cached, Some(236));
        assert_eq!(counts.cache_written, None);
    }

    /// PrimaLabs (2026-10-02): `prompt_tokens_details.cached_tokens` is what
    /// separates a 0,011 $ turn from a 0,0005 $ one on the same conversation.
    #[test]
    fn openai_compat_usage_keeps_the_cache_split() {
        let value = serde_json::json!({
            "usage": {
                "prompt_tokens": 27391,
                "completion_tokens": 200,
                "prompt_tokens_details": {"cached_tokens": 26816}
            }
        });
        let counts = openai_compat_usage_counts(&value);
        assert_eq!(counts.prompt, Some(27391));
        assert_eq!(counts.completion, Some(200));
        assert_eq!(counts.cached, Some(26816));
        assert_eq!(counts.cache_written, None);
    }

    /// LiteLLM and vLLM also say how much of the prompt was WRITTEN into the
    /// cache this turn; `cost.rs` prices that at its own rate and needs the
    /// number before it may call a figure exact.
    #[test]
    fn openai_compat_usage_reads_cache_writes_when_the_proxy_reports_them() {
        let value = serde_json::json!({
            "usage": {
                "prompt_tokens": 2114,
                "completion_tokens": 17,
                "prompt_tokens_details": {
                    "cached_tokens": 0,
                    "created_cache_tokens": 2112
                }
            }
        });
        let counts = openai_compat_usage_counts(&value);
        assert_eq!(counts.cached, Some(0));
        assert_eq!(counts.cache_written, Some(2112));
    }

    #[test]
    fn openai_compat_usage_reads_native_local_counters() {
        let ollama = serde_json::json!({"prompt_eval_count": 42, "eval_count": 11});
        let counts = openai_compat_usage_counts(&ollama);
        assert_eq!(counts.prompt, Some(42));
        assert_eq!(counts.completion, Some(11));
        assert_eq!(counts.cached, None);
        assert_eq!(counts.cache_written, None);
        let legacy = serde_json::json!({"tokens_evaluated": 9, "tokens_predicted": 3});
        let counts = openai_compat_usage_counts(&legacy);
        assert_eq!(counts.prompt, Some(9));
        assert_eq!(counts.completion, Some(3));
        assert_eq!(counts.cached, None);
        assert_eq!(counts.cache_written, None);
    }

    const OPENAI_TOOL_SSE: &str = concat!(
        r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":"call_read","type":"function","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\": \"/tmp/x.txt\"}"}}]}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_bash","type":"function","function":{"name":"bash","arguments":"{\"command\":"}}]}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"function":{"arguments":"\"ls -la\"}"}}]}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":42,"completion_tokens":11}}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );

    const OPENAI_PLAIN_SSE: &str = concat!(
        r#"data: {"choices":[{"index":0,"delta":{"content":"Hello"}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":2}}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );

    /// PrimaLabs' last-chunk shape: the whole prompt, of which almost all came
    /// from cache (`stream_options.include_usage`).
    const OPENAI_CACHED_SSE: &str = concat!(
        r#"data: {"choices":[{"index":0,"delta":{"content":"Hello"}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":27391,"completion_tokens":200,"prompt_tokens_details":{"cached_tokens":26816}}}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );

    const OPENAI_BAD_ARGS_SSE: &str = concat!(
        r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"bash","arguments":"not json{"}}]}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );

    /// The split has to survive the wire. `Done` carries the totals and stays
    /// as it is, so the cache figures ride on their own event immediately
    /// before it — the same slot `Usage` uses for the subscription windows.
    /// PrimaLabs in streaming only reveals the split in the last chunk, next
    /// to `finish_reason`, which is exactly where this lands.
    #[tokio::test]
    async fn a_stream_that_reports_cache_emits_it_before_done() {
        let (base_url, server) = spawn_sse_server(OPENAI_CACHED_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        server.abort();

        let done_index = events
            .iter()
            .position(|event| matches!(event, StreamEvent::Done { .. }))
            .unwrap_or_else(|| panic!("a stream must end in Done: {events:?}"));
        let (read, written) = events[..done_index]
            .iter()
            .rev()
            .find_map(|event| match event {
                StreamEvent::CacheUsage { read, written } => Some((*read, *written)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("the provider said where the prompt came from: {events:?}"));
        assert_eq!((read, written), (Some(26816), None));

        // The totals still count the whole prompt — the cache is a slice of
        // them, not an addition.
        let StreamEvent::Done {
            tokens_evaluated, ..
        } = events[done_index]
        else {
            unreachable!("just matched it");
        };
        assert_eq!(tokens_evaluated, 27391);
    }

    /// 21-11: the person set «Desactivado» on a profile and the model thought
    /// for 28 657 characters until it ran out of output. The TUI was in server
    /// mode: it translated the level itself, with no `/props` to translate
    /// against, so the OpenAI style turned `none` into «send nothing» and the
    /// relay never heard the word. The level has to travel untranslated; the
    /// relay is the side that knows the endpoint.
    #[tokio::test]
    async fn a_relay_request_carries_the_effort_level_untranslated() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let mut config = test_config(base_url);
        config.blazer_relay = true;
        let client = OpenAiCompatClient::new(config);
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hola")],
            reasoning_effort: Some("none".into()),
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;
        let body = server.await.expect("the server captured the request");
        let parsed: serde_json::Value = serde_json::from_str(&body).expect("a JSON body");

        assert_eq!(
            parsed["reasoning_effort"],
            serde_json::json!("none"),
            "the relay has to hear «off» to turn thinking off: {body}"
        );
    }

    /// The other half of the same rule: with no level set, the relay's own
    /// default applies, so the key must not travel at all.
    #[tokio::test]
    async fn a_relay_request_with_no_effort_asks_for_nothing() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let mut config = test_config(base_url);
        config.blazer_relay = true;
        let client = OpenAiCompatClient::new(config);
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hola")],
            reasoning_effort: Some("auto".into()),
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;
        let body = server.await.expect("the server captured the request");
        let parsed: serde_json::Value = serde_json::from_str(&body).expect("a JSON body");

        assert!(
            parsed.get("reasoning_effort").is_none(),
            "«auto» is not an instruction: {body}"
        );
    }

    /// The other side of the same coin: a provider that says nothing about the
    /// cache must not make one up. No event, no invented zero — `cost.rs`
    /// treats the missing split as an upper bound and needs it to stay missing.
    #[tokio::test]
    async fn a_stream_without_cache_details_emits_no_cache_event() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        server.abort();

        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::CacheUsage { .. })),
            "no details in, no cache event out: {events:?}"
        );
    }

    #[tokio::test]
    async fn openai_tools_are_sent_and_tool_call_deltas_accumulate() {
        let (base_url, server) = spawn_sse_server(OPENAI_TOOL_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![
                ChatMessage::text("user", "hi"),
                ChatMessage::assistant_tool_calls(
                    "",
                    vec![NativeToolCall {
                        id: "call_1".into(),
                        name: "read_file".into(),
                        arguments: serde_json::json!({"path": "/a"}),
                    }],
                ),
                ChatMessage::tool_result("call_1", "file contents"),
            ],
            tools: Some(sample_tools()),
            ..Default::default()
        };

        let client = OpenAiCompatClient::new(test_config(base_url));
        let all_events =
            collect_all_events(client.stream_completion(input, CancellationToken::new())).await;
        // The fragments come out as they arrive (for the live canvas), and
        // joined per call they are exactly the finished call's arguments.
        let mut fragments: std::collections::BTreeMap<u64, (String, String)> = Default::default();
        for event in &all_events {
            if let StreamEvent::ToolCallDelta {
                index,
                name,
                fragment,
            } = event
            {
                let entry = fragments.entry(*index).or_default();
                entry.0 = name.clone();
                entry.1.push_str(fragment);
            }
        }
        assert_eq!(
            fragments.len(),
            2,
            "one fragment stream per call: {all_events:?}"
        );
        assert_eq!(fragments[&1].0, "bash");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&fragments[&1].1).unwrap(),
            serde_json::json!({"command": "ls -la"})
        );
        let events: Vec<StreamEvent> = all_events
            .into_iter()
            .filter(|e| !matches!(e, StreamEvent::ToolCallDelta { .. }))
            .collect();

        // Fragmented deltas assemble into calls (index order) emitted before Done.
        assert_eq!(events.len(), 2, "expected ToolCalls + Done: {events:?}");
        let calls = match &events[0] {
            StreamEvent::ToolCalls(calls) => calls,
            other => panic!("expected ToolCalls, got {other:?}"),
        };
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_read");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(
            calls[0].arguments,
            serde_json::json!({"path": "/tmp/x.txt"})
        );
        assert_eq!(calls[1].id, "call_bash");
        assert_eq!(calls[1].name, "bash");
        assert_eq!(calls[1].arguments, serde_json::json!({"command": "ls -la"}));
        match &events[1] {
            StreamEvent::Done {
                finish_reason,
                tokens_evaluated,
                tokens_predicted,
                ..
            } => {
                assert_eq!(finish_reason.as_deref(), Some("tool_calls"));
                assert_eq!(*tokens_evaluated, 42);
                assert_eq!(*tokens_predicted, 11);
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // Request body: tools advertised, tool_choice auto, tool turns shaped right.
        let body = captured_body(server).await;
        let tools = body["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["function"]["name"], "read_file");
        assert_eq!(tools[0]["function"]["description"], "Read a file");
        assert_eq!(tools[0]["function"]["parameters"]["type"], "object");
        assert_eq!(body["tool_choice"], "auto");

        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[1]["content"], "hi");
        let assistant = &messages[2];
        assert_eq!(assistant["role"], "assistant");
        // content must be present and explicitly null (not a missing key).
        assert!(assistant
            .get("content")
            .expect("content key present")
            .is_null());
        assert_eq!(assistant["tool_calls"][0]["id"], "call_1");
        assert_eq!(assistant["tool_calls"][0]["type"], "function");
        assert_eq!(assistant["tool_calls"][0]["function"]["name"], "read_file");
        assert_eq!(
            assistant["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"/a\"}"
        );
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], "call_1");
        assert_eq!(messages[3]["content"], "file contents");
    }

    #[tokio::test]
    async fn openai_body_without_tools_keeps_legacy_shape() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![
                ChatMessage::text("user", "hi"),
                ChatMessage::text("assistant", "hello"),
                ChatMessage::text("user", "again"),
            ],
            ..Default::default()
        };

        // Declared cap → sent exactly as before.
        let client = OpenAiCompatClient::new(ProviderConfig {
            max_tokens: Some(4_096),
            ..test_config(base_url)
        });
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;

        assert_eq!(events.len(), 2, "expected Token + Done: {events:?}");
        match &events[0] {
            StreamEvent::Token { content } => assert_eq!(content, "Hello"),
            other => panic!("expected Token, got {other:?}"),
        }
        assert!(matches!(events[1], StreamEvent::Done { .. }));

        let body = captured_body(server).await;
        assert!(body.get("tools").is_none(), "no tools key without tools");
        assert!(
            body.get("tool_choice").is_none(),
            "no tool_choice key without tools"
        );
        assert_eq!(
            body["max_tokens"],
            serde_json::json!(4_096),
            "declared max_tokens is sent as before"
        );
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[2]["content"], "hello");
        assert!(messages[2].get("tool_calls").is_none());
    }

    /// A native exchange as the relay hands it over (and as the agent builds
    /// it directly) must reach the wire whole: every `tool` turn carrying the
    /// id of the call it answers, and that call present on the assistant turn
    /// right before it. A `tool` turn whose call is missing — or carrying an
    /// empty id, which is what an unknown `tool_call_id` became — is refused
    /// by the provider, so the turn dies at the first tool call.
    #[test]
    fn a_native_exchange_serializes_with_each_result_behind_its_call() {
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![
                ChatMessage::text("user", "mira /a"),
                ChatMessage::assistant_tool_calls(
                    "voy",
                    vec![NativeToolCall {
                        id: "call_1".into(),
                        name: "read_file".into(),
                        arguments: serde_json::json!({"path": "/a"}),
                    }],
                ),
                ChatMessage::tool_result("call_1", "AAA"),
                ChatMessage::assistant_tool_calls(
                    "",
                    vec![
                        NativeToolCall {
                            id: "call_2".into(),
                            name: "bash".into(),
                            arguments: serde_json::json!({"command": "ls"}),
                        },
                        NativeToolCall {
                            id: "call_3".into(),
                            name: "glob".into(),
                            arguments: serde_json::json!({"pattern": "*.rs"}),
                        },
                    ],
                ),
                ChatMessage::tool_result("call_2", "b.rs"),
                ChatMessage::tool_result("call_3", "c.rs"),
            ],
            ..Default::default()
        };

        let (messages, _) = OpenAiCompatClient::build_messages(
            &input,
            MediaInputs {
                vision: false,
                audio: false,
                video: false,
            },
            &Default::default(),
        );
        let body = serde_json::to_value(&messages).unwrap();
        let sent = body.as_array().expect("a list of messages");
        assert_eq!(sent.len(), 7, "system + 6 turns: {body}");

        // The text-and-call assistant: content present, call attached.
        assert_eq!(sent[2]["role"], "assistant");
        assert_eq!(sent[2]["content"], "voy");
        assert_eq!(sent[2]["tool_calls"][0]["id"], "call_1");

        // The call-only assistant: content explicitly null, both calls there.
        assert_eq!(sent[4]["role"], "assistant");
        assert!(sent[4]["content"].is_null(), "{}", sent[4]);
        let ids: Vec<&str> = sent[4]["tool_calls"]
            .as_array()
            .expect("two calls")
            .iter()
            .map(|call| call["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["call_2", "call_3"]);

        // Every result carries a non-empty id, and the assistant right before
        // it offers exactly that call.
        for index in [3usize, 5, 6] {
            let result = &sent[index];
            assert_eq!(result["role"], "tool", "{result}");
            let id = result["tool_call_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| panic!("empty tool_call_id: {result}"));
            let answerable_by = sent[..index]
                .iter()
                .rev()
                .find(|message| message["role"] == "assistant")
                .and_then(|assistant| assistant["tool_calls"].as_array())
                .map(|calls| calls.iter().any(|call| call["id"] == id))
                .unwrap_or(false);
            assert!(answerable_by, "no call {id} before: {result}");
        }
    }

    #[tokio::test]
    async fn openai_body_omits_temperature_top_p_and_stop_when_nothing_declares_them() {
        // An unknown model, `test_config` (no provider-level sampling values
        // set, `ProviderConfig::default()`), and no per-request override: the
        // wire body must carry none of temperature/top_p/stop at all — the
        // old bug sent all three regardless (0.7/0.95/`<|im_end|>`).
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(test_config(base_url));

        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert!(
            body.get("temperature").is_none(),
            "temperature must be omitted, not defaulted: {body}"
        );
        assert!(
            body.get("top_p").is_none(),
            "top_p must be omitted, not defaulted: {body}"
        );
        assert!(
            body.get("stop").is_none(),
            "stop must be omitted, not defaulted to <|im_end|>: {body}"
        );
    }

    #[tokio::test]
    async fn reasoning_content_rides_back_on_prior_assistant_messages() {
        // The Chat Completions half of the round-trip: a prior assistant turn
        // that carried reasoning sends it back as `reasoning_content` on that
        // same message. Servers that do not know the field ignore it.
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let mut traced = ChatMessage::text("assistant", "hello");
        traced.reasoning_trace = Some(ReasoningTrace::Plain {
            text: "the plan is to check the cache first".into(),
        });
        let input = ChatInput {
            messages: vec![
                ChatMessage::text("user", "hi"),
                traced,
                ChatMessage::text("user", "again"),
            ],
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(
            messages[1]["reasoning_content"],
            "the plan is to check the cache first"
        );
        // The other messages are untouched.
        assert!(messages[0].get("reasoning_content").is_none());
        assert!(messages[2].get("reasoning_content").is_none());
    }

    #[tokio::test]
    async fn without_a_trace_no_reasoning_content_key_appears() {
        // Regression guard: a request with no reasoning anywhere must be
        // byte-identical to what it was before the round-trip existed.
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![
                ChatMessage::text("user", "hi"),
                ChatMessage::text("assistant", "hello"),
                ChatMessage::text("user", "again"),
            ],
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        for message in body["messages"].as_array().unwrap() {
            assert!(
                message.get("reasoning_content").is_none(),
                "no reasoning_content without a trace: {message}"
            );
        }
    }

    #[tokio::test]
    async fn preserve_off_keeps_reasoning_content_off_the_wire() {
        // The toggle governs cost: off means the prior reasoning is not sent
        // back in ANY of the three wire formats.
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let mut traced = ChatMessage::text("assistant", "hello");
        traced.reasoning_trace = Some(ReasoningTrace::Plain {
            text: "secret plan".into(),
        });
        let input = ChatInput {
            messages: vec![
                ChatMessage::text("user", "hi"),
                traced,
                ChatMessage::text("user", "again"),
            ],
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            preserve_reasoning: false,
            ..test_config(base_url)
        });
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        for message in body["messages"].as_array().unwrap() {
            assert!(message.get("reasoning_content").is_none());
        }
    }

    const OPENAI_REASONING_SSE: &str = concat!(
        r#"data: {"choices":[{"index":0,"delta":{"reasoning_content":"check the "}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{"reasoning_content":"cache first"}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{"content":"Answer"}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );

    #[tokio::test]
    async fn reasoning_deltas_are_captured_as_a_plain_trace() {
        // The capture side of the Chat Completions round-trip: the same deltas
        // rendered as `<think>` tokens are accumulated whole, and the trace
        // arrives just before Done — ready for the run loop to store on the
        // assistant message.
        let (base_url, _server) = spawn_sse_server(OPENAI_REASONING_SSE).await;
        let client = OpenAiCompatClient::new(test_config(base_url));
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;

        // Tokens render exactly as before.
        let tokens: String = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::Token { content } => Some(content.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        assert_eq!(tokens, "<think>check the cache first</think>Answer");

        // And the trace carries the whole reasoning text, not the markup.
        let trace = events
            .iter()
            .find_map(|event| match event {
                StreamEvent::Reasoning(trace) => Some(trace.clone()),
                _ => None,
            })
            .expect("a Plain trace is emitted");
        assert_eq!(
            trace,
            ReasoningTrace::Plain {
                text: "check the cache first".into()
            }
        );
    }

    /// Mistral's reasoning models answer `delta.content` as a LIST of chunks
    /// while they think (`{"type":"thinking","thinking":[{"type":"text",…}]}`),
    /// then a list carrying the closing ThinkChunk plus the first TextChunk,
    /// then a plain string (docs.mistral.ai/capabilities/reasoning, 01-12).
    /// Before this, only `reasoning_content` was read and a list `content` was
    /// silently dropped: the trace never reached the reasoning channel and the
    /// first answer chunk was lost with it.
    const MISTRAL_THINKING_SSE: &str = concat!(
        r#"data: {"choices":[{"index":0,"delta":{"content":[{"type":"thinking","thinking":[{"type":"text","text":"17*20 is 340,"}]}]}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{"content":[{"type":"thinking","thinking":[{"type":"text","text":" plus 51."}]},{"type":"text","text":"391"}]}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{"content":" times 3 is 1173."}}]}"#,
        "\n\n",
        r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );

    #[tokio::test]
    async fn mistral_thinking_chunks_reach_the_reasoning_channel_and_the_text_the_answer() {
        let (base_url, _server) = spawn_sse_server(MISTRAL_THINKING_SSE).await;
        let client = OpenAiCompatClient::new(test_config(base_url));
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "what is 17*23*3?")],
            ..Default::default()
        };
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;

        // The trace renders inside the thinking block and the answer outside it,
        // exactly as a `reasoning_content` stream does.
        let tokens: String = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::Token { content } => Some(content.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        assert_eq!(
            tokens,
            format!("{THINK_OPEN}17*20 is 340, plus 51.{THINK_CLOSE}391 times 3 is 1173.")
        );

        // The replayable artefact is the trace alone: no answer text in it.
        let trace = events
            .iter()
            .find_map(|event| match event {
                StreamEvent::Reasoning(trace) => Some(trace.clone()),
                _ => None,
            })
            .expect("the thinking list produces a Plain trace");
        assert_eq!(
            trace,
            ReasoningTrace::Plain {
                text: "17*20 is 340, plus 51.".into()
            }
        );
        assert!(matches!(
            events.last(),
            Some(StreamEvent::Done {
                finish_reason: Some(reason),
                ..
            }) if reason == "stop"
        ));
    }

    /// The documented shape of a whole (non-streamed) `message.content`: the
    /// same chunk list, with the trace and the answer as two entries. Blazer
    /// reads every provider turn through the streaming loop, so this is the
    /// parser-level guard for that shape.
    #[test]
    fn a_non_streamed_message_content_list_is_split_the_same_way() {
        let content = serde_json::json!([
            {"type": "thinking", "thinking": [{"type": "text", "text": "First, "},
                                              {"type": "text", "text": "the plan."}]},
            {"type": "text", "text": "Whale: 391."}
        ]);
        assert_eq!(
            openai_compat_content_parts(&content),
            vec![
                ContentPart::Thinking("First, the plan.".into()),
                ContentPart::Text("Whale: 391.".into()),
            ]
        );
    }

    #[test]
    fn a_plain_string_content_stays_one_piece() {
        // Nothing changes for every ordinary provider: a string is the answer,
        // and an empty one produces nothing at all.
        assert_eq!(
            openai_compat_content_parts(&serde_json::json!("Hello")),
            vec![ContentPart::Text("Hello".into())]
        );
        assert!(openai_compat_content_parts(&serde_json::json!("")).is_empty());
        assert!(openai_compat_content_parts(&serde_json::json!(null)).is_empty());
        // And a list that is only text chunks is still just the answer.
        assert_eq!(
            openai_compat_content_parts(&serde_json::json!([
                {"type": "text", "text": "one "},
                {"type": "text", "text": "two"}
            ])),
            vec![
                ContentPart::Text("one ".into()),
                ContentPart::Text("two".into())
            ]
        );
    }

    #[tokio::test]
    async fn chat_completions_preserves_gpt_5_6_max_effort_on_the_wire() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hard problem")],
            reasoning_effort: Some("max".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("gpt-5.6-sol".into()),
            ..test_config(base_url)
        });

        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert_eq!(body["reasoning_effort"], serde_json::json!("max"));
    }

    #[tokio::test]
    async fn openai_body_omits_max_tokens_when_none_declared() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };

        // test_config declares no cap (ProviderConfig::default) → key omitted.
        let client = OpenAiCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert!(
            body.get("max_tokens").is_none(),
            "max_tokens key must be omitted when nothing declares it: {body}"
        );
    }

    #[tokio::test]
    async fn openai_body_uses_per_request_max_tokens_override() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            max_tokens: Some(2_048),
            ..Default::default()
        };

        // test_config declares no cap (ProviderConfig::default) → the
        // per-request override must still be sent, winning over the absent
        // provider-level config.
        let client = OpenAiCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert_eq!(
            body["max_tokens"],
            serde_json::json!(2_048),
            "per-request ChatInput.max_tokens must override provider config: {body}"
        );
    }

    #[tokio::test]
    async fn openai_invalid_tool_arguments_fall_back_to_raw_string() {
        let (base_url, _server) = spawn_sse_server(OPENAI_BAD_ARGS_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            tools: Some(sample_tools()),
            ..Default::default()
        };

        let client = OpenAiCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let calls = match &events[0] {
            StreamEvent::ToolCalls(calls) => calls,
            other => panic!("expected ToolCalls, got {other:?}"),
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "bash");
        assert_eq!(
            calls[0].arguments,
            serde_json::Value::String("not json{".into())
        );
    }

    // ── Anthropic-compatible client ──────────────────────────────────────────

    const ANTHROPIC_TOOL_SSE: &str = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":15}}}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Reading that file."}}"#,
        "\n\n",
        "event: content_block_stop\n",
        r#"data: {"type":"content_block_stop","index":0}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_01","name":"read_file"}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"/etc/hosts\"}"}}"#,
        "\n\n",
        "event: content_block_stop\n",
        r#"data: {"type":"content_block_stop","index":1}"#,
        "\n\n",
        "event: message_delta\n",
        r#"data: {"type":"message_delta","usage":{"output_tokens":9}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n",
    );

    /// A thinking block with its `signature_delta`, then a normal text block.
    /// The signature arrives as its own delta type, AFTER the thinking text —
    /// which is why it cannot simply be read off `content_block_start`.
    const ANTHROPIC_THINKING_SSE: &str = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":10}}}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Check the file first."}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"ErUBCkYIBRgCIkDsig=="}}"#,
        "\n\n",
        "event: content_block_stop\n",
        r#"data: {"type":"content_block_stop","index":0}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Here you go."}}"#,
        "\n\n",
        "event: content_block_stop\n",
        r#"data: {"type":"content_block_stop","index":1}"#,
        "\n\n",
        "event: message_delta\n",
        r#"data: {"type":"message_delta","usage":{"output_tokens":7}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n",
    );

    #[tokio::test]
    async fn anthropic_thinking_signature_is_captured_not_dropped() {
        // Without the signature there is no way to replay the block, and
        // Anthropic refuses an assistant turn whose thinking blocks are missing
        // or altered. The parser used to render the thinking text and throw the
        // signature away, which made native tool calling on Claude a 400 on the
        // second turn.
        let (base_url, server) = spawn_sse_server(ANTHROPIC_THINKING_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let client = AnthropicCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        server.abort();

        let trace = events
            .iter()
            .find_map(|event| match event {
                StreamEvent::Reasoning(trace) => Some(trace.clone()),
                _ => None,
            })
            .expect("a thinking block must produce a reasoning trace");

        match trace {
            ReasoningTrace::Signed { blocks } => {
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].thinking, "Check the file first.");
                // Byte for byte. Any re-encoding invalidates it.
                assert_eq!(blocks[0].signature, "ErUBCkYIBRgCIkDsig==");
            }
            other => panic!("expected a Signed trace, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_stream_with_no_thinking_emits_no_reasoning_event() {
        // The regression guard: every user on the text tool protocol, and every
        // model with thinking off, must see exactly today's event sequence.
        let (base_url, server) = spawn_sse_server(ANTHROPIC_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let client = AnthropicCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        server.abort();

        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::Reasoning(_))),
            "no thinking block means no reasoning event: {events:?}"
        );
    }

    const ANTHROPIC_PLAIN_SSE: &str = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":3}}}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi there"}}"#,
        "\n\n",
        "event: content_block_stop\n",
        r#"data: {"type":"content_block_stop","index":0}"#,
        "\n\n",
        "event: message_delta\n",
        r#"data: {"type":"message_delta","usage":{"output_tokens":4}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n",
    );

    /// Anthropic is the provider that spells the split out: `input_tokens` is
    /// only the fresh part, and the cache arrives on its own two fields. The
    /// prompt total keeps summing the three (on a long session most of the
    /// context is cache), but the sum alone would leave `cost.rs` pricing the
    /// whole prompt at the fresh rate.
    #[tokio::test]
    async fn anthropic_reports_its_cache_split_before_done() {
        let (base_url, server) = spawn_sse_server(ANTHROPIC_CACHED_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let client = AnthropicCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        server.abort();

        let done_index = events
            .iter()
            .position(|event| matches!(event, StreamEvent::Done { .. }))
            .unwrap_or_else(|| panic!("a stream must end in Done: {events:?}"));
        let (read, written) = events[..done_index]
            .iter()
            .rev()
            .find_map(|event| match event {
                StreamEvent::CacheUsage { read, written } => Some((*read, *written)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("anthropic said where the prompt came from: {events:?}"));
        assert_eq!((read, written), (Some(900), Some(60)));

        let StreamEvent::Done {
            tokens_evaluated, ..
        } = events[done_index]
        else {
            unreachable!("just matched it");
        };
        assert_eq!(tokens_evaluated, 963);
    }

    const ANTHROPIC_CACHED_SSE: &str = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":3,"cache_read_input_tokens":900,"cache_creation_input_tokens":60}}}"#,
        "\n\n",
        "event: content_block_start\n",
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        "event: content_block_delta\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi there"}}"#,
        "\n\n",
        "event: content_block_stop\n",
        r#"data: {"type":"content_block_stop","index":0}"#,
        "\n\n",
        "event: message_delta\n",
        r#"data: {"type":"message_delta","usage":{"output_tokens":4}}"#,
        "\n\n",
        "event: message_stop\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n",
    );

    #[tokio::test]
    async fn anthropic_tools_are_sent_and_tool_use_blocks_accumulate() {
        let (base_url, server) = spawn_sse_server(ANTHROPIC_TOOL_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![
                ChatMessage::text("user", "hi"),
                ChatMessage::assistant_tool_calls(
                    "Sure.",
                    vec![NativeToolCall {
                        id: "toolu_prev".into(),
                        name: "read_file".into(),
                        arguments: serde_json::json!({"path": "/a"}),
                    }],
                ),
                ChatMessage::tool_result("toolu_prev", "file contents"),
            ],
            tools: Some(sample_tools()),
            ..Default::default()
        };

        let client = AnthropicCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;

        // Text token first, then the assembled tool call right before Done.
        assert_eq!(
            events.len(),
            3,
            "expected Token + ToolCalls + Done: {events:?}"
        );
        match &events[0] {
            StreamEvent::Token { content } => assert_eq!(content, "Reading that file."),
            other => panic!("expected Token, got {other:?}"),
        }
        let calls = match &events[1] {
            StreamEvent::ToolCalls(calls) => calls,
            other => panic!("expected ToolCalls, got {other:?}"),
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "toolu_01");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(
            calls[0].arguments,
            serde_json::json!({"path": "/etc/hosts"})
        );
        match &events[2] {
            StreamEvent::Done {
                tokens_evaluated,
                tokens_predicted,
                ..
            } => {
                assert_eq!(*tokens_evaluated, 15);
                assert_eq!(*tokens_predicted, 9);
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // Request body: input_schema tools and content-block tool turns.
        let body = captured_body(server).await;
        let tools = body["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "read_file");
        assert_eq!(tools[0]["description"], "Read a file");
        assert_eq!(tools[0]["input_schema"]["type"], "object");

        let messages = body["messages"].as_array().unwrap();
        // Plain turns keep the bare string content form.
        assert_eq!(messages[0]["content"], "hi");
        let assistant_blocks = messages[1]["content"]
            .as_array()
            .expect("assistant content blocks");
        assert_eq!(
            assistant_blocks[0],
            serde_json::json!({"type": "text", "text": "Sure."})
        );
        assert_eq!(assistant_blocks[1]["type"], "tool_use");
        assert_eq!(assistant_blocks[1]["id"], "toolu_prev");
        assert_eq!(assistant_blocks[1]["name"], "read_file");
        assert_eq!(
            assistant_blocks[1]["input"],
            serde_json::json!({"path": "/a"})
        );
        // Tool results travel as a user message with tool_result blocks.
        assert_eq!(messages[2]["role"], "user");
        let result_blocks = messages[2]["content"]
            .as_array()
            .expect("tool_result blocks");
        assert_eq!(result_blocks[0]["type"], "tool_result");
        assert_eq!(result_blocks[0]["tool_use_id"], "toolu_prev");
        assert_eq!(result_blocks[0]["content"], "file contents");
    }

    #[tokio::test]
    async fn anthropic_body_without_tools_keeps_legacy_shape() {
        let (base_url, server) = spawn_sse_server(ANTHROPIC_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };

        // Declared cap → sent exactly as before.
        let client = AnthropicCompatClient::new(ProviderConfig {
            max_tokens: Some(4_096),
            ..test_config(base_url)
        });
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;

        assert_eq!(events.len(), 2, "expected Token + Done: {events:?}");
        match &events[0] {
            StreamEvent::Token { content } => assert_eq!(content, "Hi there"),
            other => panic!("expected Token, got {other:?}"),
        }
        assert!(matches!(events[1], StreamEvent::Done { .. }));

        let body = captured_body(server).await;
        assert!(body.get("tools").is_none(), "no tools key without tools");
        assert_eq!(
            body["max_tokens"],
            serde_json::json!(4_096),
            "declared max_tokens is sent as before"
        );
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"], "hi");
    }

    #[tokio::test]
    async fn anthropic_body_omits_max_tokens_when_none_declared() {
        let (base_url, server) = spawn_sse_server(ANTHROPIC_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };

        // test_config declares no cap (ProviderConfig::default) → key omitted,
        // no fallback: the API applies its own ceiling.
        let client = AnthropicCompatClient::new(test_config(base_url));
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert!(
            body.get("max_tokens").is_none(),
            "max_tokens key must be omitted when nothing declares it: {body}"
        );
    }

    #[tokio::test]
    async fn anthropic_preserve_off_still_sends_blocks_on_a_native_tools_request() {
        // The hard exception, request-level: with native tools, preserve off is
        // NOT an option — the API refuses an assistant tool_use message that
        // lacks its thinking blocks. The blocks travel anyway.
        let (base_url, server) = spawn_sse_server(ANTHROPIC_PLAIN_SSE).await;
        let mut traced = ChatMessage::assistant_tool_calls(
            "Reading it.",
            vec![NativeToolCall {
                id: "toolu_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "/a"}),
            }],
        );
        traced.reasoning_trace = Some(ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: "I should read the file.".into(),
                signature: "sig-abc==".into(),
                redacted_data: None,
            }],
        });
        let input = ChatInput {
            messages: vec![traced],
            tools: Some(sample_tools()),
            ..Default::default()
        };
        let client = AnthropicCompatClient::new(ProviderConfig {
            preserve_reasoning: false,
            ..test_config(base_url)
        });
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert_eq!(body["tools"].as_array().unwrap().len(), 2);
        let blocks = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "thinking", "blocks must lead the turn");
        assert_eq!(blocks[0]["thinking"], "I should read the file.");
        assert_eq!(
            blocks[0]["signature"], "sig-abc==",
            "the signature travels byte-identical even with preserve off"
        );
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[2]["type"], "tool_use");
    }

    #[tokio::test]
    async fn anthropic_preserve_off_without_tools_drops_the_blocks() {
        // The cost saving actually exists where the exception does not apply:
        // text-tool (or tool-less) Anthropic turns skip the replay entirely.
        let (base_url, server) = spawn_sse_server(ANTHROPIC_PLAIN_SSE).await;
        let mut traced = ChatMessage::text("assistant", "Hello.");
        traced.reasoning_trace = Some(ReasoningTrace::Signed {
            blocks: vec![SignedThinkingBlock {
                thinking: "I should check first.".into(),
                signature: "sig-abc==".into(),
                redacted_data: None,
            }],
        });
        let input = ChatInput {
            messages: vec![traced],
            ..Default::default()
        };
        let client = AnthropicCompatClient::new(ProviderConfig {
            preserve_reasoning: false,
            ..test_config(base_url)
        });
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert_eq!(
            body["messages"][0]["content"], "Hello.",
            "off: the turn goes back to the bare string"
        );
    }

    // ── Raw passthrough (extra_body / extra_headers) ─────────────────────────

    #[test]
    fn merge_extra_body_inserts_unmanaged_keys_verbatim() {
        let mut body = serde_json::json!({"model": "m", "temperature": 0.2});
        merge_extra_body(
            &mut body,
            Some(&serde_json::json!({
                "seed": 42,
                "nested": {"camelKey": [1, {"deep": true}]},
            })),
        );
        assert_eq!(body["seed"], serde_json::json!(42));
        assert_eq!(
            body["nested"],
            serde_json::json!({"camelKey": [1, {"deep": true}]}),
            "nested values pass through untouched"
        );
    }

    #[test]
    fn merge_extra_body_drops_managed_keys_even_when_absent_from_the_body() {
        // FIXES the invariant: raw passthrough can NEVER rewire
        // reasoning/thinking/cache behavior, not even when the managed key
        // is not in the body yet.
        let mut body = serde_json::json!({"model": "m"});
        merge_extra_body(
            &mut body,
            Some(&serde_json::json!({
                "reasoning": {"effort": "low"},
                "reasoning_effort": "low",
                "thinking": {"type": "enabled"},
                "output_config": {"effort": "low"},
                "generationConfig": {"thinkingConfig": {}},
                "cache_control": {"type": "ephemeral"},
                "chat_template_kwargs": {"enable_thinking": false},
                "unrelated": "kept",
            })),
        );
        for key in [
            "reasoning",
            "reasoning_effort",
            "thinking",
            "output_config",
            "generationConfig",
            "cache_control",
            "chat_template_kwargs",
        ] {
            assert!(
                body.get(key).is_none(),
                "managed key '{key}' must be dropped"
            );
        }
        assert_eq!(body["unrelated"], "kept");
    }

    #[test]
    fn a_relayed_stream_options_never_reaches_the_responses_endpoint() {
        // A TUI in server mode sends a Chat Completions body with
        // `stream_options.include_usage`; the relay hands its raw keys on as
        // extra_body. The Responses endpoint (the ChatGPT subscription) does
        // not know the key and answered every turn with a 400. The chat path
        // sets the key itself, so passthrough never needs to.
        let mut body = serde_json::json!({"model": "m", "input": [], "stream": true});
        merge_extra_body(
            &mut body,
            Some(&serde_json::json!({"stream_options": {"include_usage": true}})),
        );
        assert!(
            body.get("stream_options").is_none(),
            "stream_options is managed by blazer and must not pass through"
        );
    }

    #[test]
    fn merge_extra_body_explicit_body_values_win() {
        let mut body = serde_json::json!({"model": "m", "temperature": 0.2});
        merge_extra_body(
            &mut body,
            Some(&serde_json::json!({"temperature": 0.99, "model": "other"})),
        );
        assert_eq!(body["temperature"], serde_json::json!(0.2));
        assert_eq!(body["model"], "m");
    }

    #[test]
    fn merge_extra_body_respects_a_deliberate_temperature_omission() {
        // The Responses client leaves `temperature` out of a reasoning request
        // on purpose — the model rejects it. Raw passthrough must not undo that
        // decision just because the key looks absent; otherwise a `temperature`
        // in provider_options turns every reasoning turn into a 400.
        let mut body = serde_json::json!({
            "model": "gpt-5",
            "reasoning": {"effort": "high", "summary": "auto"},
        });
        merge_extra_body(
            &mut body,
            Some(&serde_json::json!({"temperature": 0.7, "seed": 42})),
        );
        assert!(
            body.get("temperature").is_none(),
            "a deliberate omission must survive passthrough: {body}"
        );
        // Unmanaged keys still pass through in the same call.
        assert_eq!(body["seed"], serde_json::json!(42));
    }

    // ── Model listing URLs ───────────────────────────────────────────────────

    #[test]
    fn a_base_naming_the_endpoint_is_not_given_a_version_segment() {
        // The ChatGPT subscription's base IS a full path. Appending `/v1/models`
        // built `.../responses/v1/models`, a route that exists nowhere and
        // answered 403 with an HTML page — which reads as an authorization
        // failure and sent the whole investigation the wrong way.
        assert!(
            openai_compat_models_url("https://chatgpt.com/backend-api/codex/responses")
                .unwrap()
                .starts_with("https://chatgpt.com/backend-api/codex/models?"),
            "the endpoint path replaces the base, it is not appended to it"
        );
    }

    #[test]
    fn the_chatgpt_models_url_carries_the_required_client_version() {
        // Without it the endpoint answers 400; with one too low it answers
        // `{"models":[]}`, which looks like an account with no access.
        let url =
            openai_compat_models_url("https://chatgpt.com/backend-api/codex/responses").unwrap();
        assert!(
            url.contains("client_version="),
            "the gate is in the query: {url}"
        );
    }

    #[test]
    fn the_chatgpt_model_shape_is_read_and_ranked() {
        // `models[].slug`, not `data[].id`. With only `data` this parsed
        // cleanly into nothing and reported "provider returned no models" on
        // an account serving seven.
        let body = serde_json::json!({"models": [
            {"slug": "gpt-5.5", "visibility": "list", "priority": 12},
            {"slug": "gpt-reserve", "visibility": "hide", "priority": 3},
            {"slug": "gpt-6-astra", "visibility": "list", "priority": 1},
            {"slug": "gpt-5.6-luna", "visibility": "list", "priority": 8},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let mut listed: Vec<&ChatGptModelEntry> = parsed
            .models
            .iter()
            .filter(|entry| entry.visibility.as_deref() != Some("hide"))
            .collect();
        listed.sort_by_key(|entry| entry.priority.unwrap_or(i64::MAX));
        let slugs: Vec<&str> = listed.iter().map(|entry| entry.slug.as_str()).collect();

        assert_eq!(
            slugs,
            vec!["gpt-6-astra", "gpt-5.6-luna", "gpt-5.5"],
            "ranked by the endpoint's own priority, internals dropped"
        );
    }

    #[test]
    fn the_served_context_is_read_not_the_models_maximum() {
        // Measured 2026-09-11: context_window 272000, max_context_window
        // 872000. The larger number is what the model can do on some other
        // plan. Taking it would let a conversation grow three times past what
        // this account may send, and the failure would land mid-task.
        let body = serde_json::json!({"models": [
            {"slug": "gpt-5.6-luna", "visibility": "list", "priority": 8,
             "context_window": 272000, "max_context_window": 872000},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let entry = &parsed.models[0];

        assert_eq!(entry.context_window, Some(272_000));
        assert_eq!(entry.max_context_window, Some(872_000));
    }

    #[test]
    fn openrouters_context_length_is_the_models_window() {
        // OpenRouter's /models carries `context_length` per entry. It was
        // ignored, so a model newer than the catalogue (muse-ember-1.1, 1M,
        // 08-12) got the provider's flat 16 384 and the web compacted the
        // conversation after a "hola".
        let body = serde_json::json!({"data": [
            {"id": "meta/muse-ember-1.1:free", "context_length": 1048576},
            {"id": "some/model", "context_length": null},
            {"id": "other/model"},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let ModelListing { models, contexts, .. } = model_listing(parsed);

        assert_eq!(models, vec!["meta/muse-ember-1.1:free", "some/model", "other/model"]);
        assert_eq!(contexts.get("meta/muse-ember-1.1:free"), Some(&1_048_576));
        assert_eq!(contexts.len(), 1, "no number, no window");
    }

    #[test]
    fn a_refusal_says_when_no_key_was_sent() {
        let with = |name: &str| vec![(name.to_string(), "x".to_string())];
        assert!(no_key_note(401, " ", &[]).contains("No key was sent"));
        assert!(no_key_note(403, "", &with("HTTP-Referer")).contains("No se envió ninguna clave"));
        assert_eq!(no_key_note(401, "sk-wrong", &[]), "", "the provider names a bad key");
        assert_eq!(no_key_note(401, "", &with("api-key")), "", "signed in with a header of its own");
        assert_eq!(no_key_note(429, "", &[]), "");
        // The note must not change how the failure is classified.
        let said = format!(
            "{}{}",
            normalize_http_error_impl(401, "No cookie auth credentials found"),
            no_key_note(401, "", &[])
        );
        assert_eq!(
            crate::provider_error::classify(None, &said),
            crate::provider_error::ProviderErrorKind::Auth
        );
    }

    #[test]
    fn llama_cpp_window_is_the_one_it_runs_with_not_the_one_it_was_trained_for() {
        let body = serde_json::json!({"data": [
            {"id": "local", "meta": {"n_ctx": 32768, "n_ctx_train": 1048576}},
            {"id": "older", "meta": {"n_ctx_train": 1048576}},
            {"id": "foreign", "meta": "words"},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let ModelListing { models, contexts, .. } = model_listing(parsed);

        assert_eq!(models.len(), 3);
        assert_eq!(contexts.get("local"), Some(&32_768));
        assert_eq!(contexts.len(), 1, "what the weights could hold is not a window");
    }

    #[test]
    fn openrouter_declares_what_each_model_takes_and_supports() {
        // OpenRouter's public /models for Ember (08-12): five inputs, tools and
        // reasoning. Blazer read only the window and painted an eye alone.
        let body = serde_json::json!({"data": [
            {"id": "meta/muse-ember-1.1:free", "context_length": 1048576,
             "architecture": {"input_modalities": ["text", "image", "video", "file", "audio"]},
             "supported_parameters": ["include_reasoning", "reasoning", "reasoning_effort",
                                      "response_format", "tools", "tool_choice"]},
            {"id": "plain/model", "architecture": {"input_modalities": ["text"]},
             "supported_parameters": ["max_tokens"]},
            {"id": "bare/model"},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let listing = model_listing(parsed);

        let ember = &listing.declared["meta/muse-ember-1.1:free"];
        assert_eq!(
            ember.input_modalities.as_deref(),
            Some(&["text", "image", "video", "file", "audio"].map(String::from)[..])
        );
        assert_eq!(ember.tool_call, Some(true));
        assert_eq!(ember.reasoning, Some(true));

        let plain = &listing.declared["plain/model"];
        assert_eq!(plain.tool_call, Some(false), "a parameter list without tools says no");
        assert_eq!(plain.reasoning, Some(false));

        assert!(!listing.declared.contains_key("bare/model"), "nothing declared, nothing kept");
        assert_eq!(listing.models.len(), 3);
    }

    #[test]
    fn openrouter_says_what_each_model_produces() {
        // `architecture.output_modalities` is the only place a provider says
        // one of its models paints instead of talking: nano-banana-3 answers
        // `["image","text"]` (live, 08-12). Blazer read the inputs and the
        // parameters but not this, so the chat picker offered an image
        // generator as a chat model.
        let body = serde_json::json!({"data": [
            {"id": "google/gemini-nano-banana-3",
             "architecture": {"input_modalities": ["image", "text"],
                              "output_modalities": ["image", "text"]}},
            {"id": "openai/gpt-5.4",
             "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]}},
            {"id": "no/architecture"},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let listing = model_listing(parsed);

        let painter = &listing.declared["google/gemini-nano-banana-3"];
        assert_eq!(
            painter.output_modalities.as_deref(),
            Some(&["image", "text"].map(String::from)[..])
        );
        assert_eq!(
            painter
                .output_modalities
                .as_deref()
                .and_then(crate::llm::ModelKind::from_output_modalities),
            Some(crate::llm::ModelKind::Image),
            "what it produces is what it is"
        );
        assert_eq!(
            listing.declared["openai/gpt-5.4"].output_modalities.as_deref(),
            Some(&["text"].map(String::from)[..]),
            "text only is still a declaration"
        );
        assert!(
            !listing.declared.contains_key("no/architecture"),
            "nothing declared, nothing kept"
        );
    }

    #[test]
    fn mistral_declares_its_capabilities_per_model() {
        // Mistral's own /v1/models (example JSON, not a live call): each model
        // carries `capabilities` and `max_context_length`. mistral-5-flash
        // (17-12-2026) was unknown to the catalogue, so Blazer talked to it in
        // text mode and the turn ended as if the model had finished when it
        // tried to call a tool.
        let body = serde_json::json!({"data": [
            {"id": "mistral-5-flash", "object": "model", "created": 1767225600,
             "owned_by": "mistralai", "max_context_length": 262144,
             "capabilities": {"completion_chat": true, "completion_fim": false,
                              "function_calling": true, "vision": true,
                              "classification": false, "moderation": false}},
            {"id": "magistral-reasoning", "max_context_length": 131072,
             "capabilities": {"completion_chat": true, "function_calling": true,
                              "vision": false, "reasoning": true}},
            {"id": "bare/model"},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let listing = model_listing(parsed);

        assert_eq!(listing.models.len(), 3, "the whole list survives");
        assert_eq!(listing.contexts.get("mistral-5-flash"), Some(&262_144));
        assert_eq!(listing.contexts.get("magistral-reasoning"), Some(&131_072));

        let flash = &listing.declared["mistral-5-flash"];
        assert_eq!(
            flash.tool_call,
            Some(true),
            "function_calling means native tool calling"
        );
        assert_eq!(
            flash.input_modalities.as_deref(),
            Some(&["text", "image"].map(String::from)[..]),
            "vision means it takes text and image"
        );
        assert_eq!(flash.reasoning, None, "nothing declared about reasoning");

        let reasoning = &listing.declared["magistral-reasoning"];
        assert_eq!(reasoning.reasoning, Some(true), "reasoning when declared");
        assert_eq!(
            reasoning.input_modalities.as_deref(),
            Some(&["text"].map(String::from)[..]),
            "vision: false declares a text-only model"
        );

        assert!(
            !listing.declared.contains_key("bare/model"),
            "nothing declared, nothing kept"
        );
    }

    #[test]
    fn a_foreign_capabilities_shape_never_breaks_the_whole_list() {
        // llama.cpp sends `capabilities` as a LIST of words next to its
        // OpenAI `data`; other servers send who-knows-what. Read leniently: a
        // shape this code does not know declares nothing, and one foreign
        // entry never fails the list.
        let body = serde_json::json!({"data": [
            {"id": "ornith-1.5-35b", "capabilities": ["completion", "multimodal"]},
            {"id": "weird/model", "capabilities": "chat"},
            {"id": "num/model", "capabilities": 42},
            {"id": "ok/model", "capabilities": {"function_calling": true}},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let listing = model_listing(parsed);

        assert_eq!(listing.models.len(), 4, "no entry may fail the list");
        assert!(!listing.declared.contains_key("ornith-1.5-35b"));
        assert!(!listing.declared.contains_key("weird/model"));
        assert!(!listing.declared.contains_key("num/model"));
        assert_eq!(listing.declared["ok/model"].tool_call, Some(true));
    }

    #[test]
    fn openrouters_own_words_beat_mistral_capabilities() {
        // `supported_parameters` and `architecture` mandate when they speak:
        // an entry carrying both vocabularies is read by OpenRouter's words.
        let body = serde_json::json!({"data": [
            {"id": "both/model", "context_length": 12345, "max_context_length": 999999,
             "architecture": {"input_modalities": ["text"]},
             "supported_parameters": ["max_tokens"],
             "capabilities": {"function_calling": true, "vision": true, "reasoning": true}},
        ]})
        .to_string();

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let listing = model_listing(parsed);

        let both = &listing.declared["both/model"];
        assert_eq!(
            both.tool_call,
            Some(false),
            "a parameter list without tools says no"
        );
        assert_eq!(both.reasoning, Some(false));
        assert_eq!(
            both.input_modalities.as_deref(),
            Some(&["text"].map(String::from)[..]),
            "architecture beats capabilities.vision"
        );
        assert_eq!(
            listing.contexts.get("both/model"),
            Some(&12_345),
            "context_length beats max_context_length"
        );
    }

    #[test]
    fn a_models_kind_comes_from_what_it_produces() {
        use crate::llm::ModelKind;

        let outputs = |list: &[&str]| list.iter().map(|name| name.to_string()).collect::<Vec<_>>();

        assert_eq!(
            ModelKind::from_output_modalities(&outputs(&["image", "text"])),
            Some(ModelKind::Image)
        );
        assert_eq!(
            ModelKind::from_output_modalities(&outputs(&["text", "video"])),
            Some(ModelKind::Video)
        );
        assert_eq!(
            ModelKind::from_output_modalities(&outputs(&["text", "audio"])),
            Some(ModelKind::Speech)
        );
        assert_eq!(
            ModelKind::from_output_modalities(&outputs(&["text"])),
            None,
            "text in, text out is a chat model and needs no announcement"
        );
        assert_eq!(ModelKind::from_output_modalities(&[]), None);
    }

    // A model that only listens is not a chat model: a whisper receives audio
    // and produces text, so «text out» alone filed it with the ones that talk
    // and the chat picker offered it (08-12). The type comes from what the
    // model DECLARES it takes and produces, never from its id.
    #[test]
    fn a_model_that_only_takes_audio_and_writes_text_transcribes() {
        use crate::llm::ModelKind;

        let list = |items: &[&str]| items.iter().map(|name| name.to_string()).collect::<Vec<_>>();

        assert_eq!(
            ModelKind::from_declared_modalities(Some(&list(&["audio"])), Some(&list(&["text"]))),
            Some(ModelKind::Transcription),
            "audio in, text out: it transcribes"
        );
        assert_eq!(
            ModelKind::from_declared_modalities(
                Some(&list(&["audio", "text"])),
                Some(&list(&["text"])),
            ),
            None,
            "one that also reads text can talk, and chat needs no announcement"
        );
        assert_eq!(
            ModelKind::from_declared_modalities(Some(&list(&["audio"])), None),
            None,
            "no word on what it produces is not a word for «text»"
        );
        assert_eq!(
            ModelKind::from_declared_modalities(
                Some(&list(&["audio"])),
                Some(&list(&["image", "text"])),
            ),
            Some(ModelKind::Image),
            "what it produces still decides first"
        );
        assert_eq!(
            ModelKind::from_declared_modalities(Some(&list(&["audio"])), Some(&list(&["audio"]))),
            Some(ModelKind::Speech)
        );
        assert_eq!(
            ModelKind::from_declared_modalities(None, Some(&list(&["text"]))),
            None
        );
        assert_eq!(
            ModelKind::from_declared_modalities(Some(&list(&["audio"])), Some(&list(&[]))),
            None,
            "an empty output list says nothing"
        );
        assert_eq!(
            ModelKind::from_declared_modalities(Some(&list(&[])), Some(&list(&["text"]))),
            None,
            "the same for its inputs"
        );
    }

    #[test]
    fn llama_cpps_list_parses_despite_its_ollama_style_models_array() {
        // Exact shape of llama-server's /v1/models (live, 2026-11-27): the
        // OpenAI `data` list AND an Ollama-style `models` list with `name`, no
        // `slug`. Reading `models` as the ChatGPT shape failed the whole body
        // ("missing field slug"), so the web's model list for a local
        // llama.cpp always said «No se pudo cargar la lista de modelos».
        let body = r#"{"models":[{"name":"ornith-1.5-35b","model":"ornith-1.5-35b","modified_at":"","size":"","digest":"","type":"model","description":"","tags":[""],"capabilities":["completion","multimodal"],"parameters":"","details":{"parent_model":"","format":"gguf","family":"","families":[""],"parameter_size":"","quantization_level":""}}],"object":"list","data":[{"id":"ornith-1.5-35b","aliases":["ornith-1.5-35b"],"tags":[],"object":"model","created":1795743419,"owned_by":"llamacpp","meta":{"vocab_type":2,"n_vocab":248320,"n_ctx":262144,"n_ctx_train":262144,"n_embd":2048,"n_params":35505251456,"size":21702472192}}]}"#;

        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(body).unwrap();

        assert_eq!(parsed.data.len(), 1);
        assert_eq!(parsed.data[0].id, "ornith-1.5-35b");
        assert!(
            parsed.models.is_empty(),
            "entries without a slug are skipped, not fatal"
        );
    }

    #[test]
    fn a_models_list_mixing_shapes_keeps_only_the_chatgpt_entries() {
        let body = serde_json::json!({"models": [
            {"slug": "gpt-5.5", "visibility": "list"},
            {"name": "not-chatgpt"},
            "a bare string",
        ]})
        .to_string();
        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();
        let slugs: Vec<&str> = parsed.models.iter().map(|e| e.slug.as_str()).collect();
        assert_eq!(slugs, vec!["gpt-5.5"]);
    }

    #[test]
    fn the_openai_shape_still_parses_unchanged() {
        let body = serde_json::json!({"data": [{"id": "kimi-k2"}]}).to_string();
        let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body).unwrap();

        assert_eq!(parsed.data.len(), 1);
        assert!(parsed.models.is_empty());
    }

    #[test]
    fn an_ordinary_base_still_gets_its_version_segment() {
        assert_eq!(
            openai_compat_models_url("https://opencode.ai/zen").unwrap(),
            "https://opencode.ai/zen/v1/models"
        );
        assert_eq!(
            openai_compat_models_url("https://opencode.ai/zen/v1").unwrap(),
            "https://opencode.ai/zen/v1/models"
        );
    }

    #[test]
    fn the_official_plan_endpoint_lists_its_models_on_the_api_root() {
        // `https://api.openai.com/v1/responses` is the plan's endpoint (lote
        // 86), and its list lives one level up. Appending blindly would build
        // `.../responses/v1/models`, which is a route nowhere. It must not get
        // Codex's `client_version` query either: that one is `chatgpt.com`'s.
        assert_eq!(
            openai_compat_models_url("https://api.openai.com/v1/responses").unwrap(),
            "https://api.openai.com/v1/models"
        );
    }

    #[test]
    fn a_trailing_slash_does_not_change_the_answer() {
        assert_eq!(
            openai_compat_models_url("https://chatgpt.com/backend-api/codex/responses/").unwrap(),
            openai_compat_models_url("https://chatgpt.com/backend-api/codex/responses").unwrap()
        );
    }

    #[test]
    fn an_empty_base_is_refused_rather_than_building_a_bare_path() {
        assert!(openai_compat_models_url("   ").is_err());
    }

    // ── OpenCode Go session header ───────────────────────────────────────────
    // OpenCode announced 2026-09-03 that requests without `x-opencode-session`
    // may error from 09/06. These pin the policy: present for OpenCode, absent
    // for everyone else, stable per conversation, and never over a user's own.

    fn session_header_of(req: reqwest::RequestBuilder) -> Option<String> {
        req.build()
            .unwrap()
            .headers()
            .get(OPENCODE_SESSION_HEADER)
            .map(|value| value.to_str().unwrap().to_string())
    }

    fn opencode_header(url: &str, session: Option<&str>) -> Option<String> {
        session_header_of(apply_opencode_session_header(
            reqwest::Client::new().post(url),
            url,
            session,
            &[],
        ))
    }

    #[test]
    fn opencode_endpoints_are_matched_by_host_not_by_substring() {
        assert!(is_opencode_endpoint(
            "https://opencode.ai/zen/go/v1/responses"
        ));
        assert!(is_opencode_endpoint("https://opencode.ai/zen/go/v1"));
        // A path move must not switch the header off.
        assert!(is_opencode_endpoint(
            "https://opencode.ai/zen/go/v2/messages"
        ));
        assert!(is_opencode_endpoint("https://api.opencode.ai/v1"));
        // Case and port are not a way around the match.
        assert!(is_opencode_endpoint("https://OpenCode.AI:443/zen/go/v1"));

        // Everyone else: this identifier is OpenCode's and nobody else's.
        assert!(!is_opencode_endpoint("https://api.anthropic.com/v1"));
        assert!(!is_opencode_endpoint("https://api.cerebras.ai/v1"));
        assert!(!is_opencode_endpoint("http://127.0.0.1:8080/v1"));
        assert!(!is_opencode_endpoint("http://localhost:11434/v1"));
        // Lookalike hosts must not match: no leading dot, no suffix trick.
        assert!(!is_opencode_endpoint("https://notopencode.ai/v1"));
        assert!(!is_opencode_endpoint("https://opencode.ai.evil.com/v1"));
        // Userinfo comes FIRST: this is a request to evil.com.
        assert!(!is_opencode_endpoint("https://opencode.ai@evil.com/v1"));
        // And the host must not be read out of the path or query.
        assert!(!is_opencode_endpoint(
            "https://evil.com/?to=opencode.ai/zen/"
        ));
    }

    #[test]
    fn opencode_gets_the_session_header_and_other_providers_do_not() {
        assert_eq!(
            opencode_header(
                "https://opencode.ai/zen/go/v1/chat/completions",
                Some("sess-a")
            ),
            Some("sess-a".to_string()),
        );
        // Not on anyone else's wire.
        assert_eq!(
            opencode_header("https://api.anthropic.com/v1/messages", Some("sess-a")),
            None,
        );
        assert_eq!(
            opencode_header("http://127.0.0.1:8080/v1/chat/completions", Some("sess-a")),
            None,
        );
    }

    #[test]
    fn the_session_header_is_stable_within_a_session_and_differs_across_sessions() {
        let url = "https://opencode.ai/zen/go/v1/chat/completions";
        // Stable: the same conversation asks twice and gets one cache key.
        assert_eq!(
            opencode_header(url, Some("sess-a")),
            opencode_header(url, Some("sess-a"))
        );
        // Distinct: two conversations must not share a cache key.
        assert_ne!(
            opencode_header(url, Some("sess-a")),
            opencode_header(url, Some("sess-b"))
        );
    }

    #[test]
    fn a_user_supplied_session_header_is_never_overwritten() {
        let url = "https://opencode.ai/zen/go/v1/chat/completions";
        let mine = vec![(
            "X-OpenCode-Session".to_string(),
            "pinned-by-user".to_string(),
        )];
        // Our value is not added on top of theirs...
        assert_eq!(
            opencode_session_header(url, Some("sess-a"), &mine),
            None,
            "a value pinned through provider_options outranks ours",
        );
        // ...and end to end, theirs is the one on the wire.
        let req = apply_extra_headers(reqwest::Client::new().post(url), &mine);
        let req = apply_opencode_session_header(req, url, Some("sess-a"), &mine);
        assert_eq!(session_header_of(req), Some("pinned-by-user".to_string()));
    }

    #[test]
    fn a_request_with_no_known_session_still_sends_a_usable_header() {
        // The 09/06 rule is about the header being PRESENT. A caller that
        // cannot name its session (one-shot helper, relay) must not send none.
        let url = "https://opencode.ai/zen/go/v1/chat/completions";
        let first = opencode_header(url, None).expect("a fallback header is sent");
        assert!(!first.is_empty());
        // Stable for the life of the process, so it is still a usable key.
        assert_eq!(Some(first), opencode_header(url, Some("   ")));
    }

    #[test]
    fn a_session_id_that_is_illegal_in_a_header_is_hashed_not_dropped() {
        // Session ids are only ever validated as filesystem-safe, so one can
        // hold bytes no header may carry. It must still produce a value, and
        // the same value every time for that conversation.
        let url = "https://opencode.ai/zen/go/v1/chat/completions";
        let weird = "sesión con espacios\ny salto";
        let value = opencode_header(url, Some(weird)).expect("hashed, not dropped");
        assert!(
            value.chars().all(|c| c.is_ascii_hexdigit()),
            "value: {value}"
        );
        assert_eq!(Some(value), opencode_header(url, Some(weird)));
        // Still distinct from another conversation.
        assert_ne!(
            opencode_header(url, Some(weird)),
            opencode_header(url, Some("otra sesión ñ"))
        );
    }

    #[test]
    fn apply_extra_headers_skips_managed_headers_and_applies_the_rest() {
        let built = apply_extra_headers(
            reqwest::Client::new().post("http://localhost/"),
            &[
                ("authorization".into(), "Bearer raw-override".into()),
                ("content-type".into(), "text/plain".into()),
                ("x-api-key".into(), "raw-key".into()),
                ("OpenAI-Organization".into(), "org-1".into()),
            ],
        )
        .build()
        .unwrap();
        // Managed headers are NOT applied from the raw layer…
        assert!(built.headers().get("authorization").is_none());
        assert!(built.headers().get("content-type").is_none());
        assert!(built.headers().get("x-api-key").is_none());
        // …everything else is.
        assert_eq!(built.headers().get("openai-organization").unwrap(), "org-1");
    }

    #[tokio::test]
    async fn passthrough_extra_body_and_headers_reach_the_wire_guarded() {
        let (base_url, server) = spawn_sse_server_full(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            extra_body: Some(serde_json::json!({
                "seed": 42,
                "collision": "request",       // request-level beats provider-level
                "temperature": 0.99,          // explicit body value beats both
                "reasoning": {"effort": "low"} // managed → dropped
            })),
            // Set so the OpenCode plumbing actually runs on this request; the
            // assertion below is that it declines to fire off-host.
            session_id: Some("wire-session".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            // Explicit provider-level value: no config default exists anymore
            // (see `resolve_sampling`), so this is what stands in for "the
            // provider actually declared one" in this test.
            temperature: Some(0.7),
            extra_headers: vec![
                ("X-Custom".into(), "yes".into()),
                ("authorization".into(), "Bearer raw-override".into()),
            ],
            extra_body: Some(serde_json::json!({
                "provider_level": true,
                "collision": "provider",
            })),
            ..test_config(base_url)
        });

        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let (head, raw) = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("server timed out")
            .expect("server task panicked");
        let body: serde_json::Value = serde_json::from_str(&raw).unwrap();

        // extra_body reaches the wire, guarded:
        assert_eq!(body["seed"], serde_json::json!(42));
        assert_eq!(body["provider_level"], serde_json::json!(true));
        assert_eq!(body["collision"], "request");
        let temperature = body["temperature"].as_f64().unwrap();
        assert!(
            (temperature - 0.7).abs() < 1e-6,
            "the explicit provider-level temperature wins over the raw layer: {temperature}"
        );
        assert!(
            body.get("reasoning").is_none(),
            "managed keys are dropped even when absent from the body"
        );

        // extra_headers reach the wire, guarded:
        let head = head.to_ascii_lowercase();
        assert!(head.contains("x-custom: yes"), "head: {head}");
        assert!(
            !head.contains("bearer raw-override"),
            "raw authorization must never be applied: {head}"
        );
        // The OpenCode session id is for OpenCode. This endpoint is a local
        // test server, so the header must not appear at all.
        assert!(
            !head.contains("x-opencode-session"),
            "the session header must never reach a non-OpenCode endpoint: {head}"
        );
        // Providers ask clients to name themselves (OpenCode Go monitors
        // traffic by user agent), so every request says it comes from Blazer.
        let expected_agent = format!("user-agent: {}", LLM_USER_AGENT.to_ascii_lowercase());
        assert!(head.contains(&expected_agent), "head: {head}");
    }

    // ── model variants ────────────────────────────────────────────────────────

    /// A variant is a model of the provider that borrows another one's id: what
    /// the endpoint receives is the REAL model, plus the fields the variant's
    /// body adds — the LoRA case, where one loaded weight is switched on per
    /// request.
    #[tokio::test]
    async fn a_variant_sends_the_real_model_plus_its_body() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let mut config = test_config(base_url);
        config.model_name = Some("qwen4-35b-a3b".into());
        config.variant = Some(crate::variants::VariantBinding::new(
            "qwen4-35b-a3b+lora",
            Some(serde_json::json!({ "lora": [{ "id": 0, "scale": 1.0 }] })),
        ));
        let client = OpenAiCompatClient::new(config);
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["model"], "qwen4-35b-a3b", "body: {body}");
        assert_eq!(body["lora"][0]["id"], 0, "body: {body}");
        assert_eq!(body["lora"][0]["scale"], 1.0, "body: {body}");
    }

    /// The variant's system text rides the Chat Completions system message:
    /// appended once, at the end, behind a blank line — and the stored input
    /// is untouched, so the next request (with the plain model chosen) sends
    /// the prompt without it.
    #[tokio::test]
    async fn a_variant_prompt_is_appended_once_to_the_system_message() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let mut config = test_config(base_url);
        config.model_name = Some("hearing-model".into());
        config.variant = Some(crate::variants::VariantBinding::with_prompt(
            "hearing-model+ear",
            None,
            Some("You receive audio. Transcribe it and answer.".into()),
        ));
        let client = OpenAiCompatClient::new(config);
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["messages"][0]["role"], "system", "body: {body}");
        assert_eq!(
            body["messages"][0]["content"],
            "sys\n\nYou receive audio. Transcribe it and answer.",
            "body: {body}"
        );
        assert_eq!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .matches("You receive audio.")
                .count(),
            1,
            "the text appears once: {body}"
        );
    }

    /// With no system prompt of its own, a variant's text still reaches the
    /// model: it becomes the system message rather than vanishing.
    #[tokio::test]
    async fn a_variant_prompt_alone_becomes_the_system_message() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let mut config = test_config(base_url);
        config.model_name = Some("hearing-model".into());
        config.variant = Some(crate::variants::VariantBinding::with_prompt(
            "hearing-model+ear",
            None,
            Some("You receive audio.".into()),
        ));
        let client = OpenAiCompatClient::new(config);
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["messages"][0]["role"], "system", "body: {body}");
        assert_eq!(body["messages"][0]["content"], "You receive audio.", "body: {body}");
    }

    /// A blank variant text, or no variant at all, leaves the request byte for
    /// byte as it was: the same system message, no extra message invented.
    #[tokio::test]
    async fn a_blank_variant_prompt_leaves_the_request_untouched() {
        for prompt in [Some("   ".to_string()), None] {
            let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
            let input = ChatInput {
                system: "sys".into(),
                messages: vec![ChatMessage::text("user", "hi")],
                ..Default::default()
            };
            let mut config = test_config(base_url);
            config.model_name = Some("hearing-model".into());
            config.variant = Some(crate::variants::VariantBinding::with_prompt(
                "hearing-model+ear",
                None,
                prompt,
            ));
            let client = OpenAiCompatClient::new(config);
            let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

            let body = captured_body(server).await;
            assert_eq!(body["messages"][0]["content"], "sys", "body: {body}");
            assert_eq!(body["messages"].as_array().unwrap().len(), 2, "body: {body}");
        }
    }

    /// The variant's system text rides Anthropic's `system` field, appended
    /// once at the end — the same sentence, the same place, as Chat Completions.
    #[tokio::test]
    async fn a_variant_prompt_is_appended_once_to_the_anthropic_system() {
        let (base_url, server) = spawn_sse_server(ANTHROPIC_PLAIN_SSE).await;
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let mut config = test_config(base_url);
        config.model_name = Some("hearing-model".into());
        config.variant = Some(crate::variants::VariantBinding::with_prompt(
            "hearing-model+ear",
            None,
            Some("You receive audio.".into()),
        ));
        let client = AnthropicCompatClient::new(config);
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        // Anthropic wraps `system` in a cache-control text block; the text
        // inside is the final prompt, variant text appended once at the end.
        assert_eq!(
            body["system"][0]["text"], "sys\n\nYou receive audio.",
            "body: {body}"
        );
    }

    /// An empty Anthropic prompt with a variant text still gets a `system`.
    #[tokio::test]
    async fn a_variant_prompt_alone_becomes_the_anthropic_system() {
        let (base_url, server) = spawn_sse_server(ANTHROPIC_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let mut config = test_config(base_url);
        config.model_name = Some("hearing-model".into());
        config.variant = Some(crate::variants::VariantBinding::with_prompt(
            "hearing-model+ear",
            None,
            Some("You receive audio.".into()),
        ));
        let client = AnthropicCompatClient::new(config);
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["system"][0]["text"], "You receive audio.", "body: {body}");
    }

    /// The variant's body is the model's own, and a managed key in it never
    /// reaches the wire — even a hand-built config, past the loader that would
    /// have refused it: the guarded merge drops it like any raw layer.
    #[tokio::test]
    async fn a_variant_body_cannot_override_what_blazer_writes() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let mut config = test_config(base_url);
        config.model_name = Some("qwen4-35b-a3b".into());
        config.variant = Some(crate::variants::VariantBinding::new(
            "qwen4-35b-a3b+lora",
            Some(serde_json::json!({
                "model": "somebody-else",
                "reasoning": { "effort": "high" },
                "lora": [{ "id": 0, "scale": 1.0 }],
            })),
        ));
        let client = OpenAiCompatClient::new(config);
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["model"], "qwen4-35b-a3b", "body: {body}");
        assert!(body.get("reasoning").is_none(), "body: {body}");
        assert_eq!(body["lora"][0]["scale"], 1.0, "body: {body}");
    }

    // ── llama-server slot pinning ─────────────────────────────────────────────

    /// A caller that has reserved one of llama-server's slots says so per
    /// request: `id_slot` in the body is what makes a conversation come back
    /// to its own KV cache instead of riding whichever slot llama.cpp picked
    /// as least recently used.
    #[tokio::test]
    async fn a_pinned_slot_travels_as_id_slot() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            id_slot: Some(2),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(test_config(base_url));
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["id_slot"], 2, "body: {body}");
    }

    /// Nothing reserved a slot: the body must be byte-for-byte the same as
    /// before slot pinning existed, so every other provider (and every local
    /// endpoint with no slots configured) sees exactly what it saw before.
    #[tokio::test]
    async fn no_pinned_slot_leaves_the_body_without_id_slot() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(test_config(base_url));
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert!(
            body.get("id_slot").is_none(),
            "no slot was asked for, so nothing may be pinned: {body}"
        );
    }

    // ── Whose conversation a relayed call is ─────────────────────────────────

    /// The relay this config points at, exactly as `relay_client_for` builds it
    /// for a parent conversation.
    fn relay_config_naming_parent(base_url: String) -> ProviderConfig {
        let mut config = test_config(base_url);
        config.blazer_relay = true;
        config.extra_body = Some(serde_json::json!({
            "provider_id": "local",
            "blazer_session_id": "parent-1",
            "blazer_call_kind": "session",
        }));
        config
    }

    /// A sub-agent's call names the sub-agent's own conversation, not the one
    /// baked into the client it borrowed.
    ///
    /// `provider_for_runtime` hands a child that runs the same provider and
    /// model its parent's `Arc<dyn LlmProvider>` — the same client, the same
    /// `extra_body`, the same `blazer_session_id`. The relay keeps ONE live call
    /// per `blazer_session_id` and cancels the one it replaces (P18, lote 4), so
    /// every child's call displaced its parent's answer or a sibling's: 43 of
    /// ~450 calls came back empty on 2026-12-03, nearly all of them sub-agents,
    /// and the parent's sentence was cut mid-word when a child reported back.
    ///
    /// A conversation is per request by nature (see `ChatInput::session_id`), so
    /// the request's own id wins over the client's. The parent it was launched
    /// from still travels, for the spending book.
    #[tokio::test]
    async fn a_subagents_call_names_its_own_conversation_to_the_relay() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let client = OpenAiCompatClient::new(relay_config_naming_parent(base_url));
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            session_id: Some("child-7".into()),
            session_parent: Some("parent-1".into()),
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["blazer_session_id"], "child-7",
            "the child must arrive as its own conversation, or the relay cancels \
             its parent's answer: {body}"
        );
        assert_eq!(
            body["blazer_session_parent"], "parent-1",
            "the child's spend is still booked under the conversation that \
             launched it: {body}"
        );
        assert_eq!(
            body["provider_id"], "local",
            "the rest of the client's identity still travels: {body}"
        );
    }

    /// The other half: a call that names no conversation of its own — a title,
    /// a recap, anything one-shot — still says which conversation it serves,
    /// because that is all the client has and the slot's cache is worth it.
    #[tokio::test]
    async fn a_relayed_call_that_names_no_conversation_keeps_the_clients() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let client = OpenAiCompatClient::new(relay_config_naming_parent(base_url));
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["blazer_session_id"], "parent-1",
            "a request that names nothing keeps the client's conversation: {body}"
        );
        assert!(
            body.get("blazer_session_parent").is_none(),
            "a top-level call has no parent to name: {body}"
        );
    }

    /// A title, a recap, the web filter: one-shots that name the conversation
    /// they belong to (the slot's cache is worth it) but are not a second
    /// answer to it. They have to SAY so, or `RelayTurns` reads them as the
    /// conversation's next turn and cancels the one the person is waiting for.
    ///
    /// The kind travels with the request for the same reason the conversation
    /// does: the client that carries it was built once, and says "session" in
    /// its `extra_body` because that is what it mostly does.
    #[tokio::test]
    async fn an_auxiliary_call_says_it_is_one_to_the_relay() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let client = OpenAiCompatClient::new(relay_config_naming_parent(base_url));
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            session_id: Some("conv-1".into()),
            slot_call_kind: CallKind::Aux,
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["blazer_call_kind"], "aux",
            "a one-shot is not the conversation's next turn: {body}"
        );
        assert_eq!(
            body["blazer_session_id"], "conv-1",
            "and it still says which conversation it serves: {body}"
        );
    }

    /// The other way round: a real turn says "session", even when it borrows a
    /// client whose `extra_body` was written for something else.
    #[tokio::test]
    async fn a_turn_still_says_it_is_a_turn() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let mut config = relay_config_naming_parent(base_url);
        config.extra_body = Some(serde_json::json!({
            "provider_id": "local",
            "blazer_session_id": "parent-1",
            "blazer_call_kind": "aux",
        }));
        let client = OpenAiCompatClient::new(config);
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            session_id: Some("conv-1".into()),
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["blazer_call_kind"], "session",
            "a conversation's turn is a turn, whatever the client was built for: {body}"
        );
    }

    /// Nothing about Blazer's own fields reaches a real provider: they are the
    /// relay's, and a strict endpoint refuses unknown keys.
    #[tokio::test]
    async fn a_direct_call_names_no_conversation_to_anyone() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let client = OpenAiCompatClient::new(test_config(base_url));
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            session_id: Some("child-7".into()),
            session_parent: Some("parent-1".into()),
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        for key in ["blazer_session_id", "blazer_session_parent"] {
            assert!(
                body.get(key).is_none(),
                "Blazer's own fields go to a relay and nowhere else ({key}): {body}"
            );
        }
    }

    // ── The encrypted reasoning a relayed turn has to hand back ─────────────

    /// One reasoning item as the subscription emits it: the summary is what a
    /// person reads, `encrypted_content` is what the model needs again.
    fn encrypted_item() -> serde_json::Value {
        serde_json::json!({
            "type": "reasoning",
            "id": "rs_1",
            "summary": [{"type": "summary_text", "text": "**Planning**"}],
            "encrypted_content": "sealed-blob",
        })
    }

    /// The relay's answer to a server-mode turn, in the shape it draws it: the
    /// item on a frame of its own (`event: blazer-reasoning`, the same
    /// instrument as `blazer-usage`), then the call.
    ///
    /// Chat Completions has no field for an opaque blob, and flattening it into
    /// text is what invalidates it. The frame carries the item untouched, so it
    /// can reach the next request as the provider emitted it.
    fn relay_answer_with_an_encrypted_item() -> &'static str {
        concat!(
            "event: blazer-reasoning\ndata: [{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"**Planning**\"}],\"encrypted_content\":\"sealed-blob\"}]\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"/a\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        )
    }

    /// The capture half: the item comes back on its own frame and becomes the
    /// trace the run loop stores on the assistant message — the same
    /// `Encrypted` variant direct mode produces.
    ///
    /// Nothing of it is painted: the summary is not rendered here, so the
    /// thinking block the relay already sent inline keeps its single copy.
    #[tokio::test]
    async fn a_relay_reasoning_frame_becomes_the_replayable_trace() {
        let (base_url, _server) = spawn_sse_server(relay_answer_with_an_encrypted_item()).await;
        let mut config = test_config(base_url);
        config.blazer_relay = true;
        let client = OpenAiCompatClient::new(config);
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "mira /a")],
            ..Default::default()
        };
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let trace = events
            .iter()
            .find_map(|event| match event {
                StreamEvent::Reasoning(trace) => Some(trace.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("the frame must become a trace: {events:?}"));
        assert_eq!(
            trace,
            ReasoningTrace::Encrypted {
                items: vec![encrypted_item()]
            },
            "the item has to survive byte for byte"
        );

        // One route only: the frame is not a second copy of the summary.
        let tokens: String = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::Token { content } => Some(content.clone()),
                _ => None,
            })
            .collect();
        assert!(
            tokens.is_empty(),
            "the item must not be painted as text: {tokens}"
        );
    }

    /// An item with no blob is not replayable — the provider would reject it —
    /// so it is kept out of the trace rather than sent back empty.
    #[tokio::test]
    async fn a_reasoning_item_without_its_blob_is_not_replayed() {
        const SSE: &str = concat!(
            "event: blazer-reasoning\ndata: [{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[]},{\"type\":\"reasoning\",\"id\":\"rs_2\",\"encrypted_content\":\"sealed-blob\"}]\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (base_url, _server) = spawn_sse_server(SSE).await;
        let mut config = test_config(base_url);
        config.blazer_relay = true;
        let client = OpenAiCompatClient::new(config);
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hola")],
            ..Default::default()
        };
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let trace = events
            .iter()
            .find_map(|event| match event {
                StreamEvent::Reasoning(trace) => Some(trace.clone()),
                _ => None,
            })
            .expect("the blob that IS there must still come back");
        let ReasoningTrace::Encrypted { items } = trace else {
            panic!("an item with a blob is a native item, not text");
        };
        assert_eq!(
            items,
            vec![
                serde_json::json!({"type": "reasoning", "id": "rs_2", "encrypted_content": "sealed-blob"})
            ],
            "an item the provider could not verify would be a rejected item"
        );
    }

    fn call_to_read_a_file() -> NativeToolCall {
        NativeToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "/a"}),
        }
    }

    /// The way back: the items stored on the assistant message travel to the
    /// relay under the call they produced, in a key of Blazer's own.
    ///
    /// It is a body field and not `reasoning_content` for the same reason the
    /// session id is: the box between the two machines is Blazer's, and the
    /// call id is the only thing that says WHICH response these items belong
    /// to, which is what lets the relay put them back in their place.
    #[tokio::test]
    async fn the_next_relay_call_hands_the_encrypted_items_back_under_their_call() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let mut config = test_config(base_url);
        config.blazer_relay = true;
        let client = OpenAiCompatClient::new(config);
        let mut assistant = ChatMessage::assistant_tool_calls("", vec![call_to_read_a_file()]);
        assistant.reasoning_trace = Some(ReasoningTrace::Encrypted {
            items: vec![encrypted_item()],
        });
        let input = ChatInput {
            messages: vec![
                ChatMessage::text("user", "mira /a"),
                assistant,
                ChatMessage::tool_result("call_1", "AAA"),
            ],
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["blazer_reasoning_items"]["call_1"],
            serde_json::json!([encrypted_item()]),
            "the relay can only place an item it can tie to a call: {body}"
        );
        // The message keeps speaking Chat Completions: the blob is not a
        // message field any provider would read.
        assert!(
            body["messages"][1].get("blazer_reasoning_items").is_none(),
            "the blob rides the body, not the message: {body}"
        );
    }

    /// Qwen4 on the MI50: its `/props` says nothing about preserving reasoning, and
    /// its template has no `enable_thinking` toggle — the four rungs travel as
    /// `reasoning_effort`. Both the round-trip and the flag that makes llama.cpp
    /// render it come from the model's card, and the rung lands on one it takes.
    #[tokio::test]
    async fn a_qwen4_turn_replays_its_thinking_and_asks_the_template_to_keep_it() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let mut traced = ChatMessage::text("assistant", "hello");
        traced.reasoning_trace = Some(ReasoningTrace::Plain {
            text: "primero miro el fichero".into(),
        });
        let input = ChatInput {
            messages: vec![
                ChatMessage::text("user", "mira /a"),
                traced,
                ChatMessage::text("user", "sigue"),
            ],
            reasoning_effort: Some("medium".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            ..test_config(base_url)
        });
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert_eq!(
            body["messages"][1]["reasoning_content"], "primero miro el fichero",
            "the card keeps the trace: {body}"
        );
        assert_eq!(body["chat_template_kwargs"]["preserve_thinking"], true);
        assert_eq!(body["chat_template_kwargs"]["preserve_reasoning"], true);
        assert_eq!(
            body["chat_template_kwargs"]["reasoning_effort"], "low",
            "a leftover `medium` lands on a rung this family has: {body}"
        );
        assert!(
            body["chat_template_kwargs"]
                .get("enable_thinking")
                .is_none(),
            "this template has no toggle, so we do not invent one: {body}"
        );
    }

    /// Two budgets, two counters: the card's thinking cap rides in
    /// `reasoning_budget_tokens` and the answer keeps `max_tokens`. A model that
    /// thinks for 160k tokens cannot share one number with its answer.
    #[tokio::test]
    async fn a_qwen4_turn_carries_both_budgets() {
        let props = QWEN4_PROPS;
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, props).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "piensa")],
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["reasoning_budget_tokens"], 262_144, "{body}");
        assert_eq!(body["max_tokens"], 131_072, "{body}");
    }

    /// A caller that named its own cap keeps it: a title or a summary asked for
    /// a few hundred tokens, and the card has no business overriding that. The
    /// thinking budget is still its own.
    #[tokio::test]
    async fn a_declared_answer_cap_stays_and_the_thinking_budget_is_still_its_own() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "resume")],
            reasoning_effort: Some("low".into()),
            max_tokens: Some(4096),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["max_tokens"], 4096, "{body}");
        assert_eq!(body["reasoning_budget_tokens"], 262_144, "{body}");
    }

    /// With thinking off there is nothing to cap, and the answer budget still
    /// applies.
    #[tokio::test]
    async fn a_turn_without_thinking_sends_no_thinking_budget() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "contesta")],
            reasoning_effort: Some("none".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert!(body.get("reasoning_budget_tokens").is_none(), "{body}");
        assert_eq!(body["max_tokens"], 131_072, "{body}");
        assert_eq!(body["chat_template_kwargs"]["reasoning_effort"], "off");
    }

    /// The guard: nobody else grows these fields.
    #[tokio::test]
    async fn a_model_without_a_card_sends_no_budgets() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hola")],
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("inkling-2-mini".into()),
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert!(body.get("reasoning_budget_tokens").is_none(), "{body}");
        assert!(body.get("max_tokens").is_none(), "{body}");
    }

    /// The local server was started with one temperature for the model it used to
    /// serve (Inkling's 0.2, which Qwen's own docs warn loops on this family). The
    /// model that replaces it brings its own numbers, and they differ per mode.
    #[tokio::test]
    async fn a_qwen4_turn_takes_its_own_sampling_while_thinking() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "piensa")],
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            temperature: Some(0.2),
            top_p: Some(0.95),
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["temperature"].as_f64(), Some(1.0_f32 as f64), "{body}");
        assert_eq!(
            body["top_p"].as_f64(),
            Some(0.95_f32 as f64),
            "the card's top_p, not the server's: {body}"
        );
        assert_eq!(body["top_k"], 20, "{body}");
    }

    /// The same model, asked not to think, samples the other way -- presence
    /// penalty included. One set of numbers for both modes is what makes a model
    /// that answers with `off` degenerate.
    #[tokio::test]
    async fn the_same_model_samples_its_own_way_without_thinking() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "contesta")],
            reasoning_effort: Some("none".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            temperature: Some(0.2),
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["temperature"].as_f64(), Some(0.7_f32 as f64), "{body}");
        assert_eq!(body["top_p"].as_f64(), Some(0.8_f32 as f64), "{body}");
        assert_eq!(body["top_k"], 20, "{body}");
        assert_eq!(
            body["presence_penalty"].as_f64(),
            Some(1.5_f32 as f64),
            "{body}"
        );
    }

    /// The guard: a model with no card keeps exactly what the provider declares,
    /// which is what Inkling runs on today.
    #[tokio::test]
    async fn a_model_without_a_card_keeps_the_providers_sampling() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hola")],
            reasoning_effort: Some("none".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("inkling-2-mini".into()),
            temperature: Some(0.2),
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["temperature"].as_f64(), Some(0.2_f32 as f64), "{body}");
        assert!(body.get("top_k").is_none(), "{body}");
        assert!(body.get("presence_penalty").is_none(), "{body}");
    }

    /// The model's own block beats the card. This is the whole point of the
    /// lot: the card is a built-in recommendation, and a person who wrote the
    /// numbers down for this model must win over it — without a rebuild.
    #[tokio::test]
    async fn a_models_own_sampling_block_beats_the_family_card() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "piensa")],
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };
        let block: crate::sampling::ModelSampling = serde_json::from_str(
            r#"{"thinking": {"temperature": 0.9, "top_p": 0.85, "top_k": 40, "min_p": 0.02}}"#,
        )
        .expect("the block parses");
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            model_sampling: block,
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(body["temperature"].as_f64(), Some(0.9_f32 as f64), "{body}");
        assert_eq!(body["top_p"].as_f64(), Some(0.85_f32 as f64), "{body}");
        assert_eq!(
            body["top_k"], 40,
            "the block's top_k, not the card's 20: {body}"
        );
        assert_eq!(body["min_p"].as_f64(), Some(0.02_f32 as f64), "{body}");
        // The card's presence penalty is not repeated by the block, so it still
        // answers for the field the block left empty — a layer that says
        // nothing does not vote.
        assert_eq!(
            body.get("presence_penalty").and_then(|v| v.as_f64()),
            Some(0.0),
            "{body}"
        );
    }

    /// The same model, not thinking: the other half of the block answers, and
    /// the card's number for that mode is the one it replaces.
    #[tokio::test]
    async fn the_other_mode_of_the_block_answers_when_the_turn_does_not_think() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "contesta")],
            reasoning_effort: Some("none".into()),
            ..Default::default()
        };
        let block: crate::sampling::ModelSampling = serde_json::from_str(
            r#"{"thinking": {"temperature": 1.0}, "plain": {"temperature": 0.55, "presence_penalty": 0.4}}"#,
        )
        .expect("the block parses");
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            model_sampling: block,
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["temperature"].as_f64(),
            Some(0.55_f32 as f64),
            "{body}"
        );
        assert_eq!(
            body["presence_penalty"].as_f64(),
            Some(0.4_f32 as f64),
            "the block's penalty, not the card's 1.5: {body}"
        );
    }

    /// The request still wins over the block, field by field: `/model` and an
    /// agent profile are the layers above, and the loop folds both into
    /// `ChatInput` before the call.
    #[tokio::test]
    async fn the_request_still_beats_the_models_own_block() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "piensa")],
            reasoning_effort: Some("high".into()),
            temperature: Some(0.31),
            ..Default::default()
        };
        let block: crate::sampling::ModelSampling =
            serde_json::from_str(r#"{"temperature": 0.9, "top_k": 33}"#).expect("parses");
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            model_sampling: block,
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["temperature"].as_f64(),
            Some(0.31_f32 as f64),
            "{body}"
        );
        assert_eq!(
            body["top_k"], 33,
            "the block still answers for top_k: {body}"
        );
    }

    /// The two knobs the block added reach the wire on an endpoint that takes
    /// them — a local runtime takes both.
    #[tokio::test]
    async fn the_penalty_knobs_reach_a_local_endpoint() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hola")],
            reasoning_effort: Some("none".into()),
            ..Default::default()
        };
        let block: crate::sampling::ModelSampling = serde_json::from_str(
            r#"{"frequency_penalty": 0.3, "repeat_penalty": 1.05, "temperature": 0.7}"#,
        )
        .expect("parses");
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            model_sampling: block,
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["frequency_penalty"].as_f64(),
            Some(0.3_f32 as f64),
            "{body}"
        );
        assert_eq!(
            body["repeat_penalty"].as_f64(),
            Some(1.05_f32 as f64),
            "{body}"
        );
    }

    /// A per-request `chat_template_kwargs` -- the loop's own `enable_thinking`
    /// switch -- used to replace the whole object AFTER the reasoning
    /// translation had written into it, silently dropping the rung and the flag
    /// that keeps the model's thinking. It merges now, and the request still wins
    /// on every key it names.
    #[tokio::test]
    async fn a_requests_own_template_kwargs_do_not_drop_the_cards() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "piensa")],
            reasoning_effort: Some("high".into()),
            chat_template_kwargs: Some(serde_json::json!({"enable_thinking": true})),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("qwen4-35b-a3b".into()),
            ..test_config(base_url)
        });
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"], true,
            "{body}"
        );
        assert_eq!(
            body["chat_template_kwargs"]["reasoning_effort"], "high",
            "the request's own key must not take the card's rung with it: {body}"
        );
        assert_eq!(body["chat_template_kwargs"]["preserve_thinking"], true);
    }

    /// The guard: a model whose card says nothing keeps today's behaviour. On an
    /// endpoint that advertises no preserve support its trace is NOT replayed and
    /// no flag of ours appears — that is Inkling, and it must not change. Its rung
    /// still travels, because this template announced a ladder.
    #[tokio::test]
    async fn a_model_without_a_card_keeps_the_announced_rung_and_no_flags() {
        let (base_url, server) = spawn_sse_server_with_props(OPENAI_PLAIN_SSE, QWEN4_PROPS).await;
        let mut traced = ChatMessage::text("assistant", "hello");
        traced.reasoning_trace = Some(ReasoningTrace::Plain {
            text: "primero miro el fichero".into(),
        });
        let input = ChatInput {
            messages: vec![
                ChatMessage::text("user", "mira /a"),
                traced,
                ChatMessage::text("user", "sigue"),
            ],
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };
        let client = OpenAiCompatClient::new(ProviderConfig {
            model_name: Some("inkling-2-mini".into()),
            ..test_config(base_url)
        });
        let events =
            collect_events(client.stream_completion(input, CancellationToken::new())).await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));

        let body = captured_body(server).await;
        assert!(
            body["messages"][1].get("reasoning_content").is_none(),
            "{body}"
        );
        assert!(body["chat_template_kwargs"]
            .get("preserve_thinking")
            .is_none());
        assert_eq!(body["chat_template_kwargs"]["reasoning_effort"], "high");
    }

    /// A direct call must not grow a Blazer-only key: it goes to the provider.
    #[tokio::test]
    async fn a_direct_call_sends_no_encrypted_items_field() {
        let (base_url, server) = spawn_sse_server(OPENAI_PLAIN_SSE).await;
        let client = OpenAiCompatClient::new(test_config(base_url));
        let mut assistant = ChatMessage::assistant_tool_calls("", vec![call_to_read_a_file()]);
        assistant.reasoning_trace = Some(ReasoningTrace::Encrypted {
            items: vec![encrypted_item()],
        });
        let input = ChatInput {
            messages: vec![
                ChatMessage::text("user", "mira /a"),
                assistant,
                ChatMessage::tool_result("call_1", "AAA"),
            ],
            ..Default::default()
        };
        let _ = collect_events(client.stream_completion(input, CancellationToken::new())).await;

        let body = captured_body(server).await;
        assert!(
            body.get("blazer_reasoning_items").is_none(),
            "a real provider would refuse an unknown key: {body}"
        );
    }
}

#[cfg(test)]
mod direct_provider_config_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn entry(id: &str) -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: id.to_string(),
            label: Some(id.to_uppercase()),
            base_url: format!("https://api.{id}.test"),
            default_model: Some(format!("{id}-default")),
            models: vec![format!("{id}-default"), format!("{id}-big")],
            ..Default::default()
        }
    }

    #[test]
    fn a_provider_with_no_model_named_uses_its_default() {
        let cfg = provider_config_for_entry(&entry("moonshot"), None, None);
        assert_eq!(cfg.model_name.as_deref(), Some("moonshot-default"));
        assert_eq!(cfg.base_url, "https://api.moonshot.test");
    }

    #[test]
    fn a_named_model_wins_over_the_default() {
        let cfg = provider_config_for_entry(&entry("moonshot"), Some("moonshot-big"), None);
        assert_eq!(cfg.model_name.as_deref(), Some("moonshot-big"));
    }

    /// Per-model settings are why one provider can host models that behave
    /// nothing alike: the effort, the output cap and the tool protocol all
    /// belong to the model, not to the endpoint.
    // What a model accepts decides what an attachment becomes: a real
    // audio/video part, or a note that it was left out. The catalogue knows
    // per model; a provider it does not know (PrimaLabs) declares by hand.
    #[test]
    fn audio_and_video_support_follow_the_model_then_the_provider() {
        let mut source = entry("xiaomi");
        source.model_input_modalities = BTreeMap::from([
            (
                "mimo".to_string(),
                ["text", "image", "audio", "video"]
                    .map(String::from)
                    .to_vec(),
            ),
            ("text-only".to_string(), vec!["text".to_string()]),
        ]);
        let mimo = provider_config_for_entry(&source, Some("mimo"), None);
        assert!(mimo.audio_supported && mimo.video_supported);
        let plain = provider_config_for_entry(&source, Some("text-only"), None);
        assert!(!plain.audio_supported && !plain.video_supported);

        let mut prima = entry("primalabs");
        prima.input_modalities = Some(["text", "image", "video"].map(String::from).to_vec());
        let pro = provider_config_for_entry(&prima, Some("primalabs-ai/MiMo-V2.6-Pro-RL"), None);
        assert!(pro.video_supported, "the provider-wide declaration applies");
        assert!(!pro.audio_supported, "PrimaLabs rejects audio");

        let unknown = provider_config_for_entry(&entry("nadie"), Some("x"), None);
        assert!(!unknown.audio_supported && !unknown.video_supported);
    }

    /// The case `prompt` exists for, on the direct (TUI) path: a model that
    /// admits audio picked under a variant's own name inherits the base
    /// model's declared modalities, and the binding carries the variant's
    /// text to the request.
    #[test]
    fn a_variant_inherits_audio_on_the_direct_path() {
        let mut source = entry("local");
        source.models = vec!["hearing-model".to_string()];
        source.default_model = Some("hearing-model".to_string());
        source.model_input_modalities = BTreeMap::from([(
            "hearing-model".to_string(),
            vec!["text".to_string(), "audio".to_string()],
        )]);
        source.model_variants = BTreeMap::from([(
            "hearing-model+ear".to_string(),
            crate::variants::ModelVariant {
                model: "hearing-model".to_string(),
                label: Some("Hearing model + ear".to_string()),
                prompt: Some("You receive audio. Transcribe it and answer.".to_string()),
                ..Default::default()
            },
        )]);

        let config = provider_config_for_entry(&source, Some("hearing-model+ear"), None);
        assert_eq!(config.model_name.as_deref(), Some("hearing-model"));
        assert!(config.audio_supported, "the variant hears because its model does");
        assert!(!config.video_supported, "nothing undeclared leaks in");
        let binding = config.variant.expect("the variant travels");
        assert_eq!(binding.id, "hearing-model+ear");
        assert_eq!(
            binding.prompt.as_deref(),
            Some("You receive audio. Transcribe it and answer.")
        );

        // The same capability row the pickers paint: the variant shows audio.
        assert_eq!(
            model_capabilities(Some(&source), None, "hearing-model+ear"),
            vec!["audio".to_string()],
            "the selector shows the inherited capability"
        );
    }

    #[test]
    fn vision_is_declared_by_the_model_then_the_provider_and_unknown_stays_unknown() {
        let mut source = entry("prima");
        assert_eq!(
            declared_vision(&source, Some("x")),
            None,
            "nothing declared"
        );
        source.input_modalities = Some(["text", "image"].map(String::from).to_vec());
        assert_eq!(
            declared_vision(&source, Some("x")),
            Some(true),
            "provider-wide list"
        );
        source.model_input_modalities =
            BTreeMap::from([("blind".to_string(), vec!["text".to_string()])]);
        assert_eq!(
            declared_vision(&source, Some("blind")),
            Some(false),
            "the model's own list wins"
        );
        source.model_vision_support = BTreeMap::from([("blind".to_string(), true)]);
        assert_eq!(
            declared_vision(&source, Some("blind")),
            Some(true),
            "an explicit flag wins over the list"
        );
    }

    #[test]
    fn an_undecodable_image_is_told_apart_from_no_vision() {
        let litellm = r#"{"error":{"message":"OpenAIException - Failed to load image: cannot identify image file <_io.BytesIO object>","type":"BadRequestError","param":null,"code":"400"}}"#;
        assert!(OpenAiCompatClient::is_bad_image_error(400, litellm));
        assert!(!OpenAiCompatClient::is_vision_not_supported_error(
            400, litellm
        ));
        let openai = r#"{"error":{"message":"The image data you provided does not represent a valid image."}}"#;
        assert!(OpenAiCompatClient::is_bad_image_error(400, openai));
        assert!(!OpenAiCompatClient::is_bad_image_error(500, litellm));
        assert!(!OpenAiCompatClient::is_bad_image_error(
            400,
            r#"{"error":"model does not support image input"}"#
        ));
    }

    #[test]
    fn a_litellm_not_multimodal_refusal_is_recognised_without_the_word_image() {
        let body = r#"{"error":{"message":"litellm.BadRequestError: OpenAIException - deepseek-ai/DeepSeek-V4-Flash-0731 is not a multimodal model. Received Model Group=primalabs-ai/DeepSeek-V4-Flash-0731"}}"#;
        assert!(OpenAiCompatClient::is_vision_not_supported_error(400, body));
        assert!(!OpenAiCompatClient::is_vision_not_supported_error(
            500, body
        ));
        assert!(!OpenAiCompatClient::is_vision_not_supported_error(
            400,
            r#"{"error":"rate limit"}"#
        ));
    }

    #[test]
    fn per_model_settings_follow_the_model_not_the_provider() {
        let mut source = entry("openrouter");
        source.max_tokens = Some(4096);
        source.model_output_tokens = BTreeMap::from([("openrouter-big".to_string(), 32_000u32)]);
        source.model_reasoning_efforts =
            BTreeMap::from([("openrouter-big".to_string(), "max".to_string())]);
        source.model_tool_modes =
            BTreeMap::from([("openrouter-big".to_string(), ToolMode::Native)]);

        let big = provider_config_for_entry(&source, Some("openrouter-big"), None);
        assert_eq!(big.max_tokens, Some(32_000));
        assert_eq!(big.reasoning_effort.as_deref(), Some("max"));
        assert_eq!(big.tool_mode, Some(ToolMode::Native));

        let plain = provider_config_for_entry(&source, Some("openrouter-default"), None);
        assert_eq!(
            plain.max_tokens,
            Some(4096),
            "falls back to the provider cap"
        );
        assert_eq!(plain.reasoning_effort, None);
        assert_eq!(plain.tool_mode, None);
    }

    #[test]
    fn the_wire_format_comes_from_the_entry() {
        let mut anthropic = entry("anthropic");
        anthropic.provider = Some("anthropic".into());
        assert_eq!(
            provider_config_for_entry(&anthropic, None, None).provider,
            ProviderKind::AnthropicCompat
        );

        let mut responses = entry("openai");
        responses.provider = Some("openai-responses".into());
        assert_eq!(
            provider_config_for_entry(&responses, None, None).provider,
            ProviderKind::OpenAiResponses
        );
    }

    /// The host resolves credentials, because only the host knows which
    /// namespace it is authenticating under.
    #[test]
    fn the_hosts_key_wins_over_the_entrys_own() {
        let mut source = entry("moonshot");
        source.api_key = Some("from-the-file".into());
        let cfg = provider_config_for_entry(&source, None, Some("from-the-namespace".into()));
        assert_eq!(cfg.api_key.as_deref(), Some("from-the-namespace"));
    }

    #[test]
    fn a_blank_host_key_falls_back_rather_than_blanking_the_provider() {
        let mut source = entry("moonshot");
        source.api_key = Some("from-the-file".into());
        let cfg = provider_config_for_entry(&source, None, Some("   ".into()));
        assert_eq!(cfg.api_key.as_deref(), Some("from-the-file"));
    }

    /// The whole point: a child pinned to a provider the parent is not using
    /// must still find something to be built from.
    #[test]
    fn the_catalog_carries_every_configured_provider_not_just_the_active_one() {
        let entries = vec![entry("moonshot"), entry("openai"), entry("llamacpp")];
        let catalog = direct_provider_catalog_configs(&entries, |id| {
            (id == "moonshot").then(|| "sk-moonshot".to_string())
        });

        assert_eq!(catalog.len(), 3);
        assert_eq!(
            catalog["moonshot"].api_key.as_deref(),
            Some("sk-moonshot"),
            "each provider gets its own credential"
        );
        assert_eq!(
            catalog["openai"].api_key, None,
            "and a provider with no stored key is left keyless, not given another's"
        );
        assert_eq!(catalog["llamacpp"].base_url, "https://api.llamacpp.test");
    }
}

#[cfg(test)]
mod attachment_marker_tests {
    use super::*;

    #[test]
    fn the_marker_names_the_attachment_by_what_it_is() {
        assert_eq!(attachment_marker(1, "image/png"), "[Image 1]");
        assert_eq!(attachment_marker(2, "image/jpeg"), "[Image 2]");
        assert_eq!(attachment_marker(2, "audio/mpeg"), "[Audio 2]");
        assert_eq!(attachment_marker(3, "video/mp4"), "[Video 3]");
    }
}

#[cfg(test)]
mod media_input_tests {
    use super::*;

    fn attachment(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> ImageAttachment {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        ImageAttachment::from_path(path.to_string_lossy().into_owned())
    }

    fn input_with(att: ImageAttachment) -> ChatInput {
        let mut message = ChatMessage::text("user", "mira esto");
        message.images = vec![att];
        ChatInput {
            messages: vec![message],
            ..Default::default()
        }
    }

    /// The user message's content parts, as the provider will receive them.
    fn sent_parts(input: &ChatInput, media: MediaInputs) -> Vec<serde_json::Value> {
        let (messages, media_parts) =
            OpenAiCompatClient::build_messages(input, media, &Default::default());
        let mut body = serde_json::json!({ "messages": messages });
        splice_media_parts(&mut body, &media_parts);
        body["messages"][0]["content"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    const ALL: MediaInputs = MediaInputs {
        vision: true,
        audio: true,
        video: true,
    };

    #[test]
    fn audio_and_video_extensions_are_recognised() {
        assert_eq!(ImageAttachment::from_path("a.wav").mime_type, "audio/wav");
        assert_eq!(ImageAttachment::from_path("a.MP3").mime_type, "audio/mpeg");
        assert_eq!(ImageAttachment::from_path("a.ogg").mime_type, "audio/ogg");
        assert_eq!(ImageAttachment::from_path("a.flac").mime_type, "audio/flac");
        assert_eq!(ImageAttachment::from_path("a.aac").mime_type, "audio/aac");
        assert_eq!(ImageAttachment::from_path("a.m4a").mime_type, "audio/mp4");
        assert_eq!(ImageAttachment::from_path("a.mp4").mime_type, "video/mp4");
        assert_eq!(
            ImageAttachment::from_path("a.mov").mime_type,
            "video/quicktime"
        );
        assert_eq!(ImageAttachment::from_path("a.webm").mime_type, "video/webm");
        assert_eq!(ImageAttachment::from_path("a.jpg").mime_type, "image/jpeg");
        assert_eq!(ImageAttachment::from_path("a.png").mime_type, "image/png");
    }

    // Every provider takes audio as bare base64 plus a format — Xiaomi too,
    // which documents a data URI (measured 2026-10-20, MULTIMODAL.md).
    #[test]
    fn audio_goes_out_as_input_audio_with_its_format() {
        let dir = tempfile::tempdir().unwrap();
        let parts = sent_parts(&input_with(attachment(&dir, "nota.wav", b"RIFF")), ALL);
        let audio = parts
            .iter()
            .find(|p| p["type"] == "input_audio")
            .expect("an input_audio part");
        assert_eq!(audio["input_audio"]["format"], "wav");
        assert_eq!(audio["input_audio"]["data"], B64.encode(b"RIFF"));
    }

    /// A voice note with nothing typed is the whole message: no empty text
    /// part goes in front of it.
    #[test]
    fn a_voice_note_alone_is_the_only_part() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = input_with(attachment(&dir, "nota.wav", b"RIFF"));
        for message in &mut input.messages {
            message.content = String::new();
        }
        let parts = sent_parts(&input, ALL);
        let kinds: Vec<_> = parts.iter().map(|p| p["type"].clone()).collect();
        assert_eq!(kinds, ["input_audio"], "{parts:?}");
    }

    /// A phone records `.m4a` (AAC in MP4) and most endpoints take only wav
    /// or mp3, so what leaves for the provider is the converted WAV — not the
    /// file on disk, which stays as it arrived.
    #[test]
    fn an_m4a_is_converted_before_it_leaves_for_the_provider() {
        let dir = tempfile::tempdir().unwrap();
        let m4a = include_bytes!("../tests/fixtures/audio/voz.m4a");
        let parts = sent_parts(&input_with(attachment(&dir, "voz.m4a", m4a)), ALL);
        let audio = parts
            .iter()
            .find(|p| p["type"] == "input_audio")
            .expect("an input_audio part");
        assert_eq!(
            audio["input_audio"]["format"], "wav",
            "the fixture is an m4a and the provider takes wav"
        );
        let data = B64
            .decode(audio["input_audio"]["data"].as_str().unwrap())
            .expect("the payload is base64");
        assert_eq!(&data[0..4], b"RIFF");
        assert_eq!(&data[8..12], b"WAVE");
        assert_eq!(
            u16::from_le_bytes(data[22..24].try_into().unwrap()),
            1,
            "mono"
        );
        assert_eq!(
            u32::from_le_bytes(data[24..28].try_into().unwrap()),
            16_000,
            "16 kHz"
        );
        assert_eq!(
            u16::from_le_bytes(data[34..36].try_into().unwrap()),
            16,
            "16 bits"
        );
        // 1.2 s of 16 kHz mono is ~38 kB: the tone really is there, not a
        // header with nothing behind it.
        assert!(data.len() > 38_000, "only {} bytes", data.len());
    }

    #[test]
    fn video_goes_out_as_video_url() {
        let dir = tempfile::tempdir().unwrap();
        let parts = sent_parts(&input_with(attachment(&dir, "clip.mp4", b"ftyp")), ALL);
        let video = parts
            .iter()
            .find(|p| p["type"] == "video_url")
            .expect("a video_url part");
        assert_eq!(
            video["video_url"]["url"],
            format!("data:video/mp4;base64,{}", B64.encode(b"ftyp"))
        );
    }

    /// Through the relay there is no file: the recording is the path.
    #[test]
    fn an_inline_recording_goes_out_like_one_on_disk() {
        let inline = |path: &str| ImageAttachment {
            path: path.into(),
            mime_type: "audio/wav".into(),
        };
        let parts = sent_parts(&input_with(inline("data:audio/wav;base64,UklGRg==")), ALL);
        let audio = parts
            .iter()
            .find(|p| p["type"] == "input_audio")
            .expect("an input_audio part");
        assert_eq!(audio["input_audio"]["data"], "UklGRg==");

        // Neither note may carry the recording itself into the prompt.
        let deaf = MediaInputs {
            audio: false,
            ..ALL
        };
        for (path, media) in [
            ("data:audio/wav;base64,UklGRg==", deaf),
            ("data:audio/wav;base64,%%%%", ALL),
        ] {
            let parts = sent_parts(&input_with(inline(path)), media);
            let text = serde_json::to_string(&parts).unwrap();
            assert!(text.contains("inline audio"), "{text}");
            assert!(!text.contains("base64,"), "{text}");
        }
        let note = media_unsupported_note("data:audio/wav;base64,UklGRg==", MediaKind::Audio);
        assert!(note.contains("inline audio") && !note.contains("UklGR"), "{note}");
    }

    // Same courtesy images already get: the model is told, so it can say so.
    #[test]
    fn a_model_that_cannot_hear_or_watch_gets_a_note_instead() {
        let dir = tempfile::tempdir().unwrap();
        let text_only = MediaInputs {
            vision: false,
            audio: false,
            video: false,
        };
        for (name, word) in [("nota.wav", "audio"), ("clip.mp4", "video")] {
            let parts = sent_parts(&input_with(attachment(&dir, name, b"x")), text_only);
            assert!(
                parts.iter().all(|p| p["type"] == "text"),
                "{name}: {parts:?}"
            );
            assert!(
                parts.iter().any(|p| p["text"]
                    .as_str()
                    .is_some_and(|t| t.contains(word) && t.contains(name))),
                "{name}: no note in {parts:?}"
            );
        }
    }

    /// Smallest byte string `sniff_image_mime` accepts as a whole PNG.
    const TINY_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xaeB`\x82";

    #[test]
    fn images_still_go_out_as_image_url() {
        let dir = tempfile::tempdir().unwrap();
        let parts = sent_parts(&input_with(attachment(&dir, "foto.png", TINY_PNG)), ALL);
        let image = parts
            .iter()
            .find(|p| p["type"] == "image_url")
            .expect("image_url");
        assert_eq!(
            image["image_url"]["url"],
            format!("data:image/png;base64,{}", B64.encode(TINY_PNG))
        );
    }

    /// An empty screenshot used to go out as an image, get a 400 ("cannot
    /// identify image file") and, since it stays in the history, break every
    /// later turn. It must become a note instead.
    #[test]
    fn a_broken_image_is_discarded_as_a_note() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("empty.png", &b""[..]),
            ("cut.png", &TINY_PNG[..12]),
            ("html.png", &b"<html>404</html>"[..]),
        ] {
            let parts = sent_parts(&input_with(attachment(&dir, name, bytes)), ALL);
            assert!(
                !parts.iter().any(|p| p["type"] == "image_url"),
                "{name} was sent as an image"
            );
            assert!(
                parts
                    .iter()
                    .any(|p| p["text"].as_str().is_some_and(|t| t.contains("discarded"))),
                "{name} left no note"
            );
        }
    }

    /// Once the provider refused an image, that image (by content) goes out
    /// as a note from then on; other images are untouched.
    #[test]
    fn an_image_the_provider_refused_is_left_out_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let input = input_with(attachment(&dir, "foto.png", TINY_PNG));
        let rejected: std::collections::HashSet<u64> =
            sent_image_fingerprints(&input).into_iter().collect();
        assert_eq!(rejected.len(), 1);
        let (messages, _) = OpenAiCompatClient::build_messages(&input, ALL, &rejected);
        let body = serde_json::to_value(&messages).unwrap();
        let parts = body[0]["content"].as_array().unwrap();
        assert!(!parts.iter().any(|p| p["type"] == "image_url"));
        assert!(parts.iter().any(|p| p["text"]
            .as_str()
            .is_some_and(|t| t.contains("could not decode"))));

        // A different image is still sent.
        let other = input_with(attachment(&dir, "otra.jpg", b"\xFF\xD8\xFF\xE0x"));
        let (messages, _) = OpenAiCompatClient::build_messages(&other, ALL, &rejected);
        let body = serde_json::to_value(&messages).unwrap();
        assert!(body[0]["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["type"] == "image_url"));
    }

    #[test]
    fn the_sniffed_type_wins_over_the_extension() {
        let dir = tempfile::tempdir().unwrap();
        let jpeg = b"\xFF\xD8\xFF\xE0rest";
        let parts = sent_parts(&input_with(attachment(&dir, "foto.png", jpeg)), ALL);
        let image = parts.iter().find(|p| p["type"] == "image_url").unwrap();
        assert!(image["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));
    }
}

// =============================================================================
// Stream limits: a stalled provider, reasoning-only answers and errors inside
// a 200 must end the turn with a clear message instead of hanging or coming
// back empty. Driven end-to-end against a scripted local SSE server, with
// millisecond deadlines.
// =============================================================================

#[cfg(test)]
mod stream_limit_tests {
    use super::*;
    use crate::stream_guard::test_server::{spawn, Step};
    use crate::stream_guard::StreamLimits;

    const CHAT_HEAD: Step = Step::Head;

    fn limits() -> StreamLimits {
        StreamLimits {
            first_byte: Duration::from_millis(250),
            silence: Duration::from_millis(250),
        }
    }

    fn chat_client(base_url: String) -> OpenAiCompatClient {
        OpenAiCompatClient::new(ProviderConfig {
            base_url,
            model_name: Some("m".into()),
            stream_limits: limits(),
            ..ProviderConfig::default()
        })
    }

    fn anthropic_client(base_url: String) -> AnthropicCompatClient {
        AnthropicCompatClient::new(ProviderConfig {
            provider: ProviderKind::AnthropicCompat,
            base_url,
            model_name: Some("claude-test".into()),
            stream_limits: limits(),
            ..ProviderConfig::default()
        })
    }

    fn input() -> ChatInput {
        ChatInput {
            system: "s".into(),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        }
    }

    /// Drain to the terminal event; a hang is a failure, so cap it well above
    /// the millisecond limits but far below "forever".
    async fn run(mut rx: mpsc::Receiver<StreamEvent>) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        loop {
            let event = match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(_) => panic!("the stream hung: no terminal event within 5 s; got {events:?}"),
            };
            let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    }

    fn error_of(events: &[StreamEvent]) -> String {
        match events.last() {
            Some(StreamEvent::Error { message }) => message.clone(),
            other => panic!("expected a terminal Error, got {other:?} in {events:?}"),
        }
    }

    fn text_of(events: &[StreamEvent]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::Token { content } => Some(content.as_str()),
                _ => None,
            })
            .collect()
    }

    // ── chat completions ────────────────────────────────────────────────────

    #[tokio::test]
    async fn chat_no_response_head_at_all_trips_the_first_byte_limit() {
        let url = spawn(vec![Step::Hang]).await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        let message = error_of(&events);
        assert!(message.contains("first-byte"), "{message}");
    }

    #[tokio::test]
    async fn chat_head_but_no_body_trips_the_first_byte_limit() {
        let url = spawn(vec![CHAT_HEAD, Step::Hang]).await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        let message = error_of(&events);
        assert!(message.contains("first-byte"), "{message}");
    }

    #[tokio::test]
    async fn chat_stall_mid_stream_trips_the_silence_limit_and_keeps_the_partial_text() {
        let url = spawn(vec![
            CHAT_HEAD,
            Step::Write("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n"),
            Step::Hang,
        ])
        .await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        assert_eq!(text_of(&events), "partial");
        let message = error_of(&events);
        assert!(message.contains("silent"), "{message}");
    }

    #[tokio::test]
    async fn chat_reasoning_and_keepalives_count_as_activity() {
        // 6 gaps of 100 ms against a 250 ms silence limit: 600 ms in total,
        // longer than either limit on its own, and never a gap that long.
        let url = spawn(vec![
            CHAT_HEAD,
            Step::Sleep(Duration::from_millis(100)),
            Step::Write(": keep-alive\n\n"),
            Step::Sleep(Duration::from_millis(100)),
            Step::Write("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hmm\"}}]}\n\n"),
            Step::Sleep(Duration::from_millis(100)),
            Step::Write("data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"t\",\"arguments\":\"{\"}}]}}]}\n\n"),
            Step::Sleep(Duration::from_millis(100)),
            Step::Write("data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"}\"}}]}}]}\n\n"),
            Step::Sleep(Duration::from_millis(100)),
            Step::Write(": keep-alive\n\n"),
            Step::Sleep(Duration::from_millis(100)),
            Step::Write("data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"),
        ])
        .await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        assert!(
            matches!(events.last(), Some(StreamEvent::Done { .. })),
            "a slow but live stream must finish: {events:?}"
        );
        assert!(text_of(&events).contains("done"));
    }

    #[tokio::test]
    async fn chat_reasoning_only_is_reported_not_returned_as_an_empty_answer() {
        let url = spawn(vec![
            CHAT_HEAD,
            Step::Write("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"abcde\"}}]}\n\n"),
            Step::Write("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"fghij\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n"),
        ])
        .await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        let message = error_of(&events);
        assert!(message.contains("only produced reasoning"), "{message}");
        assert!(message.contains("10 characters"), "{message}");
        assert!(message.contains("length"), "{message}");
    }

    #[tokio::test]
    async fn chat_reasoning_only_with_a_natural_stop_goes_back_to_the_agent() {
        // MiMo sometimes thinks, stops with `stop` and says nothing. The agent
        // nudges that turn to continue; an error here would kill it instead.
        let url = spawn(vec![
            CHAT_HEAD,
            Step::Write("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"let me search\"}}]}\n\n"),
            Step::Write("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"),
        ])
        .await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::Error { .. })),
            "{events:?}"
        );
        assert!(
            matches!(events.last(), Some(StreamEvent::Done { .. })),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::Reasoning(_))),
            "the reasoning still reaches the agent: {events:?}"
        );
    }

    #[tokio::test]
    async fn chat_error_object_inside_a_200_is_surfaced() {
        let url = spawn(vec![
            CHAT_HEAD,
            Step::Write("data: {\"error\":{\"message\":\"upstream exploded\",\"type\":\"server_error\"}}\n\n"),
            Step::Write("data: [DONE]\n\n"),
        ])
        .await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        let message = error_of(&events);
        assert!(message.contains("error inside the stream"), "{message}");
        assert!(message.contains("upstream exploded"), "{message}");
    }

    #[tokio::test]
    async fn chat_error_frame_after_an_event_error_line_is_surfaced() {
        let url = spawn(vec![
            CHAT_HEAD,
            Step::Write("event: error\ndata: {\"message\":\"no capacity\"}\n\n"),
            Step::Close,
        ])
        .await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        let message = error_of(&events);
        assert!(
            message.contains("error inside the stream") && message.contains("no capacity"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn chat_a_stream_that_closes_with_nothing_says_so() {
        let url = spawn(vec![CHAT_HEAD, Step::Close]).await;
        let events =
            run(chat_client(url).stream_completion(input(), CancellationToken::new())).await;
        let message = error_of(&events);
        assert!(message.contains("closed with nothing"), "{message}");
    }

    // ── anthropic ───────────────────────────────────────────────────────────

    #[tokio::test]
    async fn anthropic_stall_before_and_during_the_stream_trips_the_right_limit() {
        let url = spawn(vec![Step::Hang]).await;
        let events =
            run(anthropic_client(url).stream_completion(input(), CancellationToken::new())).await;
        assert!(error_of(&events).contains("first-byte"));

        let url = spawn(vec![
            Step::Head,
            Step::Write("event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3}}}\n\n"),
            Step::Hang,
        ])
        .await;
        let events =
            run(anthropic_client(url).stream_completion(input(), CancellationToken::new())).await;
        assert!(error_of(&events).contains("silent"), "{events:?}");
    }

    #[tokio::test]
    async fn anthropic_error_event_is_surfaced() {
        let url = spawn(vec![
            Step::Head,
            Step::Write("event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n"),
            Step::Close,
        ])
        .await;
        let events =
            run(anthropic_client(url).stream_completion(input(), CancellationToken::new())).await;
        let message = error_of(&events);
        assert!(
            message.contains("error inside the stream") && message.contains("Overloaded"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn anthropic_thinking_only_is_reported() {
        let url = spawn(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\"}}\n\n"),
            Step::Write("data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"twelve chars\"}}\n\n"),
            Step::Write("data: {\"type\":\"content_block_stop\",\"index\":0}\n\n"),
            Step::Write("data: {\"type\":\"message_delta\",\"delta\":{\"type\":\"x\",\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":5}}\n\n"),
            Step::Write("data: {\"type\":\"message_stop\"}\n\n"),
        ])
        .await;
        let events =
            run(anthropic_client(url).stream_completion(input(), CancellationToken::new())).await;
        let message = error_of(&events);
        assert!(message.contains("only produced reasoning"), "{message}");
        assert!(message.contains("12 characters"), "{message}");
        assert!(message.contains("max tokens"), "{message}");
    }

    // ── config ──────────────────────────────────────────────────────────────

    #[test]
    fn provider_entry_picks_limits_by_source_and_honours_overrides() {
        let cloud = DirectProviderCatalogEntry {
            id: "x".into(),
            base_url: "https://api.example.com/v1".into(),
            source: Some("cloud".into()),
            ..Default::default()
        };
        assert_eq!(
            provider_config_for_entry(&cloud, None, None).stream_limits,
            StreamLimits::CLOUD
        );
        let local = DirectProviderCatalogEntry {
            source: Some("local".into()),
            first_byte_timeout_secs: Some(1800),
            silence_timeout_secs: Some(600),
            ..cloud.clone()
        };
        let limits = provider_config_for_entry(&local, None, None).stream_limits;
        assert_eq!(limits.first_byte, Duration::from_secs(1800));
        assert_eq!(limits.silence, Duration::from_secs(600));
    }

    /// A `providers.json` written by an older installation: the fields it did
    /// not have read as absent, and the `id` it chose reads back exactly as it
    /// was written.
    ///
    /// The ids in those files are the person's, not this repository's: renaming
    /// the machine (lote 96) renames no provider, which is the half of the
    /// compatibility that no code has to write. The two literals below keep the
    /// old name on purpose, for that reason and no other.
    #[test]
    fn an_old_providers_json_still_loads_with_the_id_it_was_written_with() {
        let entry: DirectProviderCatalogEntry = serde_json::from_str(
            // blazer-lint: private-name: the id an older install wrote
            r#"{"id":"aura","baseUrl":"http://server:8080/v1","source":"lan"}"#,
        )
        .unwrap();
        assert_eq!(entry.first_byte_timeout_secs, None);
        assert_eq!(entry.silence_timeout_secs, None);
        let tuned: DirectProviderCatalogEntry = serde_json::from_str(
            // blazer-lint: private-name: the same file, after a later upgrade
            r#"{"id":"aura","baseUrl":"http://server:8080/v1","firstByteTimeoutSecs":900,"silenceTimeoutSecs":240}"#,
        )
        .unwrap();
        assert_eq!(tuned.first_byte_timeout_secs, Some(900));
        assert_eq!(tuned.silence_timeout_secs, Some(240));
        assert_eq!(
            (entry.id.as_str(), tuned.id.as_str()),
            ("aura", "aura"), // blazer-lint: private-name: read back as written, never renamed
            "an id belongs to the file it came from"
        );
    }
}

#[cfg(test)]
mod providers_file_env_tests {
    use super::*;

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        crate::auth::tests::env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Both names move the catalogue, and the one Blazer documents has to win.
    ///
    /// The read path took `CODEX_PROVIDERS_FILE` first while the write path
    /// took `BLAZER_PROVIDERS_FILE` first, so a variable inherited from another
    /// tool pointed the catalogue of a running install somewhere else and only
    /// said so by the file it read (124, point 9).
    #[test]
    fn the_blazer_name_wins_over_the_one_it_grew_out_of() {
        let _lock = lock();
        let previous_blazer = std::env::var_os("BLAZER_PROVIDERS_FILE");
        let previous_codex = std::env::var_os("CODEX_PROVIDERS_FILE");
        let dir = tempfile::tempdir().unwrap();
        let blazer = dir.path().join("blazer.json");
        let codex = dir.path().join("codex.json");

        std::env::set_var("CODEX_PROVIDERS_FILE", &codex);
        std::env::set_var("BLAZER_PROVIDERS_FILE", &blazer);
        assert_eq!(
            provider_catalog_paths(None).first().cloned(),
            Some(blazer.clone()),
            "the Blazer name wins the read"
        );
        assert_eq!(
            writable_providers_path(),
            Some(blazer.clone()),
            "and it already won the write"
        );

        // Alone, the old name is still followed: an install that came from the
        // other tool keeps the catalogue it wrote.
        std::env::remove_var("BLAZER_PROVIDERS_FILE");
        assert_eq!(
            provider_catalog_paths(None).first().cloned(),
            Some(codex.clone()),
            "the alias still works"
        );
        assert_eq!(
            old_providers_file_in_use(),
            Some("CODEX_PROVIDERS_FILE"),
            "and it is named, so the TUI can say it"
        );

        // Nobody named it: nothing to say.
        std::env::remove_var("CODEX_PROVIDERS_FILE");
        assert_eq!(old_providers_file_in_use(), None);

        match previous_blazer {
            Some(value) => std::env::set_var("BLAZER_PROVIDERS_FILE", value),
            None => std::env::remove_var("BLAZER_PROVIDERS_FILE"),
        }
        match previous_codex {
            Some(value) => std::env::set_var("CODEX_PROVIDERS_FILE", value),
            None => std::env::remove_var("CODEX_PROVIDERS_FILE"),
        }
    }
}

#[cfg(test)]
mod config_path_barrier_tests {
    use super::*;

    /// Every writable config store the app has, by name.
    ///
    /// The barrier of lote 31 (`machine_guard`) kept the suite out of the real
    /// `~/.blazer` for sessions, memory and the client config, but these five
    /// doors were left open: a test build still resolved `~/.blazer` here, so
    /// the server's suite read the person's own `routes.json` (02-12).
    fn writable_config_paths() -> Vec<(&'static str, PathBuf)> {
        [
            ("providers", writable_providers_path()),
            ("routes", writable_routes_path()),
            ("research settings", writable_research_settings_path()),
            ("skills settings", writable_skills_settings_path()),
            ("coauthor settings", writable_coauthor_settings_path()),
            ("model favorites", writable_model_favorites_path()),
            ("notify settings", writable_notify_settings_path()),
        ]
        .into_iter()
        .map(|(name, path)| (name, path.unwrap_or_else(|| panic!("{name}: no path"))))
        .collect()
    }

    /// A build under test never resolves one of these next to the person's own
    /// files. This is the same promise `machine_guard` already keeps for
    /// `blazer_dir()`.
    #[test]
    fn a_test_build_keeps_every_writable_config_path_out_of_the_real_blazer_dir() {
        assert!(
            crate::machine_guard::active(),
            "this crate's own tests are a test build"
        );
        let real = crate::env::home_dir()
            .expect("a home directory")
            .join(".blazer");
        for (name, path) in writable_config_paths() {
            assert!(
                !path.starts_with(&real),
                "{name}: {path:?} is inside the real {real:?}"
            );
            assert!(
                path.starts_with(std::env::temp_dir()),
                "{name}: {path:?} does not live under the system temp directory"
            );
        }
    }

    /// The barrier moves the whole family together: whatever the providers path
    /// became, the other four stay beside it.
    #[test]
    fn every_writable_config_path_stays_beside_the_providers_file() {
        let providers = writable_providers_path().expect("a providers path");
        let dir = providers.parent().expect("a directory");
        for (name, path) in writable_config_paths() {
            assert_eq!(path.parent(), Some(dir), "{name}: {path:?}");
        }
    }

    /// A provider that is switched off is not a choice: it is out of every list
    /// a picker or an agent reads. It is still in the full catalogue, because
    /// the screen that shows the switch has to name the row it is asking you to
    /// turn back on, and a session that kept it has to be told WHAT is off.
    #[test]
    fn a_disabled_provider_is_out_of_the_configured_catalog_and_still_in_the_full_one() {
        let _home_lock = crate::env::test_env::home_lock();
        let dir = crate::machine_guard::unique_temp_dir("blazer-catalog-test-enabled");
        let _home = crate::env::test_env::HomeGuard::with_home(&dir);
        let blazer_dir = dir.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::write(
            blazer_dir.join("providers.json"),
            r#"{"providers": [
                {"id": "moonshot", "baseUrl": "https://api.moonshot.test/v1", "models": ["k2"]},
                {"id": "expired", "baseUrl": "https://api.expired.test/v1", "models": ["m1"], "enabled": false}
            ]}"#,
        )
        .unwrap();

        let configured = load_configured_provider_catalog(Some(&dir));
        assert!(
            configured.iter().any(|entry| entry.id == "moonshot"),
            "the active one is still offered"
        );
        assert!(
            !configured.iter().any(|entry| entry.id == "expired"),
            "a disabled provider must not be offered to a picker or an agent"
        );

        let all = load_direct_provider_catalog_shared(Some(&dir));
        let expired = all
            .iter()
            .find(|entry| entry.id == "expired")
            .expect("the full catalogue still resolves it by id");
        assert!(!expired.is_enabled());
        assert!(
            all.iter()
                .any(|entry| entry.id == "moonshot" && entry.is_enabled())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One sentence, two languages, and it says the way back instead of naming
    /// the service that answered with a 403.
    #[test]
    fn the_disabled_provider_message_says_the_way_back_in_both_languages() {
        let message = disabled_provider_message("expired");
        assert!(message.contains("Proveedor desactivado"), "{message}");
        assert!(message.contains("Ajustes → Proveedores"), "{message}");
        assert!(message.contains("Provider disabled"), "{message}");
        assert!(message.contains("Settings → Providers"), "{message}");
        assert!(message.contains("expired"), "{message}");
    }
}

/// The reparto: which models a selector of one kind may offer (lote 195).
#[cfg(test)]
mod model_kind_offer_tests {
    use super::ModelKind;

    // A selector offers its own kind and nothing else. The one exception is
    // deliberate: a model nobody describes has no kind to hide it behind, and
    // the chat picker is where a person can still find it — marked «unknown
    // type» — instead of vanishing from every list at once (encargo 195).
    #[test]
    fn a_selector_offers_its_own_kind_and_only_chat_keeps_the_unknown() {
        assert!(ModelKind::Chat.offers(Some(ModelKind::Chat)));
        assert!(
            ModelKind::Chat.offers(None),
            "an unknown model is offered by chat, marked"
        );
        assert!(
            !ModelKind::Transcription.offers(None),
            "unknown is not the ear's business"
        );
        assert!(!ModelKind::Transcription.offers(Some(ModelKind::Chat)));
        assert!(ModelKind::Transcription.offers(Some(ModelKind::Transcription)));
        assert!(ModelKind::Image.offers(Some(ModelKind::Image)));
        assert!(
            !ModelKind::Image.offers(Some(ModelKind::Video)),
            "a painter is not a camera"
        );
        assert!(ModelKind::Embedding.offers(Some(ModelKind::Embedding)));
        assert!(
            !ModelKind::Speech.offers(Some(ModelKind::Transcription)),
            "a voice does not listen"
        );
    }
}
