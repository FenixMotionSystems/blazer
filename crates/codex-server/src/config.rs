//! codex-server configuration (loaded from TOML).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,

    #[serde(default)]
    pub llm: LlmConfig,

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

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LlmConfig {
    /// Backend: "llamacpp" | "openai_compat" | "lmstudio" | "ollama" | "vllm" | "sglang"
    #[serde(default = "LlmConfig::default_provider")]
    pub provider: String,
    /// Base URL (see codex_common::llm::ProviderConfig for format)
    pub base_url: String,
    /// Model name — required for OpenAI-compat providers, ignored by llama.cpp
    #[serde(default)]
    pub model_name: Option<String>,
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

    pub fn to_provider_config(&self) -> codex_common::llm::ProviderConfig {
        codex_common::llm::ProviderConfig {
            provider: codex_common::llm::ProviderKind::from_str(&self.provider),
            base_url: self.base_url.clone(),
            model_name: self.model_name.clone(),
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            top_p: self.top_p,
            stop_sequences: self.stop_sequences.clone(),
            vision_supported: self.vision_supported,
        }
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: Self::default_provider(),
            base_url: "http://localhost:8081".into(),
            model_name: None,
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
pub struct StorageConfig {
    pub sessions_dir: String,
    pub shadow_git_dir: String,
    pub worktrees_dir: String,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            sessions_dir: "./data/sessions".into(),
            shadow_git_dir: "./data/shadow-git".into(),
            worktrees_dir: "./data/worktrees".into(),
        }
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AgentConfig {
    pub max_iterations: usize,
    pub tool_timeout_seconds: u64,
    pub auto_approve_read_only: bool,
    /// Per-app system prompt injected before tool definitions.
    /// Defaults to a generic coding assistant prompt if not set.
    #[serde(default)]
    pub system_prompt: Option<String>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_iterations: 50,
            tool_timeout_seconds: 30,
            auto_approve_read_only: true,
            system_prompt: None,
        }
    }
}

// ---------------------------------------------------------------------------

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let text = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("reading config {:?}", path.as_ref()))?;
        toml::from_str(&text).context("parsing config TOML")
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
                None    => break,
            }
        }
        // Fallback: ~/.blazer/config.toml
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)?;
        let global = home.join(".blazer").join("config.toml");
        if global.exists() { Some(global) } else { None }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            llm: LlmConfig::default(),
            storage: StorageConfig::default(),
            agent: AgentConfig::default(),
        }
    }
}
