//! codex-server configuration (loaded from TOML).

use anyhow::{Context, Result};
use codex_common::{expand_env_placeholders, load_dotenv_for_path, ClientSurface, PromptWorkload};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,

    #[serde(default)]
    pub llm: LlmConfig,

    #[serde(default)]
    pub backend: BackendConfig,

    #[serde(default)]
    pub providers: BTreeMap<String, LlmConfig>,

    #[serde(default)]
    pub storage: StorageConfig,

    #[serde(default)]
    pub agent: AgentConfig,
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    /// Directory to serve as the web UI (SPA). Defaults to "web/build".
    /// Set to empty string or omit to disable static file serving.
    #[serde(default)]
    pub web_dir: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".into(),
            port: 8080,
            web_dir: None, // defaults to "web/build" in main.rs
        }
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderSource {
    Local,
    Lan,
    Cloud,
}

impl Default for ProviderSource {
    fn default() -> Self {
        Self::Local
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LlmConfig {
    /// Human-friendly label surfaced to UIs.
    #[serde(default)]
    pub label: Option<String>,
    /// Backend: "llamacpp" | "openai_compat" | "lmstudio" | "ollama" | "vllm" | "sglang"
    #[serde(default = "LlmConfig::default_provider")]
    pub provider: String,
    /// Where this endpoint lives from the app point of view.
    #[serde(default)]
    pub source: ProviderSource,
    /// Base URL (see codex_common::llm::ProviderConfig for format)
    pub base_url: String,
    /// Model name — required for OpenAI-compat providers, ignored by llama.cpp
    #[serde(default)]
    pub model_name: Option<String>,
    /// Optional set of advertised models for UI pickers.
    #[serde(default)]
    pub models: Vec<String>,
    /// Optional inline API key. Prefer `api_key_env` for real deployments.
    #[serde(default)]
    pub api_key: Option<String>,
    /// Optional env var name used to resolve the API key at startup/runtime.
    #[serde(default)]
    pub api_key_env: Option<String>,
    pub context_size: u32,
    pub temperature: f32,
    pub max_tokens: u32,
    pub top_p: f32,
    pub stop_sequences: Vec<String>,
    /// Set true for vision-capable models (GLM-4V, Gemma3n, Qwen-VL…)
    #[serde(default)]
    pub vision_supported: bool,
}

impl LlmConfig {
    fn default_provider() -> String {
        "llamacpp".into()
    }

    pub fn resolved_api_key(&self) -> Option<String> {
        self.api_key
            .clone()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                self.api_key_env
                    .as_ref()
                    .and_then(|name| std::env::var(name).ok())
                    .filter(|value| !value.trim().is_empty())
            })
    }

    pub fn advertised_models(&self) -> Vec<String> {
        let mut models = self.models.clone();
        if let Some(current) = self
            .model_name
            .clone()
            .filter(|value| !value.trim().is_empty())
        {
            if let Some(existing) = models.iter().position(|value| value == &current) {
                if existing != 0 {
                    models.swap(0, existing);
                }
            } else {
                models.insert(0, current);
            }
        }
        models
    }

    pub fn display_name(&self, fallback_id: &str) -> String {
        self.label
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| fallback_id.to_string())
    }

    pub fn to_provider_config(&self) -> codex_common::llm::ProviderConfig {
        codex_common::llm::ProviderConfig {
            provider: codex_common::llm::ProviderKind::from_str(&self.provider),
            base_url: self.base_url.clone(),
            api_key: self.resolved_api_key(),
            model_name: self.model_name.clone(),
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            top_p: self.top_p,
            stop_sequences: self.stop_sequences.clone(),
            vision_supported: self.vision_supported,
        }
    }

    fn resolve_env_placeholders(&mut self) {
        self.label = self
            .label
            .take()
            .map(|value| expand_env_placeholders(&value));
        self.provider = expand_env_placeholders(&self.provider);
        self.base_url = expand_env_placeholders(&self.base_url);
        self.model_name = self
            .model_name
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.models = self
            .models
            .iter()
            .map(|value| expand_env_placeholders(value))
            .filter(|value| !value.trim().is_empty())
            .collect();
        self.api_key = self
            .api_key
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.api_key_env = self
            .api_key_env
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.stop_sequences = self
            .stop_sequences
            .iter()
            .map(|value| expand_env_placeholders(value))
            .collect();
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            label: None,
            provider: Self::default_provider(),
            source: ProviderSource::Local,
            base_url: "http://localhost:8081".into(),
            model_name: None,
            models: Vec::new(),
            api_key: None,
            api_key_env: None,
            context_size: 16384,
            temperature: 0.2,
            max_tokens: 8192,
            top_p: 0.95,
            stop_sequences: vec!["<|im_end|>".into()],
            vision_supported: false,
        }
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BackendConfig {
    /// Provider key from `[providers.<id>]`.
    #[serde(default)]
    pub active_provider: Option<String>,
    /// Enables cloud-only tools such as web/oracle escalation.
    #[serde(default)]
    pub allow_outbound_api: bool,
}

impl Default for BackendConfig {
    fn default() -> Self {
        Self {
            active_provider: None,
            allow_outbound_api: false,
        }
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StorageConfig {
    pub sessions_dir: String,
    pub shadow_git_dir: String,
    pub worktrees_dir: String,
    #[serde(default = "StorageConfig::default_retention_days")]
    pub session_retention_days: u32,
    #[serde(default = "StorageConfig::default_max_count")]
    pub session_max_count: u32,
    #[serde(default = "StorageConfig::default_max_total_mb")]
    pub session_max_total_mb: u32,
}

impl StorageConfig {
    fn default_retention_days() -> u32 {
        90
    }
    fn default_max_count() -> u32 {
        500
    }
    fn default_max_total_mb() -> u32 {
        2048
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            sessions_dir: "./data/sessions".into(),
            shadow_git_dir: "./data/shadow-git".into(),
            worktrees_dir: "./data/worktrees".into(),
            session_retention_days: 90,
            session_max_count: 500,
            session_max_total_mb: 2048,
        }
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AgentConfig {
    pub max_iterations: usize,
    pub tool_timeout_seconds: u64,
    pub auto_approve_read_only: bool,
    /// Assistant identity shown through prompt profiles.
    #[serde(default = "AgentConfig::default_assistant_name")]
    pub assistant_name: String,
    /// Fallback surface when the client does not send one.
    #[serde(default)]
    pub default_surface: ClientSurface,
    /// Fallback workload when the client does not send one.
    #[serde(default)]
    pub default_workload: PromptWorkload,
    /// Per-app system prompt injected before tool definitions.
    /// Appended after the generated prompt profile if not set empty.
    #[serde(default)]
    pub system_prompt: Option<String>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_iterations: 50,
            tool_timeout_seconds: 30,
            auto_approve_read_only: true,
            assistant_name: Self::default_assistant_name(),
            default_surface: ClientSurface::Web,
            default_workload: PromptWorkload::Chat,
            system_prompt: None,
        }
    }
}

impl AgentConfig {
    fn default_assistant_name() -> String {
        "Blazer".into()
    }
}

// ---------------------------------------------------------------------------

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        load_dotenv_for_path(path.as_ref().parent());
        let text = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("reading config {:?}", path.as_ref()))?;
        let mut config: Self = toml::from_str(&text).context("parsing config TOML")?;
        config.resolve_env_placeholders();
        Ok(config)
    }

    /// Search for `codex-server.toml` in CWD → every ancestor → `~/.blazer/config.toml`.
    /// Returns the first path found, or `None` if no config exists anywhere.
    pub fn find_config_file() -> Option<std::path::PathBuf> {
        // Walk CWD upward
        let cwd = std::env::current_dir().ok()?;
        let mut dir: &Path = &cwd;
        loop {
            let candidate = dir.join("codex-server.toml");
            if candidate.exists() {
                return Some(candidate);
            }
            match dir.parent() {
                Some(p) => dir = p,
                None => break,
            }
        }
        // Fallback: ~/.blazer/config.toml
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)?;
        let global = home.join(".blazer").join("config.toml");
        if global.exists() {
            Some(global)
        } else {
            None
        }
    }

    pub fn normalized_provider_configs(&self) -> BTreeMap<String, LlmConfig> {
        if self.providers.is_empty() {
            let mut providers = BTreeMap::new();
            providers.insert("default".into(), self.llm.clone());
            providers
        } else {
            self.providers.clone()
        }
    }

    pub fn active_provider_id(&self) -> String {
        let providers = self.normalized_provider_configs();
        if let Some(id) = self
            .backend
            .active_provider
            .clone()
            .filter(|value| providers.contains_key(value))
        {
            return id;
        }

        if providers.contains_key("default") {
            return "default".into();
        }

        providers
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| "default".into())
    }

    fn resolve_env_placeholders(&mut self) {
        self.server.host = expand_env_placeholders(&self.server.host);
        self.server.web_dir = self
            .server
            .web_dir
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());

        self.llm.resolve_env_placeholders();

        self.backend.active_provider = self
            .backend
            .active_provider
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());

        self.providers = self
            .providers
            .iter()
            .map(|(id, cfg)| {
                let mut resolved = cfg.clone();
                resolved.resolve_env_placeholders();
                (expand_env_placeholders(id), resolved)
            })
            .collect();

        self.storage.sessions_dir = expand_env_placeholders(&self.storage.sessions_dir);
        self.storage.shadow_git_dir = expand_env_placeholders(&self.storage.shadow_git_dir);
        self.storage.worktrees_dir = expand_env_placeholders(&self.storage.worktrees_dir);

        self.agent.system_prompt = self
            .agent
            .system_prompt
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.agent.assistant_name = expand_env_placeholders(&self.agent.assistant_name);
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            llm: LlmConfig::default(),
            backend: BackendConfig::default(),
            providers: BTreeMap::new(),
            storage: StorageConfig::default(),
            agent: AgentConfig::default(),
        }
    }
}
