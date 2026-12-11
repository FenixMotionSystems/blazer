use crate::tools::ToolType;
use crate::ClientSurface;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentMode {
    pub id: String,
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub top_p: f32,
    pub tools: Vec<ToolType>,
    pub auto_approve_tools: Vec<ToolType>,
    pub context_strategy: ContextStrategy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextStrategy {
    Minimal,    // Only active files
    Smart,      // AST-based selection
    Aggressive, // Maximum context
}

impl AgentMode {
    pub fn rust_embedded() -> Self {
        Self {
            id: "rust_embedded".into(),
            name: "Rust Embedded".into(),
            description: "ESP32, no_std, embassy, embedded-hal".into(),
            system_prompt: include_str!("../../../prompts/modes/rust_embedded.md").into(),
            temperature: 0.1,
            max_tokens: 4096,
            top_p: 0.9,
            tools: vec![
                ToolType::ReadFile,
                ToolType::WriteFile,
                ToolType::EditFile,
                ToolType::Bash,
                ToolType::Search,
                ToolType::Git,
            ],
            auto_approve_tools: vec![ToolType::ReadFile, ToolType::Search],
            context_strategy: ContextStrategy::Smart,
        }
    }

    pub fn typescript_fullstack() -> Self {
        Self {
            id: "typescript".into(),
            name: "TypeScript Full Stack".into(),
            description: "React, Node.js, TypeScript, Tailwind".into(),
            system_prompt: include_str!("../../../prompts/modes/typescript.md").into(),
            temperature: 0.3,
            max_tokens: 4096,
            top_p: 0.95,
            tools: vec![
                ToolType::ReadFile,
                ToolType::WriteFile,
                ToolType::EditFile,
                ToolType::Bash,
                ToolType::Search,
                ToolType::Git,
            ],
            auto_approve_tools: vec![ToolType::ReadFile, ToolType::Search],
            context_strategy: ContextStrategy::Smart,
        }
    }

    pub fn debug() -> Self {
        Self {
            id: "debug".into(),
            name: "Debug Assistant".into(),
            description: "Analyze errors, suggest fixes".into(),
            system_prompt: include_str!("../../../prompts/modes/debug.md").into(),
            temperature: 0.2,
            max_tokens: 2048,
            top_p: 0.9,
            tools: vec![
                ToolType::ReadFile,
                ToolType::Bash,
                ToolType::Search,
                ToolType::Git,
            ],
            auto_approve_tools: vec![ToolType::ReadFile, ToolType::Search, ToolType::Git],
            context_strategy: ContextStrategy::Aggressive,
        }
    }

    pub fn architect() -> Self {
        Self {
            id: "architect".into(),
            name: "Code Architect".into(),
            description: "Planning, design, no code changes".into(),
            system_prompt: include_str!("../../../prompts/modes/architect.md").into(),
            temperature: 0.4,
            max_tokens: 8192,
            top_p: 0.95,
            tools: vec![ToolType::ReadFile, ToolType::Search, ToolType::Git],
            auto_approve_tools: vec![ToolType::ReadFile, ToolType::Search, ToolType::Git],
            context_strategy: ContextStrategy::Aggressive,
        }
    }

    pub fn requires_approval(&self, tool: &ToolType) -> bool {
        !self.auto_approve_tools.contains(tool)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentConfig {
    pub server_url: String,
    pub model_name: String,
    pub default_mode: String,
    pub max_context_tokens: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            server_url: "ws://localhost:8080".into(),
            model_name: "april-v1.6".into(),
            default_mode: "rust_embedded".into(),
            // Same default window as everywhere else (decision of 10-12).
            max_context_tokens: crate::llm::DEFAULT_CONTEXT_WINDOW_TOKENS as usize,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FimRequest {
    pub prefix: String,
    #[serde(default)]
    pub suffix: Option<String>,
    #[serde(default)]
    pub surface: Option<ClientSurface>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub stop: Vec<String>,
    #[serde(default)]
    pub stream: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FimResponse {
    pub completion: String,
    pub provider_id: String,
    pub model: String,
    pub duration_ms: u64,
    pub tokens_used: usize,
}
