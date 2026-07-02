use blazer_common::ToolExecution;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Debug)]
#[allow(dead_code)]
pub enum AppStatus {
    Starting,
    Ready,
    Connecting,
    Connected,
    Generating,
    WaitingApproval,
    WaitingUserInput,
    Error(String),
}

#[derive(Clone, Debug)]
pub struct PendingApproval {
    pub id: String,
    pub tool_name: String,
    pub args: serde_json::Value,
    pub risk_warning: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PendingUserQuestion {
    pub question: String,
    pub options: Vec<String>,
    pub allow_freeform: bool,
    pub selected_option: Option<usize>,
    /// Text typed by the user when the freeform option is selected.
    pub freeform_input: String,
    pub freeform_cursor: usize,
}

#[derive(Deserialize)]
pub struct CodexServerToml {
    pub llm: Option<CodexServerTomlLlm>,
    pub backend: Option<CodexServerTomlBackend>,
    pub providers: Option<BTreeMap<String, CodexServerTomlLlm>>,
    #[serde(default)]
    pub agent: CodexServerTomlAgent,
    /// User-defined agent profiles from [agents.*] TOML sections.
    #[serde(default)]
    pub agents: BTreeMap<String, blazer_core::UserAgentProfile>,
}

#[derive(Deserialize, Default)]
pub struct CodexServerTomlAgent {
    #[serde(default)]
    pub generation: blazer_core::UserAgentGenerationConfig,
}

#[derive(Deserialize)]
pub struct CodexServerTomlLlm {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model_name: Option<String>,
    pub model: Option<String>,
    pub models: Option<Vec<String>>,
    pub context_size: Option<u32>,
    #[serde(default)]
    pub model_context_sizes: BTreeMap<String, u32>,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    pub reasoning_effort: Option<String>,
}

#[derive(Deserialize)]
pub struct CodexServerTomlBackend {
    pub active_provider: Option<String>,
    pub auth_namespace: Option<String>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct CodexClientToml {
    pub connection: Option<CodexClientTomlConnection>,
    pub workspace: Option<CodexClientTomlWorkspace>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct CodexClientTomlConnection {
    pub mode: Option<String>,
    pub provider: Option<String>,
    pub auth_namespace: Option<String>,
    pub server_url: Option<String>,
    pub server_provider: Option<String>,
    pub server_model: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub model_name: Option<String>,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    /// "openai" (default) | "anthropic"
    pub api_format: Option<String>,
    /// OpenAI-compatible reasoning effort ("low", "medium", "high", "max", ...).
    pub reasoning_effort: Option<String>,
    /// Remote session-sync slug this project is linked to (the "git remote" for
    /// sessions). Set with `/link <slug>`; used by `/sync` to push/pull.
    pub sync_slug: Option<String>,
    /// User-declared context window per model id, for direct mode. Wins over
    /// models.dev. Empty/absent means "fall back to models.dev autodetect".
    #[serde(default)]
    pub model_context_sizes: BTreeMap<String, u32>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct CodexClientTomlWorkspace {}

#[derive(Clone, Debug)]
pub struct ResolvedLlmConfig {
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
    pub reasoning_effort: Option<String>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerBackendProviderView {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub base_url: String,
    pub active_model: Option<String>,
    pub models: Vec<String>,
    pub context_size: Option<u32>,
    #[serde(default)]
    pub model_context_sizes: BTreeMap<String, u32>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// True when the provider's ACTIVE model supports vision.
    #[serde(default)]
    pub vision_supported: bool,
    /// True when ANY of the provider's models supports vision — used to filter the
    /// vision-route provider picker to vision-capable providers only.
    #[serde(default)]
    pub vision_capable: bool,
    #[serde(default = "default_true")]
    pub api_key_configured: bool,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub configured: bool,
    /// True when `context_size` is the generic fallback (no per-model entry).
    #[serde(default)]
    pub context_is_default: bool,
    /// False for workload-only endpoints (title/OCR) that shouldn't be offered as
    /// a chat provider. Defaults to true so an older server doesn't hide everything.
    #[serde(default = "default_true")]
    pub chat_selectable: bool,
}

pub fn default_true() -> bool {
    true
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerBackendStateView {
    pub active_provider_id: String,
    pub active_provider_label: String,
    #[serde(default)]
    pub active_provider_kind: String,
    pub active_model: Option<String>,
    #[serde(default)]
    pub configured_fim_provider_id: Option<String>,
    #[serde(default)]
    pub configured_vision_provider_id: Option<String>,
    #[serde(default)]
    pub configured_oracle_provider_id: Option<String>,
    #[serde(default)]
    pub configured_ocr_provider_id: Option<String>,
    pub providers: Vec<ServerBackendProviderView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpOverviewView {
    pub enabled: bool,
    pub config_path: Option<String>,
    pub servers: Vec<ServerMcpServerView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpActionView {
    pub enabled: bool,
    pub config_path: Option<String>,
    pub server: ServerMcpServerView,
    pub message: Option<String>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpConfigPathView {
    pub config_path: String,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpRemoveView {
    pub ok: bool,
    pub enabled: bool,
    pub config_path: String,
    pub removed: String,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpServerView {
    pub name: String,
    pub status: String,
    pub display: String,
    pub connected: bool,
    pub tool_count: usize,
    pub resource_count: usize,
    pub prompt_count: usize,
    pub resources: Vec<String>,
    pub prompts: Vec<String>,
    pub last_error: Option<String>,
    pub retry_in_secs: Option<u64>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpResourcesView {
    pub enabled: bool,
    pub resources: Vec<ServerMcpResourceView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpResourceView {
    pub server: String,
    pub uri: String,
    pub name: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpPromptsView {
    pub enabled: bool,
    pub prompts: Vec<ServerMcpPromptView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpRegistryView {
    pub entries: Vec<ServerMcpRegistryEntryView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpRegistryEntryView {
    pub name: String,
    pub description: String,
    pub homepage: String,
    pub install_command: Option<String>,
    pub categories: Vec<String>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpPromptView {
    pub server: String,
    pub name: String,
    pub description: Option<String>,
    pub arguments: Vec<ServerMcpPromptArgumentView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpPromptArgumentView {
    pub name: String,
    #[allow(dead_code)]
    pub description: Option<String>,
    pub required: bool,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackendCompletionResponse {
    pub content: String,
}

pub struct StreamingResponse {
    pub thinking: String,
    pub content: String,
    pub tool_results: Vec<ToolExecution>,
    #[allow(dead_code)]
    pub partial_tool: Option<String>,
    pub last_error: Option<String>,
    pub finish_reason: Option<String>,
    pub duration_ms: Option<u64>,
    pub last_input_tokens: u64,
    pub last_output_tokens: u64,
    pub content_chunks: usize,
    pub thinking_chunks: usize,
}

impl StreamingResponse {
    pub fn new() -> Self {
        Self {
            thinking: String::new(),
            content: String::new(),
            tool_results: vec![],
            partial_tool: None,
            last_error: None,
            finish_reason: None,
            duration_ms: None,
            last_input_tokens: 0,
            last_output_tokens: 0,
            content_chunks: 0,
            thinking_chunks: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ToolStub {
    pub tool_name: String,
    pub args: serde_json::Value,
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct ScrollArea {
    pub area: ratatui::layout::Rect,
    pub total_lines: usize,
    pub visible_height: usize,
    pub max_scroll: usize,
}

#[derive(Clone)]
pub struct ClickableRegion {
    pub rect: ratatui::layout::Rect,
    pub action: ClickAction,
}

#[derive(Clone)]
pub enum ClickAction {
    ToggleThinking(String),
    ToggleTool(String),
    OpenToolModal(ToolExecution),
    SelectCommand(usize),
    SelectMode(usize),
    SelectMention(usize),
    SelectApproval(usize),
    SelectUserQuestionOption(usize),
    RemoveImage(usize),
    PreviewImage(usize),
    /// Open the image preview modal for a file path extracted from a tool result.
    OpenImagePreview(String),
    // Modal item selection (visual index into filtered list)
    SelectProviderEntry(usize),
    SelectModelEntry(usize),
    SelectSessionEntry(usize),
    // Sync modal (Target screen: pick a target row; Sessions screen: toggle
    // a diff row's checkbox; both screens also expose Push/Pull/Confirm as
    // real buttons per spec).
    SyncSelectTarget(usize), // usize::MAX = "nuevo"
    SyncToggleSession(usize),
    SyncToggleMemory(usize),
    SyncSetPush,
    SyncSetPull,
    SyncConfirm,
}

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_workspace_max_context_is_ignored_not_error() {
        let toml = r#"
[connection]
mode = "server"
[workspace]
max_context_tokens = 262144
"#;
        let parsed: super::CodexClientToml = toml::from_str(toml).expect("legacy config must load");
        assert!(parsed.connection.is_some());
    }
}
