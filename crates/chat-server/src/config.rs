use serde::Deserialize;
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub blazer: BlazerDispatchConfig,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Path to web/chat-ui/dist/ (static files).
    /// If None, SPA serving is disabled.
    #[serde(default)]
    pub static_dir: Option<String>,
    #[serde(default)]
    pub cors_origins: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LlmConfig {
    /// Backend: "llamacpp" | "openai_compat" | "lmstudio" | "ollama" | "vllm" | "sglang"
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default = "default_llm_url")]
    pub base_url: String,
    /// Model name — required for OpenAI-compat (LM Studio, Ollama, …), ignored by llama.cpp
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default = "default_ctx")]
    pub context_size: usize,
    #[serde(default = "default_temp")]
    pub temperature: f32,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_top_p")]
    pub top_p: f32,
    #[serde(default)]
    pub stop_sequences: Vec<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// Whether this model supports vision (image) inputs. Defaults to true.
    #[serde(default)]
    pub vision_supported: Option<bool>,
}

impl LlmConfig {
    pub fn to_provider_config(&self) -> blazer_common::llm::ProviderConfig {
        blazer_common::llm::ProviderConfig {
            provider: blazer_common::llm::ProviderKind::from_str(&self.provider),
            base_url: self.base_url.clone(),
            api_key: None,
            model_name: self.model_name.clone(),
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            top_p: self.top_p,
            stop_sequences: self.stop_sequences.clone(),
            reasoning_effort: None,
            vision_supported: self.vision_supported.unwrap_or(true),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct StorageConfig {
    #[serde(default = "default_sessions_dir")]
    pub sessions_dir: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BlazerDispatchConfig {
    #[serde(default = "default_blazer_url")]
    pub server_url: String,
    #[serde(default)]
    pub enabled: bool,
}

// ---------------------------------------------------------------------------
// Defaults
// ---------------------------------------------------------------------------

fn default_provider() -> String {
    "llamacpp".into()
}
fn default_host() -> String {
    "0.0.0.0".into()
}
fn default_port() -> u16 {
    3080
}
fn default_llm_url() -> String {
    "http://localhost:8081".into()
}
fn default_ctx() -> usize {
    8192
}
fn default_temp() -> f32 {
    0.7
}
fn default_max_tokens() -> u32 {
    4096
}
fn default_top_p() -> f32 {
    0.95
}
fn default_sessions_dir() -> String {
    "./data/chat-sessions".into()
}
fn default_blazer_url() -> String {
    "ws://localhost:8080/ws".into()
}

// ---------------------------------------------------------------------------
// Impl
// ---------------------------------------------------------------------------

impl Config {
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let config: Self = toml::from_str(&text)?;
        Ok(config)
    }

    /// Resolve the static file directory (for SPA serving).
    pub fn resolve_static_dir(&self) -> Option<PathBuf> {
        self.server.static_dir.as_ref().map(PathBuf::from)
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            llm: LlmConfig::default(),
            storage: StorageConfig::default(),
            blazer: BlazerDispatchConfig::default(),
        }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            static_dir: None,
            cors_origins: Vec::new(),
        }
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            base_url: default_llm_url(),
            model_name: None,
            context_size: default_ctx(),
            temperature: default_temp(),
            max_tokens: default_max_tokens(),
            top_p: default_top_p(),
            stop_sequences: Vec::new(),
            system_prompt: None,
            vision_supported: None,
        }
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            sessions_dir: default_sessions_dir(),
        }
    }
}

impl Default for BlazerDispatchConfig {
    fn default() -> Self {
        Self {
            server_url: default_blazer_url(),
            enabled: false,
        }
    }
}
