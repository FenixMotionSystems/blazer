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
    ChatCompletionRequestAssistantMessageArgs, ChatCompletionRequestMessage,
    ChatCompletionRequestMessageContentPartImage, ChatCompletionRequestMessageContentPartText,
    ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestUserMessageArgs,
    ChatCompletionRequestUserMessageContent, ChatCompletionRequestUserMessageContentPart,
    CreateChatCompletionRequestArgs, ImageUrl, StopConfiguration,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use futures::StreamExt;
use reqwest::Client;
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
fn push_utf8_streaming(carry: &mut Vec<u8>, chunk: &[u8], out: &mut String) {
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

fn normalize_http_error_impl(status: u16, body: &str) -> String {
    use crate::provider_error::{classify, describe, ProviderErrorKind};

    let kind = classify(Some(status), body);
    match kind {
        ProviderErrorKind::Other => format!("HTTP {}: {}", status, body),
        _ => format!("HTTP {} ({}): {}", status, describe(kind), body),
    }
}

// =============================================================================
// Shared input / output types
// =============================================================================

/// An image attached to a chat message.
///
/// The path is stored as-is; encoding happens lazily inside the provider's
/// `build_messages()` call so the agent loop never deals with raw bytes.
#[derive(Clone, Debug)]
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
            _ => "image/png",
        };
        Self {
            path,
            mime_type: mime.into(),
        }
    }
}

/// A single turn in the conversation (text + optional image attachments).
#[derive(Clone, Debug)]
pub struct ChatMessage {
    /// "user" | "assistant"
    pub role: String,
    /// Main text content.
    pub content: String,
    /// Reasoning / "thinking" content (assistant only).
    pub thinking: Option<String>,
    /// Images attached to this message (empty for most turns).
    pub images: Vec<ImageAttachment>,
}

impl ChatMessage {
    /// Create a plain text message.
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            thinking: None,
            images: vec![],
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
            images,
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
}

impl ProviderKind {
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().replace('-', "_").as_str() {
            "anthropic_compat" | "anthropic" => Self::AnthropicCompat,
            _ => Self::OpenAiCompat,
        }
    }
}

/// All fields needed to instantiate any provider.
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
    pub temperature: f32,
    pub max_tokens: u32,
    pub top_p: f32,
    pub stop_sequences: Vec<String>,
    /// Optional OpenAI-compatible reasoning effort ("low", "medium", "high", "max", ...).
    /// When omitted, known models that require it may choose a conservative default.
    pub reasoning_effort: Option<String>,
    /// Whether the loaded model supports vision (image) inputs.
    /// When false, attached images generate a warning text instead of being sent.
    /// Set true only for models like GLM-4V, Gemma3n, Qwen-VL, etc.
    pub vision_supported: bool,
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
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub context_size: Option<u32>,
    #[serde(default)]
    pub model_context_sizes: BTreeMap<String, u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub stop_sequences: Vec<String>,
    /// Per-model reasoning effort ("none", "low", "medium", "high", ...), keyed
    /// by model id. A single provider (e.g. OpenRouter) can host many models
    /// with wildly different reasoning behavior, so this is per-model rather
    /// than a single provider-wide value.
    #[serde(default)]
    pub model_reasoning_efforts: BTreeMap<String, String>,
    #[serde(default)]
    pub vision_supported: Option<bool>,
    #[serde(default)]
    pub model_vision_support: BTreeMap<String, bool>,
    /// Per-model reasoning capability from models.dev (`reasoning: bool`).
    #[serde(default)]
    pub model_reasoning_support: BTreeMap<String, bool>,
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

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn provider_catalog_paths(anchor: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    if let Some(explicit) = std::env::var_os("CODEX_PROVIDERS_FILE")
        .or_else(|| std::env::var_os("BLAZER_PROVIDERS_FILE"))
        .map(PathBuf::from)
    {
        paths.push(explicit);
    }

    if let Some(home) = home_dir() {
        paths.push(home.join(".blazer").join("providers.json"));
    }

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

/// The path the provider manager writes to: the explicit override if set,
/// otherwise `~/.blazer/providers.json`. None only if there is no home dir and no
/// override (writes are then impossible).
pub fn writable_providers_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_PROVIDERS_FILE")
        .or_else(|| std::env::var_os("CODEX_PROVIDERS_FILE"))
    {
        return Some(PathBuf::from(explicit));
    }
    home_dir().map(|h| h.join(".blazer").join("providers.json"))
}

/// The path the route manager writes to: sits beside `providers.json` so both
/// live in the same writable directory. `BLAZER_ROUTES_FILE` env override takes
/// priority; otherwise derives from the providers path.
pub fn writable_routes_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_ROUTES_FILE") {
        return Some(PathBuf::from(explicit));
    }
    writable_providers_path().map(|p| p.with_file_name("routes.json"))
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
            api_key_env: preset.api_key_env.map(|s| s.to_string()),
            api_key: None,
            provider: Some("openai_compat".to_string()),
            source: None,
            context_size: preset.context_size,
            model_context_sizes: BTreeMap::new(),
            temperature: None,
            max_tokens: None,
            top_p: None,
            stop_sequences: Vec::new(),
            model_reasoning_efforts: BTreeMap::new(),
            vision_supported: None,
            model_vision_support: BTreeMap::new(),
            model_reasoning_support: BTreeMap::new(),
        })
        .collect()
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

pub fn load_direct_provider_catalog(anchor: Option<&Path>) -> Vec<DirectProviderCatalogEntry> {
    let mut merged = std::collections::BTreeMap::new();

    for seed in seed_direct_provider_catalog() {
        merged.insert(seed.id.clone(), seed);
    }

    // models.dev baked snapshot — overrides the minimal const seeds, but user/
    // project files (merged below) still win.
    for entry in crate::models_dev::baked_snapshot() {
        merged.insert(entry.id.clone(), entry);
    }

    // Refreshed models.dev cache (~/.blazer/models.json) — fresher than the baked
    // snapshot, still below user/project files.
    for entry in crate::models_dev::cached_entries() {
        merged.insert(entry.id.clone(), entry);
    }

    for path in provider_catalog_paths(anchor) {
        if !path.is_file() {
            continue;
        }
        for entry in parse_provider_catalog_file(&path) {
            merged.insert(entry.id.clone(), entry);
        }
    }

    merged.into_values().collect()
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

    load_direct_provider_catalog(anchor)
        .into_iter()
        .find(|entry| entry.id == alias)
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            provider: ProviderKind::OpenAiCompat,
            base_url: "http://localhost:8081".into(),
            api_key: None,
            model_name: None,
            temperature: 0.7,
            max_tokens: 4096,
            top_p: 0.95,
            stop_sequences: vec!["<|im_end|>".into()],
            reasoning_effort: None,
            vision_supported: true,
        }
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
        reasoning_effort: None,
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

pub fn openai_compat_models_url(base_url: &str) -> Result<String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(anyhow!("provider base_url cannot be empty"));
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
}

#[derive(Debug, serde::Deserialize)]
pub struct OpenAiCompatModelEntry {
    pub id: String,
}

pub async fn fetch_openai_compat_models(config: &ProviderConfig) -> Result<Vec<String>> {
    let url = openai_compat_models_url(&config.base_url)?;
    let http = Client::new();
    let mut request = http.get(&url);

    if let Some(api_key) = config
        .api_key
        .as_ref()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        request = request.bearer_auth(api_key);
    }

    let response = request
        .send()
        .await
        .with_context(|| format!("failed to fetch models from {}", url))?;

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let snippet = body.chars().take(240).collect::<String>();
        return Err(anyhow!(
            "provider returned HTTP {}: {}",
            status.as_u16(),
            snippet
        ));
    }

    let parsed: OpenAiCompatModelsResponse = serde_json::from_str(&body)
        .with_context(|| format!("invalid /models response from {}", url))?;

    let mut models = Vec::new();
    for entry in parsed.data {
        let id = entry.id.trim().to_string();
        if id.is_empty() || models.iter().any(|current| current == &id) {
            continue;
        }
        models.push(id);
    }

    if models.is_empty() {
        return Err(anyhow!("provider returned no models"));
    }

    Ok(models)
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
}

// =============================================================================
// Factory
// =============================================================================

pub fn create_provider(config: ProviderConfig) -> Arc<dyn LlmProvider> {
    match config.provider {
        ProviderKind::AnthropicCompat => Arc::new(AnthropicCompatClient::new(config)),
        ProviderKind::OpenAiCompat => Arc::new(OpenAiCompatClient::new(config)),
    }
}

// =============================================================================
// OpenAiCompatClient — /v1/chat/completions via async-openai
// Supports: LM Studio, Ollama, vLLM, SGLang, Lemonade, llama.cpp /v1, …
// =============================================================================

pub struct OpenAiCompatClient {
    config: ProviderConfig,
    http: Client,
    /// Runtime vision flag — starts from config.vision_supported but can be
    /// flipped to false automatically when the backend returns a vision-related
    /// 400 error, so that subsequent requests skip image content blocks.
    vision_supported: Arc<AtomicBool>,
    /// Lazily-probed reasoning caps for this endpoint (one `/props` call).
    reasoning_caps: Arc<tokio::sync::OnceCell<crate::reasoning::ReasoningCaps>>,
}

/// HTTP client for LLM providers. Sets a connect_timeout so a dead/unreachable
/// provider (down host, bad DNS, dropped by a firewall) fails fast instead of
/// hanging the session for the OS-default TCP timeout (can be minutes). NO total
/// request timeout: a streaming completion may legitimately run for a long time
/// (slow local models on the MI50), and connect is instant for those.
fn build_llm_http_client() -> Client {
    Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| Client::new())
}

impl OpenAiCompatClient {
    pub fn new(config: ProviderConfig) -> Self {
        let vision = Arc::new(AtomicBool::new(config.vision_supported));
        Self {
            config,
            http: build_llm_http_client(),
            vision_supported: vision,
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
        format!("{}/props", self.config.base_url.trim_end_matches('/'))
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
        body.contains("image")
            && (body.contains("not support")
                || body.contains("unsupported")
                || body.contains("does not support")
                || body.contains("no support")
                || body.contains("cannot process")
                || body.contains("multimodal"))
    }

    /// Build the messages vec for async-openai from our provider-agnostic ChatInput.
    fn build_messages(
        input: &ChatInput,
        vision_supported: bool,
    ) -> Vec<ChatCompletionRequestMessage> {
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
                "assistant" => {
                    // Assistant turns are always text-only
                    ChatCompletionRequestAssistantMessageArgs::default()
                        .content(msg.content.clone())
                        .build()
                        .ok()
                        .map(ChatCompletionRequestMessage::Assistant)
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
                        // Multimodal: text + image parts
                        let mut parts: Vec<ChatCompletionRequestUserMessageContentPart> =
                            vec![ChatCompletionRequestUserMessageContentPart::Text(
                                ChatCompletionRequestMessageContentPartText {
                                    text: msg.content.clone(),
                                },
                            )];
                        for img in &msg.images {
                            if vision_supported {
                                let data_url_result: Result<String, String> =
                                    if img.path.starts_with("data:") {
                                        Ok(img.path.clone())
                                    } else {
                                        std::fs::read(&img.path)
                                            .map(|bytes| {
                                                format!(
                                                    "data:{};base64,{}",
                                                    img.mime_type,
                                                    B64.encode(&bytes)
                                                )
                                            })
                                            .map_err(|e| {
                                                format!(
                                                    "[Image '{}' could not be read: {}]",
                                                    img.path, e
                                                )
                                            })
                                    };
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

        msgs
    }
}

impl LlmProvider for OpenAiCompatClient {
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
        input: ChatInput,
        cancel: CancellationToken,
    ) -> mpsc::Receiver<StreamEvent> {
        let (tx, rx) = mpsc::channel(64);

        let model = self.model();
        let temperature = input.temperature.unwrap_or(self.config.temperature);
        let max_tokens = self.config.max_tokens;
        let stop = self.config.stop_sequences.clone();
        let vision_flag = Arc::clone(&self.vision_supported);
        let url = self.chat_completions_url();
        let http = self.http.clone();
        let api_key = self.config.api_key.clone().unwrap_or_default();
        let reasoning_effort = self.reasoning_effort_for_model(&model);
        let caps_cell = Arc::clone(&self.reasoning_caps);
        let caps_http = self.http.clone();
        let caps_props_url = self.props_url();

        tokio::spawn(async move {
            let start = Instant::now();
            let mut tok_pred: usize = 0;
            let mut tok_eval: usize = 0;
            // When the server provides usage counts we trust those and stop counting manually.
            let mut got_server_usage = false;

            let reasoning_caps = caps_cell
                .get_or_init(|| async {
                    match caps_http.get(&caps_props_url).send().await {
                        Ok(resp) => match resp.text().await {
                            Ok(b) => crate::reasoning::parse_props_caps(&b),
                            Err(_) => crate::reasoning::ReasoningCaps::default(),
                        },
                        Err(_) => crate::reasoning::ReasoningCaps::default(),
                    }
                })
                .await
                .clone();
            let reasoning_style = crate::reasoning::style_for_openai_compat(&reasoning_caps);

            let res: Result<Option<String>, String> = async {
                // vision_flag may be flipped to false mid-session if the backend
                // rejects an image-bearing request (auto-detection below).
                let mut vision_active = vision_flag.load(Ordering::Relaxed);
                let mut vision_retry = false; // set true to rebuild body without images

                let build_body = |vision: bool| -> Result<serde_json::Value, String> {
                    let messages = Self::build_messages(&input, vision);
                    let request = CreateChatCompletionRequestArgs::default()
                        .model(&model)
                        .messages(messages)
                        .temperature(temperature)
                        .max_tokens(max_tokens)
                        .stop(StopConfiguration::StringArray(stop.clone()))
                        .stream(true)
                        .build()
                        .map_err(|e| format!("request build error: {e}"))?;
                    let mut body = serde_json::to_value(&request)
                        .map_err(|e| format!("request serialization error: {e}"))?;
                    crate::reasoning::apply_reasoning(
                        &mut body,
                        reasoning_style,
                        reasoning_effort.as_deref(),
                        &reasoning_caps,
                        max_tokens,
                    );
                    body["stream_options"] = serde_json::json!({"include_usage": true});
                    if let Some(top_p) = input.top_p {
                        body["top_p"] = serde_json::Value::from(top_p);
                    }
                    if let Some(top_k) = input.top_k {
                        body["top_k"] = serde_json::Value::from(top_k);
                    }
                    if let Some(pp) = input.presence_penalty {
                        body["presence_penalty"] = serde_json::Value::from(pp);
                    }
                    if let Some(min_p) = input.min_p {
                        body["min_p"] = serde_json::Value::from(min_p);
                    }
                    if let Some(ref kwargs) = input.chat_template_kwargs {
                        body["chat_template_kwargs"] = kwargs.clone();
                    }
                    Ok(body)
                };

                let mut body = build_body(vision_active)?;

                let resp = {
                    let mut send_attempt: usize = 0;
                    loop {
                        if vision_retry {
                            vision_retry = false;
                            body = build_body(false)?;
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

                        match req.send().await {
                            Ok(resp) if resp.status().is_success() => break resp,
                            Ok(resp) => {
                                let status = resp.status().as_u16();
                                let body = resp.text().await.unwrap_or_default();
                                let snippet: String = body.chars().take(500).collect();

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

                                return Err(Self::normalize_http_error(status, &snippet));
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
                let mut done = false;
                let mut finish_reason: Option<String> = None;
                let mut saw_data_frame = false;
                let mut saw_visible_delta = false;
                let mut saw_done_marker = false;
                let mut last_stream_detail: Option<String> = None;

                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            debug!("openai-compat: cancelled");
                            break;
                        }
                        item = stream.next() => match item {
                            Some(Ok(bytes)) => {
                                push_utf8_streaming(&mut byte_carry, &bytes, &mut buf);
                                while let Some(nl) = buf.find('\n') {
                                    let line = buf[..nl].trim_end_matches('\r').to_string();
                                    buf = buf[nl + 1..].to_string();
                                    if !line.starts_with("data:") {
                                        let detail = line.trim();
                                        if !detail.is_empty() {
                                            last_stream_detail = Some(detail.chars().take(500).collect());
                                        }
                                        continue;
                                    }
                                    let data = line["data:".len()..].trim();
                                    if data == "[DONE]" {
                                        saw_done_marker = true;
                                        done = true;
                                        break;
                                    }
                                    let value: serde_json::Value = match serde_json::from_str(data) {
                                        Ok(value) => {
                                            saw_data_frame = true;
                                            last_stream_detail = Some(data.chars().take(500).collect());
                                            value
                                        }
                                        Err(_) => continue,
                                    };
                                    if let Some(usage) = value.get("usage") {
                                        if let Some(prompt) = usage.get("prompt_tokens").and_then(|v| v.as_u64()) {
                                            tok_eval = prompt as usize;
                                        }
                                        if let Some(completion) = usage.get("completion_tokens").and_then(|v| v.as_u64()) {
                                            tok_pred = completion as usize;
                                            got_server_usage = true;
                                        }
                                    }
                                    if let Some(choices) = value.get("choices").and_then(|v| v.as_array()) {
                                        for choice in choices {
                                            let delta = choice.get("delta").unwrap_or(&serde_json::Value::Null);
                                            let reasoning = delta
                                                .get("reasoning_content")
                                                .or_else(|| delta.get("reasoning_text"))
                                                .or_else(|| delta.get("reasoning"))
                                                .and_then(|v| v.as_str())
                                                .filter(|text| !text.is_empty());
                                            if let Some(reasoning) = reasoning {
                                                saw_visible_delta = true;
                                                if !reasoning_open {
                                                    let _ = tx.send(StreamEvent::Token { content: "<think>".into() }).await;
                                                    reasoning_open = true;
                                                }
                                                let _ = tx.send(StreamEvent::Token { content: reasoning.to_string() }).await;
                                            }

                                            let content = delta
                                                .get("content")
                                                .and_then(|v| v.as_str())
                                                .filter(|text| !text.is_empty());
                                            if let Some(content) = content {
                                                saw_visible_delta = true;
                                                if reasoning_open {
                                                    let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                                                    reasoning_open = false;
                                                }
                                                if !got_server_usage {
                                                    tok_pred += 1;
                                                }
                                                let _ = tx.send(StreamEvent::Token { content: content.to_string() }).await;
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
                            Some(Err(e)) => {
                                let message = Self::normalize_stream_error(&e.to_string());
                                return Err(format!("stream chunk error: {}", message));
                            }
                            None => break, // stream ended normally
                        }
                    }
                }
                if reasoning_open {
                    let _ = tx.send(StreamEvent::Token { content: "</think>".into() }).await;
                }
                if !saw_visible_delta && finish_reason.is_none() {
                    let trailing = buf.trim();
                    if !trailing.is_empty() {
                        last_stream_detail = Some(trailing.chars().take(500).collect());
                    }
                    let mut message = if saw_data_frame || saw_done_marker {
                        "provider stream ended without visible deltas or finish_reason".to_string()
                    } else {
                        "provider stream ended without SSE data".to_string()
                    };
                    if let Some(detail) = last_stream_detail
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                    {
                        message.push_str(": ");
                        message.push_str(detail);
                    }
                    return Err(message);
                }
                Ok(finish_reason)
            }
            .await;

            let dur = start.elapsed().as_millis() as u64;
            match res {
                Ok(finish_reason) => {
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
/// "none" always means "disable reasoning" (the field is omitted from the request)
/// and is universally accepted by our stack regardless of what the upstream supports.
pub fn valid_efforts_for_provider<'a>(provider_id: &str, model: &str) -> (&'a [&'a str], &'a str) {
    let pid = provider_id.to_ascii_lowercase();
    let mid = model.to_ascii_lowercase();

    // DeepSeek: low/medium silently map to high, xhigh silently maps to max.
    // "none" disables thinking (field not sent). Expose the meaningful set.
    if mid.contains("deepseek") {
        return (&["none", "high", "max"], "DeepSeek");
    }
    // Kimi (MoonshotAI) — compatible effort levels
    if mid.contains("kimi") || mid.contains("moonshot") {
        return (&["none", "low", "medium", "high"], "Kimi");
    }
    // OpenRouter passes reasoning.effort to upstream providers
    if pid == "openrouter" {
        return (&["none", "low", "medium", "high"], "OpenRouter");
    }
    // MiniMax — reasoning effort not documented
    if pid == "minimax" || mid.contains("minimax") {
        return (&["none"], "MiniMax");
    }
    // Anthropic
    if pid.contains("anthropic") {
        return (
            &["none", "low", "medium", "high", "max", "xhigh"],
            "Anthropic",
        );
    }
    // Generic OpenAI-compatible (OpenCode Go relay and others)
    (
        &["none", "low", "medium", "high", "max"],
        "OpenAI-compatible",
    )
}

#[cfg(test)]
mod openai_compat_tests {
    use super::*;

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

    #[test]
    fn server_relay_provider_config_is_keyless_openai_compat() {
        let config = server_relay_provider_config("http://server:8181", "qwen3.6-35b").unwrap();

        assert_eq!(config.provider, ProviderKind::OpenAiCompat);
        assert_eq!(config.base_url, "http://server:8181/v1");
        assert_eq!(config.model_name.as_deref(), Some("qwen3.6-35b"));
        assert!(config.api_key.is_none());
        assert!(config.vision_supported);
    }

    #[test]
    fn chat_input_default_generation_is_none() {
        let input = ChatInput::default();
        assert!(input.temperature.is_none());
        assert!(input.top_p.is_none());
    }

    #[test]
    fn local_providers_present_in_catalog() {
        let cat = load_direct_provider_catalog(None);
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
}

#[derive(Deserialize)]
struct AnthropicDelta {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
    thinking: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicUsageInfo {
    output_tokens: Option<u64>,
    #[allow(dead_code)]
    input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct AnthropicMessageStart {
    usage: Option<AnthropicUsageInfo>,
}

// ── Request body types ────────────────────────────────────────────────────────

#[derive(Serialize)]
struct AnthropicRequest<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<&'a str>,
    messages: Vec<AnthropicMessage<'a>>,
    temperature: f32,
    stream: bool,
}

#[derive(Serialize)]
struct AnthropicMessage<'a> {
    role: &'a str,
    content: &'a str,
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
        input: ChatInput,
        cancel: CancellationToken,
    ) -> mpsc::Receiver<StreamEvent> {
        let (tx, rx) = mpsc::channel(64);

        let url = self.messages_url();
        let model = self.model();
        let temperature = input.temperature.unwrap_or(self.config.temperature);
        let max_tokens = self.config.max_tokens;
        let api_key = self.config.api_key.clone().unwrap_or_default();
        let http = self.http.clone();
        let reasoning_effort = self.config.reasoning_effort.clone();

        tokio::spawn(async move {
            let start = Instant::now();

            let system = if input.system.trim().is_empty() {
                None
            } else {
                Some(input.system.as_str())
            };

            let messages: Vec<AnthropicMessage> = input
                .messages
                .iter()
                .map(|m| AnthropicMessage {
                    role: &m.role,
                    content: &m.content,
                })
                .collect();

            let typed = AnthropicRequest {
                model: &model,
                max_tokens,
                system,
                messages,
                temperature,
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

                let resp = req
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| format!("request error: {e}"))?;

                if !resp.status().is_success() {
                    let status = resp.status().as_u16();
                    let body = resp.text().await.unwrap_or_default();
                    let snippet: String = body.chars().take(300).collect();
                    return Err(normalize_http_error_impl(status, &snippet));
                }

                let mut stream = resp.bytes_stream();
                // Buffer to accumulate partial lines across chunks.
                let mut buf = String::new();
                let mut byte_carry: Vec<u8> = Vec::new();
                // Track open content blocks: index → "text" | "thinking"
                let mut block_types: std::collections::HashMap<u32, String> =
                    std::collections::HashMap::new();
                let mut tok_out: u64 = 0;
                let mut tok_in: u64 = 0;

                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            debug!("anthropic-compat: cancelled");
                            break;
                        }
                        chunk = stream.next() => {
                            let bytes = match chunk {
                                Some(Ok(b)) => b,
                                Some(Err(e)) => return Err(format!("stream chunk error: {e}")),
                                None => break,
                            };

                            push_utf8_streaming(&mut byte_carry, &bytes, &mut buf);

                            // Process all complete lines in the buffer.
                            while let Some(nl) = buf.find('\n') {
                                let line = buf[..nl].trim_end_matches('\r').to_string();
                                buf = buf[nl + 1..].to_string();

                                if !line.starts_with("data:") {
                                    continue;
                                }
                                let data = line["data:".len()..].trim();
                                if data == "[DONE]" {
                                    break;
                                }

                                let event: AnthropicSseEvent = match serde_json::from_str(data) {
                                    Ok(e) => e,
                                    Err(_) => continue,
                                };

                                match event.kind.as_str() {
                                    "message_start" => {
                                        if let Some(msg) = event.message {
                                            if let Some(u) = msg.usage {
                                                tok_in = u.input_tokens.unwrap_or(0);
                                            }
                                        }
                                    }
                                    "content_block_start" => {
                                        if let (Some(idx), Some(block)) =
                                            (event.index, event.content_block)
                                        {
                                            block_types.insert(idx, block.kind.clone());
                                            if block.kind == "thinking" {
                                                let _ = tx
                                                    .send(StreamEvent::Token {
                                                        content: "<think>".into(),
                                                    })
                                                    .await;
                                            }
                                        }
                                    }
                                    "content_block_delta" => {
                                        if let Some(delta) = event.delta {
                                            match delta.kind.as_str() {
                                                "text_delta" => {
                                                    if let Some(text) = delta.text {
                                                        if !text.is_empty() {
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
                                                            let _ = tx
                                                                .send(StreamEvent::Token {
                                                                    content: text,
                                                                })
                                                                .await;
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
                                            block_types.remove(&idx);
                                        }
                                    }
                                    "message_delta" => {
                                        if let Some(u) = event.usage {
                                            tok_out = u.output_tokens.unwrap_or(0);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }

                let dur = start.elapsed().as_millis() as u64;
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
