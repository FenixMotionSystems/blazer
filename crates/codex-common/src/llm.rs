//! LLM provider abstraction.
//!
//! Single concrete implementation:
//!   - `OpenAiCompatClient` — OpenAI-compat `/v1/chat/completions` via async-openai.
//!     Works with: llama.cpp (`--server`), LM Studio, Ollama, vLLM, SGLang, Lemonade, …
//!
//! All providers use the `/v1/chat/completions` endpoint — including llama.cpp, which
//! has exposed it since mid-2023. The legacy `/completion` endpoint is no longer used.
//!
//! Use `create_provider(config)` to get an `Arc<dyn LlmProvider>` at runtime.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use async_openai::{
    config::OpenAIConfig,
    types::chat::{
        ChatCompletionRequestAssistantMessageArgs, ChatCompletionRequestMessage,
        ChatCompletionRequestMessageContentPartImage, ChatCompletionRequestMessageContentPartText,
        ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestUserMessageArgs,
        ChatCompletionRequestUserMessageContent, ChatCompletionRequestUserMessageContentPart,
        CreateChatCompletionRequestArgs, ImageUrl, StopConfiguration,
    },
    Client as OaiClient,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use futures::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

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
    /// Images attached to this message (empty for most turns).
    pub images: Vec<ImageAttachment>,
}

impl ChatMessage {
    /// Create a plain text message.
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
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
            images,
        }
    }
}

/// Conversation input — provider-independent.
#[derive(Clone, Debug)]
pub struct ChatInput {
    /// System / instruction message.
    pub system: String,
    /// Conversation turns. Use `ChatMessage::text()` for plain turns.
    pub messages: Vec<ChatMessage>,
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
    },
    Error {
        message: String,
    },
}

// =============================================================================
// Provider configuration
// =============================================================================

/// All backends use the OpenAI-compat `/v1/chat/completions` endpoint.
/// `"llamacpp"` is accepted as an alias for historical configs — it maps to the same
/// `OpenAiCompatClient` pointing at llama.cpp's `/v1` endpoint.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderKind {
    OpenAiCompat,
}

impl ProviderKind {
    pub fn from_str(_s: &str) -> Self {
        // All known provider strings — including "llamacpp" — use the OpenAI-compat client.
        Self::OpenAiCompat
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub stop_sequences: Vec<String>,
    #[serde(default)]
    pub vision_supported: Option<bool>,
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
    },
    DirectProviderPreset {
        id: "minimax",
        label: "MiniMax",
        base_url: "https://api.minimax.io/v1",
        default_model: "MiniMax-M1",
    },
    DirectProviderPreset {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
    },
    DirectProviderPreset {
        id: "ollama",
        label: "Ollama",
        base_url: "http://localhost:11434",
        default_model: "llama3.2",
    },
    DirectProviderPreset {
        id: "lmstudio",
        label: "LM Studio",
        base_url: "http://localhost:1234",
        default_model: "local-model",
    },
    DirectProviderPreset {
        id: "llamacpp",
        label: "llama.cpp",
        base_url: "http://localhost:8081",
        default_model: "local-model",
    },
];

fn home_dir() -> Option<PathBuf> {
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
            paths.push(current.join("codex-providers.json"));
            if !current.pop() {
                break;
            }
        }
    }

    paths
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
            api_key_env: None,
            api_key: None,
            provider: Some("openai_compat".to_string()),
            source: None,
            context_size: None,
            temperature: None,
            max_tokens: None,
            top_p: None,
            stop_sequences: Vec::new(),
            vision_supported: None,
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

fn parse_provider_catalog_file(path: &Path) -> Vec<DirectProviderCatalogEntry> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let parsed: Result<DirectProviderCatalogFile, _> = serde_json::from_str(&content);
    let entries = match parsed {
        Ok(DirectProviderCatalogFile::Wrapped { providers }) => providers,
        Ok(DirectProviderCatalogFile::List(entries)) => entries,
        Err(error) => {
            warn!(
                "Failed to parse provider catalog {}: {}",
                path.display(),
                error
            );
            Vec::new()
        }
    };

    entries
        .into_iter()
        .filter_map(normalize_direct_provider_entry)
        .collect()
}

pub fn load_direct_provider_catalog(anchor: Option<&Path>) -> Vec<DirectProviderCatalogEntry> {
    let mut merged = std::collections::BTreeMap::new();

    for seed in seed_direct_provider_catalog() {
        merged.insert(seed.id.clone(), seed);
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
            vision_supported: false,
        }
    }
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

fn openai_compat_models_url(base_url: &str) -> Result<String> {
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
struct OpenAiCompatModelsResponse {
    #[serde(default)]
    data: Vec<OpenAiCompatModelEntry>,
}

#[derive(Debug, serde::Deserialize)]
struct OpenAiCompatModelEntry {
    id: String,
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
    Arc::new(OpenAiCompatClient::new(config))
}

// =============================================================================
// OpenAiCompatClient — /v1/chat/completions via async-openai
// Supports: LM Studio, Ollama, vLLM, SGLang, Lemonade, llama.cpp /v1, …
// =============================================================================

pub struct OpenAiCompatClient {
    config: ProviderConfig,
    oai: OaiClient<OpenAIConfig>,
    http: Client, // for health check only
}

impl OpenAiCompatClient {
    pub fn new(config: ProviderConfig) -> Self {
        let base = config.base_url.trim_end_matches('/').to_string();
        // async-openai appends the endpoint path to api_base, so we need /v1 here.
        // If user already passed "http://host:port/v1" we don't double it.
        let api_base = if base.ends_with("/v1") {
            base.clone()
        } else {
            format!("{}/v1", base)
        };

        let api_key = config
            .api_key
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "blazer-local".into());

        let oai_cfg = OpenAIConfig::new()
            .with_api_base(api_base)
            .with_api_key(api_key);

        Self {
            config,
            oai: OaiClient::with_config(oai_cfg),
            http: Client::new(),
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

    fn normalize_stream_error(error: &str) -> String {
        let lowered = error.to_ascii_lowercase();
        if error.contains("invalid type: integer `429`")
            || lowered.contains("429 too many requests")
            || lowered.contains("status code 429")
            || lowered.contains("http 429")
            || lowered.contains("rate limit")
        {
            return "provider returned HTTP 429 (rate limited or quota exceeded)".into();
        }

        error.to_string()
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
                                match std::fs::read(&img.path) {
                                    Ok(bytes) => {
                                        let data_url = format!(
                                            "data:{};base64,{}",
                                            img.mime_type,
                                            B64.encode(&bytes)
                                        );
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
                                    Err(e) => {
                                        parts.push(
                                            ChatCompletionRequestUserMessageContentPart::Text(
                                                ChatCompletionRequestMessageContentPartText {
                                                    text: format!(
                                                        "[Image '{}' could not be read: {}]",
                                                        img.path, e
                                                    ),
                                                },
                                            ),
                                        );
                                    }
                                }
                            } else {
                                // Vision not supported — warn the model so it can tell the user
                                parts.push(
                                    ChatCompletionRequestUserMessageContentPart::Text(
                                        ChatCompletionRequestMessageContentPartText {
                                            text: format!(
                                                "[Image attached: '{}' — current model does not support vision, image ignored]",
                                                img.path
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

        let oai = self.oai.clone();
        let model = self.model();
        let temperature = self.config.temperature;
        let max_tokens = self.config.max_tokens;
        let stop = self.config.stop_sequences.clone();
        let vision_supported = self.config.vision_supported;

        tokio::spawn(async move {
            let start = Instant::now();
            let mut tok_pred: usize = 0;
            let mut tok_eval: usize = 0;

            let res: Result<(), String> = async {
                let messages = Self::build_messages(&input, vision_supported);

                let request = CreateChatCompletionRequestArgs::default()
                    .model(&model)
                    .messages(messages)
                    .temperature(temperature)
                    .max_tokens(max_tokens)
                    .stop(StopConfiguration::StringArray(stop))
                    .stream(true)
                    .build()
                    .map_err(|e| format!("request build error: {e}"))?;

                let mut stream = oai
                    .chat()
                    .create_stream(request)
                    .await
                    .map_err(|e| {
                        format!(
                            "stream error: {}",
                            Self::normalize_stream_error(&e.to_string())
                        )
                    })?;

                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            debug!("openai-compat: cancelled");
                            break;
                        }
                        item = stream.next() => match item {
                            Some(Ok(response)) => {
                                // Usage is in the final chunk (most servers)
                                if let Some(usage) = &response.usage {
                                    tok_eval = usage.prompt_tokens as usize;
                                    tok_pred = usage.completion_tokens as usize;
                                }
                                for choice in &response.choices {
                                    if let Some(ref content) = choice.delta.content {
                                        if !content.is_empty() {
                                            tok_pred += 1;
                                            let _ = tx
                                                .send(StreamEvent::Token { content: content.clone() })
                                                .await;
                                        }
                                    }
                                    if choice.finish_reason.is_some() {
                                        break; // finish signal from server
                                    }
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
                Ok(())
            }
            .await;

            let dur = start.elapsed().as_millis() as u64;
            match res {
                Ok(()) => {
                    let _ = tx
                        .send(StreamEvent::Done {
                            tokens_predicted: tok_pred,
                            tokens_evaluated: tok_eval,
                            duration_ms: dur,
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
