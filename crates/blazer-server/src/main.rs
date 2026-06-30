// mimalloc returns freed memory to the OS (glibc retains it), keeping the server's
// RSS tracking live usage instead of ballooning under tool-call load.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use anyhow::Result;
use axum::{
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Json, Multipart, Path, Query, State,
    },
    http::StatusCode,
    middleware,
    response::IntoResponse,
    routing::{delete, get, post, put},
    Router,
};
use blazer_common::llm::{
    create_provider, load_direct_provider_catalog, ChatInput, ChatMessage as LlmChatMessage,
    ImageAttachment, StreamEvent,
};
use blazer_common::{
    build_memory_prompt_with_roots, build_system_prompt_with_options, ClientContext, ClientMessage,
    ClientSurface, FimRequest, FimResponse, MemoryRoot, MemoryScope, PromptExecutionMode,
    PromptProfile, PromptWorkload, ServerMessage, ToolType,
};
use blazer_core::lsp::hook::LspDiagnosticsHook;
use blazer_core::{
    find_project_root, load_protocol_session, load_protocol_sessions, run_git,
    sanitize_session_preview, sanitize_session_title, session_has_locked_title, AgentBuilder,
    AgentMessage, PermissionMode, SessionStore, WorkspaceChangeHook, Worktree, WorktreeManager,
    WorktreeStatus,
};
use futures::{SinkExt, StreamExt};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;
use tower_http::{
    cors::{Any, CorsLayer},
    services::{ServeDir, ServeFile},
};
use tracing::{debug, error, info, warn};

mod api_auth;
mod backend;
mod agentes;
mod coder;
mod config;
mod files;
mod github;
mod host_capabilities;
mod mcp_config;
mod relay;
mod runner;
mod session_manager;
mod sessions;
mod memory_api;
mod sync;
mod doc_convert;
mod knowledge_search_impl;

use backend::{
    AddProviderRequest, BackendManager, RefreshModelsRequest, SelectBackendRequest,
    UpdateBackendRequest, UpdateBackendRoutesRequest,
};
use blazer_mcp::McpDetectionHook;
use config::Config;
use files::{
    attachment_context_note, current_workspace_id, ensure_session_workspace, global_memory_dir,
    list_session_artifacts, list_session_files, load_session_artifact, load_session_file,
    platform_memory_dir, publish_artifact, repo_worktree_dir, save_base64_uploads, save_uploads,
    session_workspace_dir, workspace_memory_dir, workspace_sessions_dir,
};
use host_capabilities::{build_host_capabilities_manifest, build_host_capabilities_prompt_hint, build_builder_system_prompt};
use session_manager::{AgentHandle, SessionManager};
use sessions::{
    delete_session_handler, export_session_handler, import_session_handler, list_sessions_handler,
    rename_session_handler,
};

/// Returns the sessions base directory from config.
pub(crate) fn sessions_dir(config: &Config) -> PathBuf {
    sessions_dir_for_surface(config, None)
}

pub(crate) fn sessions_dir_for_surface(config: &Config, surface: Option<ClientSurface>) -> PathBuf {
    let surface = surface.unwrap_or(config.agent.default_surface);
    PathBuf::from(&config.storage.sessions_dir).join(surface.as_str())
}

/// Old workspace-scoped path (pre-stable-sessions migration). Only used for migration.
pub(crate) fn legacy_sessions_dir(config: &Config) -> PathBuf {
    workspace_sessions_dir(&PathBuf::from(&config.storage.worktrees_dir))
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub backend: Arc<BackendManager>,
    pub mcp_manager: Arc<RwLock<Option<Arc<blazer_mcp::McpConnectionManager>>>>,
    pub github: Arc<RwLock<github::GithubState>>,
    pub coder_manager: Arc<coder::CoderManager>,
    pub session_manager: Arc<SessionManager>,
    pub accounts: api_auth::Accounts,
    pub accounts_path: Arc<std::path::PathBuf>,
}

#[derive(Clone, Debug)]
struct AutonomousRepoContext {
    project_root: PathBuf,
    repo_dir: PathBuf,
    base_ref: String,
    branch: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackendCompleteRequest {
    system: String,
    prompt: String,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    temperature: Option<f32>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BackendCompleteResponse {
    content: String,
    provider_id: String,
    model: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackendTitleRequest {
    message: String,
}

#[derive(serde::Deserialize)]
struct FimInfillRequest {
    input_prefix: String,
    #[serde(default)]
    input_suffix: String,
    #[serde(default)]
    n_predict: Option<u32>,
    #[serde(default)]
    temperature: Option<f32>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteToolExecuteRequest {
    tool_name: String,
    args: serde_json::Value,
    /// Project context from the calling core (for server-hosted tools like
    /// knowledge_search). Absent on older clients → handler falls back.
    #[serde(default)]
    project: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteToolExecuteResponse {
    success: bool,
    output: String,
    #[serde(default)]
    error: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpOverviewResponse {
    enabled: bool,
    config_path: Option<String>,
    servers: Vec<McpServerView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpActionResponse {
    enabled: bool,
    config_path: Option<String>,
    server: McpServerView,
    message: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpConfigPathResponse {
    config_path: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpConfigUpsertRequest {
    name: String,
    server_type: String,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<std::collections::HashMap<String, String>>,
    url: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpConfigRemoveRequest {
    name: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpServerView {
    name: String,
    status: String,
    display: String,
    connected: bool,
    tool_count: usize,
    resource_count: usize,
    prompt_count: usize,
    resources: Vec<String>,
    prompts: Vec<String>,
    last_error: Option<String>,
    retry_in_secs: Option<u64>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpResourcesResponse {
    enabled: bool,
    resources: Vec<McpResourceView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpResourceView {
    server: String,
    uri: String,
    name: String,
    description: Option<String>,
    mime_type: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpPromptsResponse {
    enabled: bool,
    prompts: Vec<McpPromptView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpPromptView {
    server: String,
    name: String,
    description: Option<String>,
    arguments: Vec<McpPromptArgumentView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpPromptArgumentView {
    name: String,
    description: Option<String>,
    required: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpRegistryResponse {
    entries: Vec<McpRegistryEntryView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct McpRegistryEntryView {
    name: String,
    description: String,
    homepage: String,
    install_command: Option<String>,
    categories: Vec<String>,
}

#[derive(serde::Deserialize, Default)]
struct McpRegistryQuery {
    query: Option<String>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct McpFilterQuery {
    server: Option<String>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ToolSchemaQuery {
    provider: Option<String>,
    model: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolCatalogItemView {
    id: String,
    description: String,
    parameters: serde_json::Value,
    guidance: serde_json::Value,
    read_only: bool,
    destructive: bool,
    network: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishArtifactRequest {
    source_path: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    move_source: Option<bool>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkloadCapability {
    provider_id: String,
    active_model: Option<String>,
    models: Vec<String>,
    vision_supported: bool,
    context_size: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    candidate_models: Option<Vec<CandidateModel>>,
}

#[derive(serde::Serialize)]
struct CandidateModel {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<u32>,
}

impl WorkloadCapability {
    fn from_handle(handle: &backend::BackendProviderHandle) -> Self {
        WorkloadCapability {
            provider_id: handle.id.clone(),
            active_model: handle.config.model_name.clone(),
            models: handle.config.advertised_models(),
            vision_supported: handle.config.vision_supported_for_active_model(),
            context_size: handle.config.context_size_for_active_model(),
            candidate_models: None,
        }
    }

    fn with_candidate_models(mut self, models: Vec<CandidateModel>) -> Self {
        if !models.is_empty() {
            self.candidate_models = Some(models);
        }
        self
    }
}

fn build_candidate_models(
    provider_id: &str,
    base_url: &str,
    vision_only: bool,
) -> Vec<CandidateModel> {
    let candidates: Vec<blazer_common::llm::DirectProviderCatalogEntry> =
        blazer_common::models_dev::cached_entries()
            .into_iter()
            .chain(blazer_common::models_dev::baked_snapshot())
            .collect();
    let Some(entry) = backend::select_catalog_enrichment(provider_id, base_url, &candidates) else {
        return Vec::new();
    };
    entry
        .models
        .iter()
        .filter(|model| {
            if vision_only {
                *entry.model_vision_support.get(*model).unwrap_or(&false)
            } else {
                true
            }
        })
        .map(|model| CandidateModel {
            id: model.clone(),
            vision: entry.model_vision_support.get(model).copied(),
            context: entry.model_context_sizes.get(model).copied(),
        })
        .collect()
}

fn normalize_inline_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_inline(value: &str, max_chars: usize) -> String {
    let normalized = normalize_inline_text(value);
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    format!(
        "{}…",
        normalized
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim()
    )
}

/// Try to extract a value from a line like "Title: some text" or "TITLE: some text".
fn extract_labeled_line(raw: &str, label: &str) -> Option<String> {
    // Accept the English label and common Spanish equivalents (the model often
    // replies in the user's language), each optionally wrapped in markdown bold
    // (`**Title:**`) or other leading punctuation/emphasis. Match on the part
    // before the first colon, after stripping `*`, `#`, `-` and whitespace.
    let label_lower = label.to_lowercase();
    let labels: Vec<&str> = match label_lower.as_str() {
        "title" => vec!["title", "título", "titulo"],
        "summary" => vec!["summary", "resumen", "sumario"],
        other => vec![other],
    };
    for line in raw.lines() {
        let Some(colon_pos) = line.find(':') else {
            continue;
        };
        let head = line[..colon_pos]
            .trim()
            .trim_matches(|c: char| {
                c == '*' || c == '#' || c == '-' || c == '_' || c.is_whitespace()
            })
            .to_lowercase();
        if labels.iter().any(|l| head == *l) {
            // Strip trailing markdown emphasis the colon may sit inside
            // (`**Title:** value` → the `**` after the colon).
            let after = line[colon_pos + 1..]
                .trim()
                .trim_start_matches(|c: char| c == '*' || c == '_' || c.is_whitespace());
            let content = normalize_inline_text(after);
            if !content.is_empty() {
                return Some(content);
            }
        }
    }
    None
}

/// Extract `<TAG>…</TAG>` content, tolerant of the sloppiness a local model
/// (e.g. qwen) emits: any case (`<title>`, `<Title>`), inner whitespace
/// (`< TITLE >`), and leaked reasoning before the real tag. Matches on a
/// lowercased, whitespace-stripped view but returns the slice from the original.
fn extract_meta_tag(raw: &str, tag: &str) -> Option<String> {
    let tag_lower = tag.to_lowercase();
    // Build a char-index map: for each byte offset in `raw`, the lowercase char.
    // Simpler: scan the lowercased string for `<...tag...>` allowing spaces.
    let lower = raw.to_lowercase();
    let bytes = lower.as_bytes();

    // Find an opening tag `<` [ws] tag [ws] `>` starting at or after `from`.
    let find_tag = |from: usize, closing: bool| -> Option<(usize, usize)> {
        let mut i = from;
        while let Some(rel) = lower[i..].find('<') {
            let lt = i + rel;
            let mut j = lt + 1;
            // optional slash for closing tag
            let want_slash = closing;
            let mut saw_slash = false;
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'/' {
                saw_slash = true;
                j += 1;
                while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                    j += 1;
                }
            }
            if saw_slash == want_slash && lower[j..].starts_with(&tag_lower) {
                let mut k = j + tag_lower.len();
                while k < bytes.len() && (bytes[k] as char).is_whitespace() {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'>' {
                    // (lt, end-after-`>`)
                    return Some((lt, k + 1));
                }
            }
            i = lt + 1;
        }
        None
    };

    let (_open_lt, open_end) = find_tag(0, false)?;
    let (close_lt, _close_end) = find_tag(open_end, true)?;
    let content = normalize_inline_text(&raw[open_end..close_lt]);
    if content.is_empty() {
        None
    } else {
        Some(content)
    }
}

fn fallback_session_title(first_user: &str) -> String {
    let normalized = normalize_inline_text(first_user).to_lowercase();
    let normalized_trimmed = normalized
        .trim_start_matches(|ch: char| {
            matches!(ch, '.' | ',' | ':' | ';' | '!' | '?' | '-' | '¡' | '¿')
        })
        .trim()
        .to_string();
    let greetings = ["hola", "hello", "hi", "hey", "buenas"];
    if greetings.iter().any(|greeting| {
        normalized_trimmed == *greeting
            || normalized_trimmed.starts_with(&format!("{} ", greeting))
            || normalized_trimmed.starts_with(&format!("{}.", greeting))
            || normalized_trimmed.starts_with(&format!("{}?", greeting))
    }) {
        return "Saludo amistoso".to_string();
    }
    if normalized_trimmed.starts_with("que es ")
        || normalized_trimmed.starts_with("qué es ")
        || normalized_trimmed.starts_with("what is ")
    {
        return "Consulta conceptual".to_string();
    }
    if normalized_trimmed.contains("debug") && normalized_trimmed.contains("ui") {
        return "Debug de la UI web".to_string();
    }
    if normalized_trimmed.contains("markdown") {
        return "Test de renderizado Markdown".to_string();
    }
    if normalized_trimmed.contains("system prompt") {
        return "Inspección del system prompt".to_string();
    }
    truncate_inline(first_user, 48)
}

/// llama.cpp serves `/infill` at the root, while a provider base URL is often
/// `…/v1` (the OpenAI-compatible base). Strip a trailing `/v1` and append
/// `/infill`.
fn infill_url_from_base(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let root = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    format!("{}/infill", root)
}

fn metadata_needs_refresh(
    session_name: &str,
    session_preview: Option<&str>,
    first_user: &str,
) -> bool {
    let normalized_name = normalize_inline_text(session_name).to_lowercase();
    let raw_title = normalize_inline_text(&truncate_inline(first_user, 60)).to_lowercase();
    let title_is_valid = sanitize_session_title(session_name).is_some();
    let preview_is_valid = session_preview.and_then(sanitize_session_preview).is_some();
    normalized_name.is_empty()
        || !title_is_valid
        || normalized_name == "new conversation"
        || normalized_name == "nueva conversación"
        || normalized_name == "nuevo chat"
        || normalized_name == raw_title
        || !preview_is_valid
}

fn copy_dir_recursive(from: &std::path::Path, to: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let source_path = entry.path();
        let target_path = to.join(entry.file_name());
        if source_path.is_dir() {
            copy_dir_recursive(&source_path, &target_path)?;
        } else {
            std::fs::copy(&source_path, &target_path)?;
        }
    }
    Ok(())
}

fn move_dir_with_fallback(from: &std::path::Path, to: &std::path::Path) -> Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_dir_recursive(from, to)?;
            std::fs::remove_dir_all(from)?;
            Ok(())
        }
    }
}

fn current_project_root() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    find_project_root(Some(&cwd))
}

/// Resolve a chat turn's project root from its slug (`agentes-phase3-knowledge-rag`:
/// knowledge_search resolves from "the session's current project"). Returns the
/// project dir under `projects_root` when the slug is safe and the dir exists,
/// else None. Pure (no `AppState`) so it is unit-testable.
fn project_root_for_slug(projects_root: &std::path::Path, project: Option<&str>) -> Option<PathBuf> {
    project
        .map(str::trim)
        .filter(|s| !s.is_empty() && crate::sync::is_safe_slug(s))
        .map(|slug| projects_root.join(slug))
        .filter(|p| p.is_dir())
}

fn is_git_repo(path: &std::path::Path) -> bool {
    run_git(path, &["rev-parse", "--is-inside-work-tree"]).is_ok()
}

fn git_branch(path: &std::path::Path) -> Option<String> {
    run_git(path, &["branch", "--show-current"])
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

async fn ensure_autonomous_repo_context(
    config: &Config,
    session_id: &str,
    task_description: &str,
) -> Result<Option<AutonomousRepoContext>> {
    let Some(project_root) = current_project_root() else {
        return Ok(None);
    };
    if !is_git_repo(&project_root) {
        return Ok(None);
    }

    let storage_root = PathBuf::from(&config.storage.worktrees_dir);
    let _ = ensure_session_workspace(&storage_root, session_id).await?;
    let repo_dir = repo_worktree_dir(&storage_root, session_id);

    if is_git_repo(&repo_dir) {
        let base_ref = git_branch(&project_root).unwrap_or_else(|| "HEAD".to_string());
        let branch = git_branch(&repo_dir);
        return Ok(Some(AutonomousRepoContext {
            project_root,
            repo_dir,
            base_ref,
            branch,
        }));
    }

    if repo_dir.exists() {
        let _ = std::fs::remove_dir_all(&repo_dir);
    }

    let manager = WorktreeManager::new(&project_root);
    let base_ref = manager
        .current_branch()?
        .unwrap_or_else(|| "HEAD".to_string());
    let worktree = manager.create_at_path(session_id, task_description, &base_ref, &repo_dir)?;

    Ok(Some(AutonomousRepoContext {
        project_root,
        repo_dir,
        base_ref,
        branch: Some(worktree.branch),
    }))
}

fn cleanup_autonomous_repo_context(config: &Config, session_id: &str) {
    let Some(project_root) = current_project_root() else {
        return;
    };
    if !is_git_repo(&project_root) {
        return;
    }

    let storage_root = PathBuf::from(&config.storage.worktrees_dir);
    let repo_dir = repo_worktree_dir(&storage_root, session_id);
    if !repo_dir.exists() || !is_git_repo(&repo_dir) {
        return;
    }

    let branch = git_branch(&repo_dir).unwrap_or_else(|| format!("blazer/{}", session_id));
    let manager = WorktreeManager::new(&project_root);
    let worktree = Worktree {
        branch: branch.clone(),
        base_branch: "HEAD".to_string(),
        path: repo_dir.clone(),
        session_id: session_id.to_string(),
        task_description: "autonomous session cleanup".to_string(),
        status: WorktreeStatus::Active,
        created_at: 0,
    };

    if let Err(error) = manager.remove(&worktree) {
        warn!(
            "Failed to remove session worktree {}: {}",
            repo_dir.display(),
            error
        );
    }
    let _ = run_git(&project_root, &["branch", "-D", &branch]);
}

fn migrate_sessions_base_dir(
    legacy_dir: &std::path::Path,
    target_dir: &std::path::Path,
) -> Result<usize> {
    if legacy_dir == target_dir || !legacy_dir.exists() {
        return Ok(0);
    }

    std::fs::create_dir_all(target_dir)?;
    let mut migrated = 0usize;

    let _ = blazer_core::migrate_flat_sessions(legacy_dir);

    for entry in std::fs::read_dir(legacy_dir)?.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy().to_string();

        if name == "index.json" {
            let target_index = target_dir.join("index.json");
            if !target_index.exists() {
                let _ = std::fs::copy(&path, &target_index);
            }
            continue;
        }

        if !path.is_dir() {
            continue;
        }

        let Some(session_id) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        let target_session_dir = blazer_core::session_dir(target_dir, session_id);
        if target_session_dir.exists() {
            continue;
        }
        if !blazer_core::session_file_path(legacy_dir, session_id).exists() {
            continue;
        }

        move_dir_with_fallback(&path, &target_session_dir)?;
        migrated += 1;
    }

    Ok(migrated)
}

async fn complete_with_backend(
    state: Arc<AppState>,
    system: String,
    prompt: String,
    max_tokens: u32,
    temperature: f32,
) -> Result<String> {
    let active = state.backend.active_provider_handle().await?;
    complete_with_handle(active, system, prompt, max_tokens, temperature).await
}

async fn complete_with_handle(
    handle: backend::BackendProviderHandle,
    system: String,
    prompt: String,
    max_tokens: u32,
    temperature: f32,
) -> Result<String> {
    let mut config = handle.config.to_provider_config_for(&handle.id);
    config.max_tokens = max_tokens;
    config.temperature = temperature;
    let provider = create_provider(config);
    let mut rx = provider.stream_completion(
        ChatInput {
            system,
            messages: vec![LlmChatMessage::text("user", prompt)],
            ..Default::default()
        },
        CancellationToken::new(),
    );
    let mut content = String::new();

    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content: chunk } => content.push_str(&chunk),
            StreamEvent::Done { .. } => break,
            StreamEvent::Error { message } => return Err(anyhow::anyhow!(message)),
        }
    }

    Ok(content.trim().to_string())
}

/// OpenCode's title-generation system prompt. The Gemma title model was
/// fine-tuned against this; the "same language as the user message" rule is
/// what makes it title Spanish input correctly.
const OPENCODE_TITLE_PROMPT: &str = "You are a title generator. You output ONLY a thread title. Nothing else.\n\n<task>\nGenerate a brief title that would help the user find this conversation later.\n\nFollow all rules in <rules>\nUse the <examples> so you know what a good title looks like.\nYour output must be:\n- A single line\n- ≤50 characters\n- No explanations\n</task>\n\n<rules>\n- you MUST use the same language as the user message you are summarizing\n- Title must be grammatically correct and read naturally - no word salad\n- Never include tool names in the title (e.g. \"read tool\", \"bash tool\", \"edit tool\")\n- Focus on the main topic or question the user needs to retrieve\n- Vary your phrasing - avoid repetitive patterns like always starting with \"Analyzing\"\n- When a file is mentioned, focus on WHAT the user wants to do WITH the file, not just that they shared it\n- Keep exact: technical terms, numbers, filenames, HTTP codes\n- Remove: the, this, my, a, an\n- Never assume tech stack\n- Never use tools\n- NEVER respond to questions, just generate a title for the conversation\n- The title should NEVER include \"summarizing\" or \"generating\" when generating a title\n- DO NOT SAY YOU CANNOT GENERATE A TITLE OR COMPLAIN ABOUT THE INPUT\n- Always output something meaningful, even if the input is minimal.\n- If the user message is short or conversational (e.g. \"hello\", \"lol\", \"what's up\", \"hey\"): create a title that reflects the user's tone or intent (such as Greeting, Quick check-in, Light chat, Intro message, etc.)\n</rules>\n\n<examples>\n\"debug 500 errors in production\" -> Debugging production 500 errors\n\"refactor user service\" -> Refactoring user service\n\"why is app.js failing\" -> app.js failure investigation\n\"implement rate limiting\" -> Rate limiting implementation\n\"how do I connect postgres to my API\" -> Postgres API connection\n</examples>";

/// Heuristic guard: does `value` look like a title rather than a continuation
/// the model produced by accident? Titles are short and not full sentences.
fn looks_like_title(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return false;
    }
    let words = v.split_whitespace().count();
    let chars = v.chars().count();
    // Titles are <= ~10 words and not very long. Reject obvious sentences.
    words <= 10 && chars <= 70
}

/// Generate a session title for `user_message` using the dedicated title
/// provider (OpenCode prompt + guard). Returns `None` when no title provider is
/// configured or the result doesn't look like a title — callers then fall back
/// to the qwen `<META>` flow. The title provider is a separate, configurable
/// endpoint, so this call runs in parallel with the main agent turn.
async fn generate_title(state: Arc<AppState>, user_message: &str) -> Option<String> {
    if !state.backend.has_title_provider().await {
        return None;
    }
    let handle = state.backend.title_provider_handle().await.ok()?;
    let raw = complete_with_handle(
        handle,
        OPENCODE_TITLE_PROMPT.to_string(),
        truncate_inline(user_message, 500),
        32,
        0.2,
    )
    .await
    .ok()?;
    let candidate = raw.lines().next().unwrap_or("").trim().to_string();
    if looks_like_title(&candidate) {
        sanitize_session_title(&candidate)
    } else {
        None
    }
}

async fn ensure_session_metadata(
    state: Arc<AppState>,
    session_id: String,
    surface: ClientSurface,
) -> Result<()> {
    let dir = sessions_dir_for_surface(&state.config, Some(surface));
    let Some((session, messages)) = load_protocol_session(&dir, &session_id)? else {
        return Ok(());
    };
    if session.ephemeral {
        return Ok(());
    }

    // Name-once: if the title is user-locked, never auto-regenerate.
    if session_has_locked_title(&dir, &session_id) {
        return Ok(());
    }

    let first_user = messages
        .iter()
        .find(|message| matches!(message.role, blazer_common::MessageRole::User))
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty());
    // Use the LAST assistant message for the preview (most recent context).
    let last_assistant = messages
        .iter()
        .rev()
        .find(|message| matches!(message.role, blazer_common::MessageRole::Assistant))
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty());
    // Use the LAST user message for context if available, else first.
    let last_user = messages
        .iter()
        .rev()
        .find(|message| matches!(message.role, blazer_common::MessageRole::User))
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty())
        .or(first_user);

    let (Some(representative_user), Some(last_assistant)) = (last_user, last_assistant) else {
        return Ok(());
    };
    let first_user_for_fallback = first_user.unwrap_or(representative_user);

    // Name-once: only generate metadata when the session has no usable title yet.
    // Once a real title exists (LLM-generated or user-set), return early.
    if !metadata_needs_refresh(
        &session.name,
        session.preview.as_deref(),
        first_user_for_fallback,
    ) {
        return Ok(());
    }

    // Preferred path: the dedicated title route (separate, parallel endpoint).
    let mut title = generate_title(state.clone(), representative_user).await;
    // The title model emits no summary; use a heuristic preview on the happy path.
    let mut preview = title.as_ref().map(|_| truncate_inline(last_assistant, 90));

    // Fallback: the qwen `<META>` flow (title + summary in one call) when no
    // title provider is configured or it returned something unusable.
    if title.is_none() {
        let system = "/no_think Write a 2-6 word title and a one-sentence summary (max 90 chars) for this conversation. Output ONLY this XML, nothing else:\n<META><TITLE>title goes here</TITLE><SUMMARY>summary goes here</SUMMARY></META>".to_string();
        let prompt = format!(
            "Last user message:\n{}\n\nLast assistant reply:\n{}",
            truncate_inline(representative_user, 500),
            truncate_inline(last_assistant, 700),
        );
        let raw = complete_with_backend(state.clone(), system, prompt, 512, 0.2).await?;
        title = Some(
            extract_meta_tag(&raw, "TITLE")
                .or_else(|| extract_labeled_line(&raw, "title"))
                .and_then(|value| sanitize_session_title(&value))
                .unwrap_or_else(|| fallback_session_title(first_user_for_fallback)),
        );
        preview = Some(
            extract_meta_tag(&raw, "SUMMARY")
                .or_else(|| extract_labeled_line(&raw, "summary"))
                .and_then(|value| sanitize_session_preview(&value))
                .unwrap_or_else(|| truncate_inline(last_assistant, 90)),
        );
    }

    let title = title.unwrap_or_else(|| fallback_session_title(first_user_for_fallback));
    let preview = preview.unwrap_or_else(|| truncate_inline(last_assistant, 90));

    let mut store = SessionStore::new_in_dir(dir, &session_id)?;
    store.append_metadata(Some(&title), Some(&preview), None)?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("blazer_server=debug,tower_http=debug")
        .init();

    // Internal server-to-server token: generated once at startup and exported
    // into our own process env so the agents we spawn inherit it. Tools that call
    // back into /api/tools/execute (artifact runner, workspace_manage, …) send it
    // as the bearer to pass the auth middleware without a user account. Generated
    // here (not read from deploy env) so it rotates per process and is never on disk.
    if std::env::var("BLAZER_INTERNAL_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty())
        .is_none()
    {
        use rand::RngCore;
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        use base64::Engine as _;
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        std::env::set_var("BLAZER_INTERNAL_TOKEN", token);
    }

    // Config resolution: explicit arg → CWD + ancestors → ~/.blazer/config.toml → defaults.
    //
    // Footgun guard: a config file that EXISTS but fails to parse used to fall back
    // to built-in defaults SILENTLY (line was `unwrap_or_default()`), so a single
    // missing field in a [providers.*] block left the server running on the wrong
    // model/providers/OCR with no clue why. Scream loudly instead.
    let load_or_scream = |path: &std::path::Path| -> Config {
        match Config::load(path) {
            Ok(cfg) => cfg,
            Err(e) => {
                error!("================== CONFIG PARSE FAILED ==================");
                error!("file : {}", path.display());
                error!("error: {:#}", e);
                error!("Falling back to BUILT-IN DEFAULTS — every provider / model /");
                error!("OCR setting in this file is IGNORED. One missing required field");
                error!("in any [providers.*] block (context_size, temperature, max_tokens,");
                error!("top_p, stop_sequences, vision_supported, …) fails the WHOLE TOML.");
                error!("========================================================");
                Config::default()
            }
        }
    };

    let config = Arc::new(match std::env::args().nth(1) {
        Some(path) => {
            info!("Loading config from arg: {}", path);
            load_or_scream(std::path::Path::new(&path))
        }
        None => match Config::find_config_file() {
            Some(found) => {
                info!("Found config at {}", found.display());
                load_or_scream(&found)
            }
            None => {
                warn!("No blazer-server.toml found in CWD or ancestors — using defaults");
                Config::default()
            }
        },
    });

    // Inject BLAZER_SERVER_URL for the in-process agent so tools that call back
    // (artifact_publish, workspace_manage, …) can reach the server.  Mirrors the
    // BLAZER_INTERNAL_TOKEN injection above — only set when not already present
    // so a deploy-time override wins.
    if std::env::var("BLAZER_SERVER_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .is_none()
    {
        let host = if config.server.host.is_empty()
            || config.server.host == "0.0.0.0"
            || config.server.host == "[::]"
            || config.server.host == "[::0]"
        {
            "127.0.0.1"
        } else {
            &config.server.host
        };
        let url = format!("http://{}:{}", host, config.server.port);
        std::env::set_var("BLAZER_SERVER_URL", &url);
        info!("Injected BLAZER_SERVER_URL={url} for in-process agent");
    }

    blazer_core::tools::bash::cleanup_old_tmp_files();

    let backend = Arc::new(BackendManager::new(&config)?);
    if let Ok(active) = backend.active_provider_handle().await {
        info!(
            host = %config.server.host,
            port = config.server.port,
            provider_id = %active.id,
            provider_kind = %active.config.provider,
            llm_url = %active.config.base_url,
            model = ?active.config.model_name,
            "Starting Codex Server"
        );
    }
    let mut mcp_manager = None;
    if let Ok(Some(mcp_config)) = mcp_config::McpConfig::load_default() {
        info!(
            "Loading MCP config with {} servers",
            mcp_config.mcp_servers.len()
        );
        let mgr = Arc::new(blazer_mcp::McpConnectionManager::new(
            mcp_config.mcp_servers,
        ));
        let mgr_c = Arc::clone(&mgr);
        tokio::spawn(async move {
            if let Err(e) = mgr_c.connect_all().await {
                warn!("MCP servers initial connection failed: {}", e);
            }
        });
        mcp_manager = Some(mgr);
    }

    tokio::spawn(async {
        let _ = blazer_common::models_dev::refresh_cache_if_stale().await;
    });

    // Idempotently install the baked agent-builder seed skill
    let base = dirs::home_dir().unwrap_or_default().join(".blazer");
    if let Err(e) = blazer_core::tools::skills::ensure_seed_skill_installed(&base) {
        tracing::warn!("Failed to ensure seed skill is installed: {}", e);
    }

    // Periodic skills audit: prune consistently-failing skills in background.
    // Gated by `skills_audit_interval_hours > 0` in config (default 0 = disabled).
    if config.agent.skills_audit_interval_hours > 0 {
        let interval_hours = config.agent.skills_audit_interval_hours;
        tokio::spawn(async move {
            let base = dirs::home_dir().unwrap_or_default().join(".blazer");
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(interval_hours * 3600)).await;
                match blazer_core::tools::skills_audit::audit_skills(&base).await {
                    Ok(n) if n > 0 => {
                        tracing::info!(pruned = n, "skills audit: archived {} failing skill(s)", n)
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("skills audit failed: {}", e),
                }
            }
        });
    }

    // Local accounts: load (or default to empty → setup mode). Replaces the old
    // global BLAZER_API_TOKEN bearer.
    let accounts_path = blazer_common::accounts::default_accounts_path()
        .unwrap_or_else(|| std::path::PathBuf::from(".blazer/accounts.json"));
    let account_store = match blazer_common::accounts::AccountStore::load_from_path(&accounts_path)
    {
        Ok(s) => s,
        Err(e) => {
            // Do NOT overwrite a possibly-corrupt store; start empty (setup) and warn.
            warn!("failed to load accounts store ({e}); starting in setup mode");
            blazer_common::accounts::AccountStore::default()
        }
    };
    if account_store.setup_required() {
        warn!("no admin account yet — server is in SETUP MODE; create the admin via the web/API");
    }
    let accounts: api_auth::Accounts = Arc::new(RwLock::new(account_store));

    let state = AppState {
        config: config.clone(),
        backend,
        mcp_manager: Arc::new(RwLock::new(mcp_manager)),
        github: Arc::new(RwLock::new(github::GithubState::new(
            dirs::home_dir()
                .unwrap_or_default()
                .join(".blazer/github_accounts.json"),
        ))),
        coder_manager: Arc::new(coder::CoderManager::new()),
        session_manager: Arc::new(SessionManager::new()),
        accounts: accounts.clone(),
        accounts_path: Arc::new(accounts_path),
    };

    // Background: migrate sessions from old workspace-scoped paths + prune on startup.
    {
        let sess_dir = sessions_dir(&config);
        let worktrees_root = PathBuf::from(&config.storage.worktrees_dir);
        let policy = blazer_core::SessionRetentionPolicy {
            retention_days: config.storage.session_retention_days,
            max_count: config.storage.session_max_count,
            max_total_mb: config.storage.session_max_total_mb,
        };
        tokio::spawn(async move {
            // Migrate sessions from any old workspace-scoped path
            // (e.g. worktrees/workspaces/opt-blazer/sessions/web/ → sessions/web/)
            let workspaces_root = worktrees_root.join("workspaces");
            if let Ok(entries) = std::fs::read_dir(&workspaces_root) {
                for workspace in entries.flatten() {
                    let workspace_sessions = workspace.path().join("sessions");
                    if !workspace_sessions.is_dir() {
                        continue;
                    }
                    if let Ok(surfaces) = std::fs::read_dir(&workspace_sessions) {
                        for surface_entry in surfaces.flatten() {
                            let src = surface_entry.path();
                            if !src.is_dir() {
                                continue;
                            }
                            let surface_name = surface_entry.file_name();
                            let dst = sess_dir.parent().unwrap_or(&sess_dir).join(&surface_name);
                            match migrate_sessions_base_dir(&src, &dst) {
                                Ok(n) if n > 0 => info!(
                                    "Session migration: moved {} sessions from {} → {}",
                                    n,
                                    src.display(),
                                    dst.display()
                                ),
                                Ok(_) => {}
                                Err(e) => warn!("Session migration failed: {}", e),
                            }
                        }
                    }
                }
            }

            // One-time migration: flat <uuid>.jsonl → <uuid>/conversation.jsonl
            match blazer_core::migrate_flat_sessions(&sess_dir) {
                Ok(n) if n > 0 => info!("Session migration: moved {} sessions to new layout", n),
                Ok(_) => {}
                Err(e) => warn!("Session migration failed: {}", e),
            }
            // Prune old sessions according to retention policy
            match blazer_core::prune_sessions(&sess_dir, None, &policy).await {
                Ok(n) if n > 0 => info!("Session pruning: removed {} sessions", n),
                Ok(_) => {}
                Err(e) => warn!("Session pruning failed: {}", e),
            }
        });
    }

    // CORS — allows the SvelteKit dev server (any origin) to call the API.
    // In production the web UI is served from the same origin, so CORS is a no-op.
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    // SPA fallback: serve web/build/ at /, unknown paths → index.html
    let web_dir = config
        .server
        .web_dir
        .clone()
        .unwrap_or_else(|| "web/build".into());
    let serve_dir = ServeDir::new(&web_dir)
        .not_found_service(ServeFile::new(format!("{}/index.html", web_dir)));

    let state = Arc::new(state);

    let protected = Router::new()
        .route("/api/capabilities", get(capabilities_handler))
        .route("/api/backend", get(backend_handler))
        .route("/api/backend/select", post(select_backend_handler))
        .route("/api/backend/update", post(update_backend_handler))
        .route("/api/backend/routes", post(update_backend_routes_handler))
        .route("/api/backend/refresh-models", post(refresh_models_handler))
        .route("/api/backend/add-provider", post(add_provider_handler))
        .route(
            "/api/backend/remove-provider",
            post(remove_provider_handler),
        )
        .route(
            "/api/backend/set-model-context",
            post(set_model_context_handler),
        )
        .route(
            "/api/providers/:id/models",
            get(provider_models_handler),
        )
        .route(
            "/api/tools/exa-key",
            get(get_exa_key_handler)
                .put(set_exa_key_handler)
                .delete(delete_exa_key_handler),
        )
        .route("/api/backend/complete", post(backend_complete_handler))
        .route("/api/backend/title", post(backend_title_handler))
        // OCR payloads carry base64 images or complete PDFs; lift the default 2MB body cap.
        .route(
            "/api/ocr",
            post(ocr_handler).layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        .route("/api/tools/execute", post(remote_tool_execute_handler))
        .route("/api/provider-catalog", get(provider_catalog_handler))
        .route("/v1/chat/completions", post(relay::relay_chat_completions))
        .route("/api/tools", get(tools_handler))
        .route("/api/tools/schema", get(tool_schema_handler))
        .route("/api/mcp", get(mcp_overview_handler))
        .route("/api/mcp/config", get(mcp_config_path_handler))
        .route("/api/mcp/config/upsert", post(mcp_config_upsert_handler))
        .route("/api/mcp/config/remove", post(mcp_config_remove_handler))
        .route("/api/mcp/registry", get(mcp_registry_handler))
        .route("/api/mcp/reload", post(mcp_reload_handler))
        .route("/api/mcp/connect/:name", post(mcp_connect_handler))
        .route("/api/mcp/disconnect/:name", post(mcp_disconnect_handler))
        .route("/api/mcp/restart/:name", post(mcp_restart_handler))
        .route("/api/mcp/resources", get(mcp_resources_handler))
        .route("/api/mcp/prompts", get(mcp_prompts_handler))
        // Session management REST API
        .route("/api/sessions", get(list_sessions_handler))
        .route("/api/sessions/:id", delete(delete_session_handler))
        .route("/api/sessions/:id/export", get(export_session_handler))
        .route("/api/sessions/:id/rename", post(rename_session_handler))
        .route(
            "/api/sessions/import",
            // Session archives carry attachments and routinely exceed Axum's 2 MB
            // default (the handler itself allows up to 512 MB unpacked). Without
            // this the import silently 413'd. Match push_sync.
            post(import_session_handler).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        // Memory API (shared memory as virtual remote folder).
        .route("/api/memory", get(memory_api::index_handler))
        .route(
            "/api/memory/:scope/:name",
            get(memory_api::get_handler)
                .put(memory_api::put_handler)
                .delete(memory_api::delete_handler),
        )
        // Session sync ("git remote for sessions"): per-slug push/pull.
        .route("/api/sync", get(sync::list_slugs_handler))
        .route(
            "/api/sync/:slug/sessions",
            get(sync::list_sync_sessions_handler),
        )
        .route(
            "/api/sync/:slug/push",
            post(sync::push_sync_handler).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        .route("/api/sync/:slug/pull", get(sync::pull_sync_handler))
        // Files
        .route(
            "/api/files/upload/:session_id",
            // Axum's default body limit is 2 MB, so larger attachments (e.g. a
            // 2.5 MB PDF) silently failed while smaller ones worked. Raise it to
            // match the OCR endpoint.
            post(upload_files_handler).layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        .route("/api/files/:session_id", get(list_files_handler))
        .route(
            "/api/files/download/:session_id/:file_id",
            get(download_file_handler),
        )
        .route("/api/artifacts/:session_id", get(list_artifacts_handler))
        .route(
            "/api/artifacts/publish/:session_id",
            post(publish_artifact_handler),
        )
        .route(
            "/api/artifacts/download/:session_id/:artifact_id",
            get(download_artifact_handler),
        )
        .route("/api/fim", post(fim_handler))
        // GitHub
        .route("/api/github/accounts", get(list_github_accounts_handler))
        .route("/api/github/connect", post(connect_github_handler))
        .route("/api/github/disconnect", post(disconnect_github_handler))
        .route("/api/github/repos/:login", get(list_github_repos_handler))
        .route(
            "/api/github/branches/:login/:owner/:repo",
            get(list_github_branches_handler),
        )
        // Coder
        .route("/api/coder/jobs", get(list_coder_jobs_handler))
        .route("/api/coder/jobs/:id", get(get_coder_job_handler))
        .route("/api/coder/jobs/:id/cancel", post(cancel_coder_job_handler))
        // Account management (protected: only an authenticated admin can manage keys).
        .route("/api/auth/me", get(auth_me_handler))
        .route("/api/auth/refresh", post(auth_refresh_handler))
        .route(
            "/api/auth/api-keys",
            get(list_api_keys_handler).post(create_api_key_handler),
        )
        .route("/api/auth/api-keys/:id", delete(delete_api_key_handler))
        // Agentes — project agent CRUD
        .route(
            "/api/projects",
            get(agentes::list_projects_handler).post(agentes::create_project_handler),
        )
        .route(
            "/api/projects/:slug/agent",
            get(agentes::get_agent_handler)
                .put(agentes::put_agent_handler)
                .delete(agentes::delete_agent_handler),
        )
        .route(
            "/api/projects/:slug/knowledge",
            get(agentes::list_knowledge_handler)
                // Knowledge docs (PDF/docx/…) routinely exceed Axum's 2 MB default
                // body cap, which would silently 413 the upload. Match the 128 MB
                // used by the attachments route.
                .post(agentes::upload_knowledge_handler)
                .layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        .layer(middleware::from_fn_with_state(
            accounts.clone(),
            api_auth::require_token,
        ));

    let app = Router::new()
        .route("/health", get(health_handler))
        // Auth bootstrap — always reachable (outside the protected layer): the web
        // needs status to know which screen to show, and setup/login to get in.
        .route("/api/auth/status", get(auth_status_handler))
        .route("/api/auth/setup", post(auth_setup_handler))
        .route("/api/auth/login", post(auth_login_handler))
        .route("/ws/chat", get(ws_chat_handler))
        .merge(protected)
        // Fallback: anything not matched above → static files
        .fallback_service(serve_dir)
        .with_state(state)
        .layer(cors);

    let addr = format!("{}:{}", config.server.host, config.server.port);
    info!("Codex server listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

// =============================================================================
// Health endpoint
// =============================================================================

async fn health_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let active = match state.backend.active_provider_handle().await {
        Ok(active) => active,
        Err(e) => {
            return axum::Json(serde_json::json!({
                "status": "error",
                "error": e.to_string(),
                "version": env!("CARGO_PKG_VERSION"),
            }));
        }
    };

    match active.client.health().await {
        Ok(h) => axum::Json(serde_json::json!({
            "status": "ok",
            "providerId": active.id,
            "provider": active.config.provider,
            "model": active.config.model_name,
            "llm": { "status": h.status, "slots_idle": h.slots_idle, "slots_processing": h.slots_processing },
            "version": env!("CARGO_PKG_VERSION"),
        })),
        Err(e) => axum::Json(serde_json::json!({
            "status": "degraded",
            "providerId": active.id,
            "provider": active.config.provider,
            "model": active.config.model_name,
            "error": e.to_string(),
            "version": env!("CARGO_PKG_VERSION"),
        })),
    }
}

// =============================================================================
// Capabilities endpoint — web UI calls this on load to discover active features
// =============================================================================

async fn capabilities_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let routes = match state.backend.route_handles().await {
        Ok(routes) => routes,
        Err(e) => {
            return axum::Json(serde_json::json!({
                "chat": false,
                "coder": false,
                "fim": false,
                "vision": false,
                "webSearch": false,
                "oracleCall": false,
                "agentModel": "Unavailable",
                "error": e.to_string(),
                "version": env!("CARGO_PKG_VERSION"),
            }));
        }
    };
    let active = routes.agent;
    let fim = routes.fim;
    let vision = routes.vision;
    let oracle = routes.oracle;
    let has_oracle = routes.configured_oracle_provider_id.is_some();

    let agent_model = active
        .config
        .model_name
        .clone()
        .unwrap_or_else(|| active.config.provider.clone());
    let fim_model = fim
        .config
        .model_name
        .clone()
        .unwrap_or_else(|| fim.config.provider.clone());
    let vision_model = vision
        .config
        .model_name
        .clone()
        .unwrap_or_else(|| vision.config.provider.clone());
    let oracle_model = oracle.config.model_name.clone();

    let ocr_handle = state.backend.ocr_provider_handle().await.ok();
    let title_handle = state.backend.title_provider_handle().await.ok();
    let ocr_model = ocr_handle.as_ref().and_then(|h| h.config.model_name.clone());
    let title_model = title_handle.as_ref().and_then(|h| h.config.model_name.clone());

    let mut workloads = serde_json::Map::new();
    workloads.insert(
        "llm".into(),
        serde_json::to_value(
            WorkloadCapability::from_handle(&active)
                .with_candidate_models(build_candidate_models(
                    &active.id, &active.config.base_url, false,
                )),
        )
        .unwrap(),
    );
    workloads.insert(
        "fim".into(),
        serde_json::to_value(
            WorkloadCapability::from_handle(&fim)
                .with_candidate_models(build_candidate_models(
                    &fim.id, &fim.config.base_url, false,
                )),
        )
        .unwrap(),
    );
    workloads.insert(
        "vision".into(),
        serde_json::to_value(
            WorkloadCapability::from_handle(&vision)
                .with_candidate_models(build_candidate_models(
                    &vision.id, &vision.config.base_url, true,
                )),
        )
        .unwrap(),
    );
    if let Ok(ocr) = state.backend.ocr_provider_handle().await {
        workloads.insert(
            "ocr".into(),
            serde_json::to_value(
                WorkloadCapability::from_handle(&ocr)
                    .with_candidate_models(build_candidate_models(
                        &ocr.id, &ocr.config.base_url, false,
                    )),
            )
            .unwrap(),
        );
    }
    if let Ok(title) = state.backend.title_provider_handle().await {
        workloads.insert(
            "title".into(),
            serde_json::to_value(
                WorkloadCapability::from_handle(&title)
                    .with_candidate_models(build_candidate_models(
                        &title.id, &title.config.base_url, false,
                    )),
            )
            .unwrap(),
        );
    }

    axum::Json(serde_json::json!({
        "chat":        true,
        "coder":       true,
        "fim":         true,
        "vision":      vision.config.vision_supported_for_active_model(),
        "webSearch":   state.backend.allow_outbound_api()
            && state.backend.exa_api_key_configured(&state.config.tools),
        "oracleCall":  has_oracle,
        "agentModel":  agent_model,
        "fimModel":    fim_model,
        "visionModel": vision_model,
        "oracleModel": oracle_model,
        "ocrModel": ocr_model,
        "titleModel": title_model,
        "ocrProviderId": ocr_handle.as_ref().map(|h| h.id.clone()),
        "ocrProviderLabel": ocr_handle.as_ref().map(|h| h.config.display_name(&h.id)),
        "titleProviderId": title_handle.as_ref().map(|h| h.id.clone()),
        "titleProviderLabel": title_handle.as_ref().map(|h| h.config.display_name(&h.id)),
        "providerId":  active.id,
        "providerLabel": active.config.display_name(&active.id),
        "fimProviderId": fim.id,
        "fimProviderLabel": fim.config.display_name(&fim.id),
        "visionProviderId": vision.id,
        "visionProviderLabel": vision.config.display_name(&vision.id),
        "oracleProviderId": if has_oracle { serde_json::Value::String(oracle.id.clone()) } else { serde_json::Value::Null },
        "oracleProviderLabel": if has_oracle { serde_json::Value::String(oracle.config.display_name(&oracle.id)) } else { serde_json::Value::Null },
        "assistantName": state.config.agent.assistant_name,
        "defaultSurface": state.config.agent.default_surface.as_str(),
        "defaultWorkload": state.config.agent.default_workload.as_str(),
        "hostToolDiscovery": true,
        "serverToolFamilies": ["workspace", "attachments", "artifacts", "execution", "memory", "policy"],
        "attachments": {
            "image": vision.config.vision_supported_for_active_model(),
            "audio": false,
            "video": false,
            "document": true,
            "code": true,
        },
        "artifacts": {
            "list": true,
            "publish": true,
            "download": true,
        },
        "workloads": workloads,
        "version":     env!("CARGO_PKG_VERSION"),
    }))
}

async fn provider_catalog_handler() -> impl IntoResponse {
    let anchor = std::env::current_dir().ok();
    let providers = load_direct_provider_catalog(anchor.as_deref());
    axum::Json(serde_json::json!({ "providers": providers }))
}

async fn provider_models_handler(
    State(state): State<Arc<AppState>>,
    Path(provider_id): Path<String>,
) -> impl IntoResponse {
    let handle = match state.backend.provider_handle_for(&provider_id, None).await {
        Ok(h) => h,
        Err(e) => {
            return axum::Json(serde_json::json!({
                "models": [],
                "error": e.to_string(),
            }));
        }
    };

    let url = match blazer_common::llm::openai_compat_models_url(&handle.config.base_url) {
        Ok(u) => u,
        Err(e) => {
            return axum::Json(serde_json::json!({
                "models": [],
                "error": e.to_string(),
            }));
        }
    };

    let http = reqwest::Client::new();
    let mut req = http.get(&url);
    if let Some(key) = handle
        .config
        .api_key
        .as_ref()
        .filter(|k| !k.trim().is_empty())
    {
        req = req.bearer_auth(key);
    }

    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return axum::Json(serde_json::json!({
                    "models": [],
                    "error": format!("HTTP {}", status.as_u16()),
                }));
            }
            match serde_json::from_str::<blazer_common::llm::OpenAiCompatModelsResponse>(&body) {
                Ok(parsed) => {
                    let models: Vec<String> = parsed
                        .data
                        .into_iter()
                        .map(|e| e.id)
                        .filter(|id| !id.is_empty())
                        .collect();
                    axum::Json(serde_json::json!({ "models": models }))
                }
                Err(e) => axum::Json(serde_json::json!({
                    "models": [],
                    "error": e.to_string(),
                })),
            }
        }
        Err(e) => axum::Json(serde_json::json!({
            "models": [],
            "error": e.to_string(),
        })),
    }
}

async fn available_server_tools(state: &AppState) -> Vec<ToolType> {
    let routes = state.backend.route_handles().await.ok();
    let dedicated_vision = routes
        .as_ref()
        .map(|r| r.configured_vision_provider_id.is_some())
        .unwrap_or(false);
    let agent_has_native_vision = routes
        .as_ref()
        .map(|r| r.agent.config.vision_supported_for_active_model())
        .unwrap_or(false);
    let vision_supported = routes
        .as_ref()
        .map(|r| r.vision.config.vision_supported_for_active_model())
        .unwrap_or(false);
    // image_analysis tool is only useful when the agent cannot see images natively
    // OR when a dedicated vision provider is configured (separate model for image analysis).
    let image_analysis_available =
        vision_supported && (dedicated_vision || !agent_has_native_vision);
    let allow_outbound_api = state.backend.allow_outbound_api();
    let has_mcp = active_mcp_manager(state)
        .await
        .map(|manager| !manager.server_names().is_empty())
        .unwrap_or(false);

    [
        ToolType::ReadFile,
        ToolType::WriteFile,
        ToolType::EditFile,
        ToolType::ListDir,
        ToolType::MoveFile,
        ToolType::CopyFile,
        ToolType::Grep,
        ToolType::Glob,
        ToolType::Bash,
        ToolType::Git,
        ToolType::WorkspaceExec,
        ToolType::WorkspacePutAttachment,
        ToolType::ArtifactList,
        ToolType::ArtifactRead,
        ToolType::ArtifactPublish,
        ToolType::Canvas,
        ToolType::CanvasEdit,
        ToolType::WebFetch,
        ToolType::WebSearch,
        ToolType::ImageAnalysis,
        ToolType::HostCapabilities,
        ToolType::ToolSearch,
        ToolType::AskUser,
        ToolType::McpCall,
        ToolType::KnowledgeSearch,
    ]
    .iter()
    .filter(|tool| match *tool {
        ToolType::ImageAnalysis => image_analysis_available,
        ToolType::WebFetch | ToolType::WebSearch => allow_outbound_api,
        ToolType::McpCall => has_mcp,
        _ => true,
    })
    .cloned()
    .collect()
}

async fn tools_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let tools = available_server_tools(&state).await;
    axum::Json(serde_json::json!({
        "tools": tools.iter().map(ToolType::name).collect::<Vec<_>>()
    }))
}

async fn tool_schema_handler(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ToolSchemaQuery>,
) -> impl IntoResponse {
    let tools = available_server_tools(&state).await;
    let active = state.backend.active_provider_handle().await.ok();
    let provider = query
        .provider
        .or_else(|| active.as_ref().map(|value| value.id.clone()));
    let model = query.model.or_else(|| {
        active
            .as_ref()
            .and_then(|value| value.config.model_name.clone())
    });

    let items = tools
        .into_iter()
        .map(|tool| ToolCatalogItemView {
            id: tool.name().to_string(),
            description: tool.description().to_string(),
            parameters: tool.parameters_schema(),
            guidance: tool.guidance(),
            read_only: tool.is_read_only(),
            destructive: tool.is_destructive(),
            network: tool.is_network(),
        })
        .collect::<Vec<_>>();

    axum::Json(serde_json::json!({
        "provider": provider,
        "model": model,
        "tools": items,
    }))
}

// =============================================================================
// Backend config endpoints
// =============================================================================

async fn backend_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.backend.snapshot().await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn select_backend_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<SelectBackendRequest>,
) -> impl IntoResponse {
    match state.backend.select_backend(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn refresh_models_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<RefreshModelsRequest>,
) -> impl IntoResponse {
    let _ = blazer_common::models_dev::refresh_cache().await;
    match state.backend.refresh_models(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn add_provider_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<AddProviderRequest>,
) -> impl IntoResponse {
    match state.backend.add_provider(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

#[derive(serde::Deserialize)]
struct RemoveProviderRequest {
    id: String,
}

#[derive(serde::Deserialize)]
struct SetExaKeyRequest {
    #[serde(rename = "apiKey", default)]
    api_key: String,
}

async fn remove_provider_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<RemoveProviderRequest>,
) -> impl IntoResponse {
    match state.backend.remove_provider(&request.id).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetModelContextRequest {
    provider_id: String,
    model: String,
    #[serde(default)]
    context_tokens: Option<u32>,
}

async fn set_model_context_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SetModelContextRequest>,
) -> impl IntoResponse {
    match state
        .backend
        .set_model_context(&req.provider_id, &req.model, req.context_tokens)
        .await
    {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn get_exa_key_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "configured": state.backend.exa_api_key_configured(&state.config.tools),
    }))
}

async fn set_exa_key_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<SetExaKeyRequest>,
) -> impl IntoResponse {
    let key = request.api_key.trim();
    if key.is_empty() {
        return axum::Json(serde_json::json!({ "error": "apiKey is required" }));
    }
    match state.backend.set_exa_api_key(key) {
        Ok(()) => axum::Json(serde_json::json!({ "configured": true })),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn delete_exa_key_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.backend.clear_exa_api_key() {
        Ok(()) => axum::Json(serde_json::json!({ "configured": false })),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn update_backend_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<UpdateBackendRequest>,
) -> impl IntoResponse {
    match state.backend.update_backend(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn update_backend_routes_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<UpdateBackendRoutesRequest>,
) -> impl IntoResponse {
    match state.backend.update_routes(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn backend_complete_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<BackendCompleteRequest>,
) -> impl IntoResponse {
    if request.prompt.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "prompt cannot be empty" })),
        );
    }

    let active = match state.backend.active_provider_handle().await {
        Ok(active) => active,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": e.to_string() })),
            );
        }
    };

    let mut config = active.config.to_provider_config_for(&active.id);
    if let Some(max_tokens) = request.max_tokens.filter(|value| *value > 0) {
        config.max_tokens = max_tokens;
    }
    if let Some(temperature) = request.temperature {
        config.temperature = temperature;
    }

    let provider = create_provider(config);
    let provider_id = active.id.clone();
    let model = active.config.model_name.clone();
    let input = ChatInput {
        system: request.system,
        messages: vec![LlmChatMessage::text("user", request.prompt)],
        ..Default::default()
    };
    let cancel = CancellationToken::new();
    let mut rx = provider.stream_completion(input, cancel);
    let mut content = String::new();

    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content: chunk } => content.push_str(&chunk),
            StreamEvent::Done { .. } => {
                return (
                    StatusCode::OK,
                    axum::Json(serde_json::json!(BackendCompleteResponse {
                        content,
                        provider_id: provider_id.clone(),
                        model: model.clone(),
                    })),
                );
            }
            StreamEvent::Error { message } => {
                return (
                    StatusCode::BAD_GATEWAY,
                    axum::Json(serde_json::json!({ "error": message })),
                );
            }
        }
    }

    (
        StatusCode::OK,
        axum::Json(serde_json::json!(BackendCompleteResponse {
            content,
            provider_id,
            model,
        })),
    )
}

async fn backend_title_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<BackendTitleRequest>,
) -> impl IntoResponse {
    let message = request.message.trim();
    if message.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "message cannot be empty" })),
        );
    }
    let title = match generate_title(state.clone(), message).await {
        Some(t) => t,
        None => fallback_session_title(message),
    };
    (
        StatusCode::OK,
        axum::Json(serde_json::json!({ "title": title })),
    )
}

// ── OCR endpoint ────────────────────────────────────────────────────────────
// Dedicated text-extraction endpoint for images and (client-rasterised) PDF
// pages. Distinct from the agent's image_analysis tool: this is product OCR, not
// a vision delegation tool. Routes to the `ocr_provider` (e.g. GLM-OCR on the
// P100), falling back to the vision/active provider. PDFs are sent as one image
// per page in `images`; server-side rasterisation is intentionally omitted to
// keep blazer-server lean (no pdfium dependency).

#[derive(serde::Deserialize)]
struct OcrRequest {
    /// One image per entry, as data URLs (`data:image/png;base64,…`). For a PDF,
    /// send one entry per page.
    #[serde(default)]
    images: Vec<String>,
    /// Convenience single-image field, merged into `images`.
    #[serde(default)]
    image: Option<String>,
    /// Optional user-prompt override; defaults to a plain transcription request.
    #[serde(default)]
    prompt: Option<String>,
    /// Optional temperature; defaults low for deterministic transcription.
    #[serde(default)]
    temperature: Option<f32>,
}

#[derive(serde::Serialize)]
struct OcrPageOut {
    text: String,
}

#[derive(serde::Serialize)]
struct OcrResponse {
    /// All pages joined with blank lines.
    text: String,
    pages: Vec<OcrPageOut>,
    provider_id: String,
    model: Option<String>,
}

// GLM-OCR is a specialised OCR model that echoes a system prompt back instead of
// obeying it, so the instruction lives in the user turn and `system` stays empty.
const OCR_USER_PROMPT: &str = "Transcribe all text in this image exactly as it appears, preserving reading order and layout. Output only the transcribed text — no commentary, no markdown fences.";

// ── Full OCR pipeline (glmocr) — native PDF + layout + structured markdown ────
//
// glmocr OCRs PDFs correctly only from a `file://` path — its http-download path
// returns empty markdown (verified). So PDFs are written to a directory that is
// ALSO mounted in the glmocr container and passed as `file://` URLs in glmocr's
// view of that directory. Images go through as `data:` URLs (glmocr handles them).
fn glmocr_base_url() -> String {
    std::env::var("BLAZER_OCR_FULL_URL").unwrap_or_else(|_| "http://glmocr:5002".to_string())
}

/// Directory in THIS container where PDFs are staged for glmocr. Must be a bind/
/// volume the glmocr container also sees (default reuses glmocr's models bind).
fn ocr_tmp_dir() -> String {
    std::env::var("BLAZER_OCR_TMP_DIR").unwrap_or_else(|_| "/ocr-tmp".to_string())
}

/// How glmocr sees that same directory, as a `file://` URL prefix.
fn ocr_glmocr_url_prefix() -> String {
    std::env::var("BLAZER_OCR_GLMOCR_URL_PREFIX")
        .unwrap_or_else(|_| "file:///models/blazer-ocr-tmp".to_string())
}

fn glmocr_timeout() -> std::time::Duration {
    let seconds = std::env::var("BLAZER_OCR_FULL_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1800);
    std::time::Duration::from_secs(seconds)
}

fn is_pdf_data_url(s: &str) -> bool {
    s.trim_start().starts_with("data:application/pdf")
}

fn decode_data_url(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let comma = s.find(',')?;
    base64::engine::general_purpose::STANDARD
        .decode(s[comma + 1..].trim())
        .ok()
}

#[derive(serde::Deserialize)]
pub(crate) struct GlmOcrResponse {
    #[serde(default)]
    markdown_result: String,
    #[serde(default)]
    model: Option<String>,
}

pub(crate) async fn glmocr_parse(image_urls: Vec<String>) -> Result<GlmOcrResponse, String> {
    let client = reqwest::Client::builder()
        .timeout(glmocr_timeout())
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(format!("{}/glmocr/parse", glmocr_base_url()))
        .json(&serde_json::json!({ "images": image_urls }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<GlmOcrResponse>()
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn stage_pdf_for_glmocr(bytes: &[u8]) -> Result<(PathBuf, String), String> {
    if !bytes.starts_with(b"%PDF-") {
        return Err("invalid PDF payload".to_string());
    }

    let dir = PathBuf::from(ocr_tmp_dir());
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("cannot create OCR staging directory {}: {e}", dir.display()))?;

    let file_name = format!("{}.pdf", uuid::Uuid::new_v4());
    let path = dir.join(&file_name);
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|e| format!("cannot stage PDF for glmocr: {e}"))?;

    let url = format!(
        "{}/{}",
        ocr_glmocr_url_prefix().trim_end_matches('/'),
        file_name
    );
    Ok((path, url))
}

fn ocr_image_mime(data_url: &str) -> String {
    if data_url.starts_with("data:image/jpeg") || data_url.starts_with("data:image/jpg") {
        "image/jpeg".to_string()
    } else if data_url.starts_with("data:image/webp") {
        "image/webp".to_string()
    } else if data_url.starts_with("data:image/gif") {
        "image/gif".to_string()
    } else {
        "image/png".to_string()
    }
}

async fn ocr_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<OcrRequest>,
) -> impl IntoResponse {
    let mut images = request.images;
    if let Some(img) = request.image {
        images.push(img);
    }
    if images.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "no images provided" })),
        );
    }

    // PDF (or mixed) → full pipeline. glmocr does native PDF + layout + structured
    // markdown. PDFs are staged in a shared bind and passed as file:// URLs;
    // image data URLs pass straight through to glmocr.
    if images.iter().any(|s| is_pdf_data_url(s)) {
        let mut glm_inputs = Vec::with_capacity(images.len());
        let mut staged_paths = Vec::new();
        for inp in &images {
            if is_pdf_data_url(inp) {
                let Some(bytes) = decode_data_url(inp) else {
                    // Clean up any PDFs already staged this request before bailing,
                    // or they leak in the shared OCR bind dir.
                    for path in &staged_paths {
                        let _ = tokio::fs::remove_file(path).await;
                    }
                    return (
                        StatusCode::BAD_REQUEST,
                        axum::Json(serde_json::json!({ "error": "invalid PDF data URL" })),
                    );
                };
                match stage_pdf_for_glmocr(&bytes).await {
                    Ok((path, url)) => {
                        staged_paths.push(path);
                        glm_inputs.push(url);
                    }
                    Err(e) => {
                        for path in &staged_paths {
                            let _ = tokio::fs::remove_file(path).await;
                        }
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            axum::Json(serde_json::json!({ "error": e })),
                        );
                    }
                }
            } else {
                glm_inputs.push(inp.clone());
            }
        }
        let result = glmocr_parse(glm_inputs).await;
        for path in &staged_paths {
            let _ = tokio::fs::remove_file(path).await;
        }
        return match result {
            Ok(r) => {
                let text = r.markdown_result.trim().to_string();
                if text.is_empty() {
                    return (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(serde_json::json!({
                            "error": "glmocr returned an empty result"
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    axum::Json(serde_json::json!(OcrResponse {
                        pages: vec![OcrPageOut { text: text.clone() }],
                        text,
                        provider_id: "glmocr".to_string(),
                        model: r.model,
                    })),
                )
            }

            Err(e) => (
                StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": format!("glmocr failed: {e}") })),
            ),
        };
    }

    let handle = match state.backend.ocr_provider_handle().await {
        Ok(handle) => handle,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": format!("ocr backend unavailable: {e}") })),
            );
        }
    };

    let provider = handle.client;
    let provider_id = handle.id.clone();
    let model = handle.config.model_name.clone();
    let temperature = request.temperature.unwrap_or(0.1);
    let user_prompt = request
        .prompt
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| OCR_USER_PROMPT.to_string());

    let mut pages = Vec::with_capacity(images.len());
    for data_url in &images {
        let input = ChatInput {
            system: String::new(),
            messages: vec![LlmChatMessage::with_images(
                "user",
                user_prompt.clone(),
                vec![ImageAttachment {
                    path: data_url.clone(),
                    mime_type: ocr_image_mime(data_url),
                }],
            )],
            temperature: Some(temperature),
            ..Default::default()
        };

        let mut rx = provider.stream_completion(input, CancellationToken::new());
        let mut text = String::new();
        loop {
            match rx.recv().await {
                Some(StreamEvent::Token { content }) => text.push_str(&content),
                Some(StreamEvent::Done { .. }) | None => break,
                Some(StreamEvent::Error { message }) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(
                            serde_json::json!({ "error": format!("ocr failed: {message}") }),
                        ),
                    );
                }
            }
        }
        pages.push(OcrPageOut {
            text: text.trim().to_string(),
        });
    }

    let combined = pages
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");

    (
        StatusCode::OK,
        axum::Json(serde_json::json!(OcrResponse {
            text: combined,
            pages,
            provider_id,
            model,
        })),
    )
}

async fn handle_put_attachment_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runner_base_url = args
        .get("runner_base_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runner_workspace_id = args
        .get("runner_workspace_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if session_id.is_empty() || attachment_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(
                    "workspace_put_attachment needs session_id and attachment_id".to_string(),
                ),
            }),
        );
    }

    let ws = crate::runner::RunnerWorkspace {
        base_url: runner_base_url.to_string(),
        workspace_id: runner_workspace_id.to_string(),
    };

    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    match crate::files::load_session_file(&worktrees_dir, session_id, attachment_id).await {
        Ok(record) => {
            match crate::runner::put_attachment(
                &ws,
                std::path::Path::new(&record.absolute_path),
                &record.original_name,
            )
            .await
            {
                Ok(name) => (
                    StatusCode::OK,
                    axum::Json(RemoteToolExecuteResponse {
                        success: true,
                        output: format!("Copied '{name}' into the workspace at attachments/{name}"),
                        error: None,
                    }),
                ),
                Err(e) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(RemoteToolExecuteResponse {
                        success: false,
                        output: String::new(),
                        error: Some(format!("put_attachment failed: {e}")),
                    }),
                ),
            }
        }
        Err(e) => (
            StatusCode::NOT_FOUND,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!("attachment not found: {e}")),
            }),
        ),
    }
}

/// Runner branch of the artifact tools. The agent runs inside the server process
/// (web-with-runner) and forwards `artifact_{publish,list,read}` here because in
/// runner mode the host manifest carries no `workspace.root` and the file lives in
/// the runner, not on the server's session volume.
///
/// - `publish`: GET the file from the runner, stage it in the session workspace,
///   and register it in the download catalog (same record as a local publish).
/// - `list`/`read`: operate on the session's published catalog on the server.
///
/// session_id is validated (`is_safe_session_id`) inside every files:: helper
/// before any path is built.
async fn handle_runner_artifact_tool(
    state: &AppState,
    tool_type: ToolType,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    fn fail(
        status: StatusCode,
        msg: impl Into<String>,
    ) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
        (
            status,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(msg.into()),
            }),
        )
    }

    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if session_id.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            "artifact runner tool needs session_id",
        );
    }
    let runner_base_url = args
        .get("runner_base_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runner_workspace_id = args
        .get("runner_workspace_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let base = std::path::PathBuf::from(&state.config.storage.worktrees_dir);

    let result: anyhow::Result<String> = match tool_type {
        ToolType::ArtifactPublish => {
            if runner_base_url.is_empty() || runner_workspace_id.is_empty() {
                Err(anyhow::anyhow!(
                    "artifact_publish (runner) needs runner_base_url and runner_workspace_id"
                ))
            } else {
                let source_path = args
                    .get("source_path")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let label = args
                    .get("label")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                match source_path {
                    None => Err(anyhow::anyhow!("Missing 'source_path' argument")),
                    Some(source_path) => {
                        let ws = crate::runner::RunnerWorkspace {
                            base_url: runner_base_url.to_string(),
                            workspace_id: runner_workspace_id.to_string(),
                        };
                        match crate::runner::get_file(&ws, &source_path).await {
                            Ok(bytes) => {
                                match crate::files::publish_artifact_from_bytes(
                                    &base,
                                    session_id,
                                    &source_path,
                                    &bytes,
                                    label.as_deref(),
                                )
                                .await
                                {
                                    Ok(record) => serde_json::to_string_pretty(&record)
                                        .map_err(anyhow::Error::from),
                                    Err(e) => Err(e),
                                }
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
            }
        }
        ToolType::ArtifactList => {
            match crate::files::list_session_artifacts(&base, session_id).await {
                Ok(artifacts) => {
                    let dir = crate::files::artifacts_dir(&base, session_id);
                    serde_json::to_string_pretty(&serde_json::json!({
                        "count": artifacts.len(),
                        "artifactsDir": dir.display().to_string(),
                        "artifacts": artifacts,
                    }))
                    .map_err(anyhow::Error::from)
                }
                Err(e) => Err(e),
            }
        }
        ToolType::ArtifactRead => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            crate::files::read_artifact_text(&base, session_id, path, offset, limit).await
        }
        _ => Err(anyhow::anyhow!("unsupported artifact tool")),
    };

    match result {
        Ok(output) => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output,
                error: None,
            }),
        ),
        Err(e) => fail(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

/// `workspace_manage` (list / attach / reset). Runs server-side because the
/// active-workspace binding and the cross-session status (who is using what,
/// what is executing) live on the server, not in the runner.
async fn handle_workspace_manage_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    fn ok(output: String) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
        (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output,
                error: None,
            }),
        )
    }
    fn fail(
        status: StatusCode,
        msg: impl Into<String>,
    ) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
        (
            status,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(msg.into()),
            }),
        )
    }

    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let base_url = args
        .get("runner_base_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let my_active = args
        .get("runner_workspace_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("list");
    if session_id.is_empty() || base_url.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            "workspace_manage needs session_id and runner_base_url",
        );
    }
    let dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);

    match action {
        "list" => {
            let (workspaces, busy) = match crate::runner::list_runner_workspaces(base_url).await {
                Ok(pair) => pair,
                Err(e) => return fail(StatusCode::BAD_GATEWAY, e.to_string()),
            };
            let (profiles, recipes) = crate::runner::list_runner_templates(base_url).await;
            let users = crate::runner::active_users(&dir);

            // Promoted (persistent) workspaces are the shareable ones other sessions
            // can attach to. Annotate each with a live status.
            let attachable: Vec<serde_json::Value> = workspaces
                .iter()
                .filter(|ws| ws.get("kind").and_then(|k| k.as_str()) == Some("persistent"))
                .map(|ws| {
                    let id = ws.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let others: Vec<String> = users
                        .get(id)
                        .map(|sessions| {
                            sessions
                                .iter()
                                .filter(|s| s.as_str() != session_id)
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    let status = if busy.iter().any(|b| b == id) {
                        "executing"
                    } else if !others.is_empty() {
                        "in_use"
                    } else {
                        "idle"
                    };
                    serde_json::json!({
                        "id": id,
                        "name": ws.get("name"),
                        "profile": ws.get("profile"),
                        "status": status,
                        "inUseByOthers": others.len(),
                        "current": id == my_active,
                    })
                })
                .collect();

            let output = serde_json::json!({
                "current": my_active,
                "attachable": attachable,
                "templates": {
                    "profiles": profiles,
                    "recipes": recipes,
                },
                "hint": "attach with action=attach + template=<profile id> (new cooked workspace) or workspace_id=<id> (existing). action=reset returns to the session's basic workspace. Changes take effect next turn. Promote the current one with workspace_persist so others can see/attach it.",
            });
            ok(serde_json::to_string_pretty(&output).unwrap_or_else(|_| "{}".into()))
        }
        "attach" => {
            let template = args
                .get("template")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let workspace_id = args
                .get("workspace_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(template) = template {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(session_id);
                match crate::runner::create_workspace_with_profile(base_url, name, template).await {
                    Ok(new_id) => {
                        crate::runner::attach_session(&dir, session_id, &new_id);
                        ok(format!(
                            "Created a '{template}' workspace ({new_id}) and attached the session to it. It becomes active on your next turn. Promote it with workspace_persist if you want to keep/share it."
                        ))
                    }
                    Err(e) => fail(
                        StatusCode::BAD_GATEWAY,
                        format!("could not create '{template}' workspace: {e}"),
                    ),
                }
            } else if let Some(workspace_id) = workspace_id {
                if !crate::runner::workspace_is_live(base_url, workspace_id).await {
                    return fail(
                        StatusCode::NOT_FOUND,
                        format!("workspace '{workspace_id}' was not found on the runner"),
                    );
                }
                let others: usize = crate::runner::active_users(&dir)
                    .get(workspace_id)
                    .map(|s| s.iter().filter(|x| x.as_str() != session_id).count())
                    .unwrap_or(0);
                crate::runner::attach_session(&dir, session_id, workspace_id);
                let note = if others > 0 {
                    format!("  Heads up: {others} other session(s) are also using this workspace right now.")
                } else {
                    String::new()
                };
                ok(format!(
                    "Attached the session to workspace {workspace_id} (active next turn).{note}"
                ))
            } else {
                fail(
                    StatusCode::BAD_REQUEST,
                    "attach needs either 'template' or 'workspace_id'",
                )
            }
        }
        "reset" => {
            let home = crate::runner::get_binding(&dir, session_id)
                .map(|b| b.home)
                .filter(|h| !h.is_empty());
            match home {
                Some(home) if crate::runner::workspace_is_live(base_url, &home).await => {
                    crate::runner::attach_session(&dir, session_id, &home);
                    ok(format!(
                        "Reset to the session's basic workspace ({home}); active next turn."
                    ))
                }
                _ => match crate::runner::create_workspace_with_profile(
                    base_url,
                    session_id,
                    "repo_analysis",
                )
                .await
                {
                    Ok(new_id) => {
                        crate::runner::rebind_home(&dir, session_id, &new_id);
                        ok(format!("The basic workspace was gone; created a fresh one ({new_id}); active next turn."))
                    }
                    Err(e) => fail(
                        StatusCode::BAD_GATEWAY,
                        format!("could not recreate the basic workspace: {e}"),
                    ),
                },
            }
        }
        other => fail(
            StatusCode::BAD_REQUEST,
            format!("unknown workspace_manage action '{other}'"),
        ),
    }
}

async fn remote_tool_execute_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<RemoteToolExecuteRequest>,
) -> impl IntoResponse {
    let Some(tool_type) = ToolType::from_name(&request.tool_name) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!("Unknown tool '{}'", request.tool_name)),
            }),
        );
    };

    // workspace_put_attachment needs special handling: the server holds the file
    // and pushes it to the runner. It does not go through the generic executor.
    if tool_type == ToolType::WorkspacePutAttachment {
        return handle_put_attachment_tool(&state, &request).await;
    }

    // knowledge_search needs the RAG engine which lives in the server
    if tool_type == ToolType::KnowledgeSearch {
        return handle_knowledge_search_tool(&state, &request).await;
    }

    // Artifact tools reach this endpoint ONLY from the runner branch in
    // blazer-core (the local path never forwards). The file the agent produced
    // lives in the runner, so the server fetches it, writes it into the session's
    // real artifacts dir, and registers it in the download catalog. list/read
    // reflect that server-side catalog.
    if matches!(
        tool_type,
        ToolType::ArtifactPublish | ToolType::ArtifactList | ToolType::ArtifactRead
    ) {
        return handle_runner_artifact_tool(&state, tool_type, &request).await;
    }

    // workspace_manage (list/attach/reset) is server-coordinated: the active
    // binding and cross-session status live here.
    if tool_type == ToolType::WorkspaceManage {
        return handle_workspace_manage_tool(&state, &request).await;
    }

    if !tool_type.is_server_side() {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!(
                    "Tool '{}' is not eligible for remote server-side execution",
                    tool_type.name()
                )),
            }),
        );
    }

    if !state.config.backend.allow_outbound_api {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(
                    "Remote server-side network tools are disabled because backend.allow_outbound_api is false"
                        .to_string(),
                ),
            }),
        );
    }

    let executor = blazer_core::ToolExecutor::new(state.config.agent.tool_timeout_seconds);
    executor.set_exa_api_key(state.backend.resolve_exa_api_key(&state.config.tools));

    match executor.execute(tool_type, request.args).await {
        Ok(result) => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: result.success,
                output: result.output,
                error: result.error,
            }),
        ),
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(error.to_string()),
            }),
        ),
    }
}

/// Handle the knowledge_search tool call by querying the RAG engine.
async fn handle_knowledge_search_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let query = request
        .args
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let top_k = request
        .args
        .get("top_k")
        .and_then(|v| v.as_u64())
        .unwrap_or(5) as usize;

    if query.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some("query parameter is required".to_string()),
            }),
        );
    }

    // Route to the caller's project; fall back to "default" only for older
    // clients that don't yet send it. (The web/server-hosted core uses the
    // direct ServerKnowledgeSearch path with the real project; this is the
    // remote/runner path.)
    let project_slug = request
        .project
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("default");

    match agentes::rag_engine_for(state).await {
        Some(engine) => match engine.search(project_slug, query, top_k).await {
            Ok(results) => {
                if results.is_empty() {
                    return (
                        StatusCode::OK,
                        axum::Json(RemoteToolExecuteResponse {
                            success: true,
                            output: "No relevant knowledge found for this query.".to_string(),
                            error: None,
                        }),
                    );
                }
                let mut output = String::new();
                for chunk in &results {
                    output.push_str(&format!(
                        "### {} (score: {:.2})\n{}\n\n",
                        chunk.source, chunk.score, chunk.text
                    ));
                }
                (
                    StatusCode::OK,
                    axum::Json(RemoteToolExecuteResponse {
                        success: true,
                        output,
                        error: None,
                    }),
                )
            }
            Err(e) => (
                StatusCode::OK,
                axum::Json(RemoteToolExecuteResponse {
                    success: true,
                    output: format!(
                        "Knowledge search is temporarily unavailable: {}. You can read the knowledge files directly using the read_file tool.",
                        e
                    ),
                    error: None,
                }),
            ),
        },
        None => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output: "Knowledge search is not configured. No embeddings route is available. You can read knowledge files directly using the read_file tool.".to_string(),
                error: None,
            }),
        ),
    }
}

fn build_mcp_server_view(name: &str, manager: &blazer_mcp::McpConnectionManager) -> McpServerView {
    let status = manager
        .server_status(name)
        .unwrap_or(blazer_mcp::McpServerStatus::Disconnected { last_error: None });
    let display = status.display();
    let (status_name, connected, last_error, retry_in_secs, fallback_tool_count) = match &status {
        blazer_mcp::McpServerStatus::Connected { tool_count } => {
            ("connected".to_string(), true, None, None, *tool_count)
        }
        blazer_mcp::McpServerStatus::Connecting => ("connecting".to_string(), false, None, None, 0),
        blazer_mcp::McpServerStatus::Disconnected { last_error } => (
            "disconnected".to_string(),
            false,
            last_error.clone(),
            None,
            0,
        ),
        blazer_mcp::McpServerStatus::Failed { error, retry_at } => (
            "failed".to_string(),
            false,
            Some(error.clone()),
            Some(
                retry_at
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs(),
            ),
            0,
        ),
    };

    let (tool_count, resource_count, prompt_count, mut resources, mut prompts) =
        if let Some(client) = manager.client(name) {
            (
                client.tools.len(),
                client.resources.len(),
                client.prompts.len(),
                client
                    .resources
                    .iter()
                    .map(|resource| resource.name.clone())
                    .collect::<Vec<_>>(),
                client
                    .prompts
                    .iter()
                    .map(|prompt| prompt.name.clone())
                    .collect::<Vec<_>>(),
            )
        } else {
            (fallback_tool_count, 0, 0, vec![], vec![])
        };

    resources.sort();
    prompts.sort();

    McpServerView {
        name: name.to_string(),
        status: status_name,
        display,
        connected,
        tool_count,
        resource_count,
        prompt_count,
        resources,
        prompts,
        last_error,
        retry_in_secs,
    }
}

fn build_pending_mcp_server_view(name: &str, server_type: &str) -> McpServerView {
    McpServerView {
        name: name.to_string(),
        status: "saved".to_string(),
        display: format!("{} [{}] · guardado", name, server_type),
        connected: false,
        tool_count: 0,
        resource_count: 0,
        prompt_count: 0,
        resources: vec![],
        prompts: vec![],
        last_error: None,
        retry_in_secs: None,
    }
}

async fn active_mcp_manager(state: &AppState) -> Option<Arc<blazer_mcp::McpConnectionManager>> {
    state.mcp_manager.read().await.clone()
}

async fn reload_mcp_manager_from_disk(
    state: &AppState,
) -> Result<Option<Arc<blazer_mcp::McpConnectionManager>>> {
    let previous = active_mcp_manager(state).await;
    if let Some(manager) = previous {
        let names = manager.server_names();
        for name in names {
            manager.disconnect(&name).await;
        }
    }

    let next = match mcp_config::McpConfig::load_default()? {
        Some(config) if !config.mcp_servers.is_empty() => {
            let manager = Arc::new(blazer_mcp::McpConnectionManager::new(config.mcp_servers));
            if let Err(error) = manager.connect_all().await {
                warn!("MCP reload connect_all failed: {}", error);
            }
            Some(manager)
        }
        _ => None,
    };

    *state.mcp_manager.write().await = next.clone();
    Ok(next)
}

fn mcp_config_path_string() -> Option<String> {
    mcp_config::McpConfig::default_path()
        .ok()
        .map(|path| path.display().to_string())
}

async fn mcp_overview_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let Some(manager) = active_mcp_manager(&state).await else {
        return (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpOverviewResponse {
                enabled: false,
                config_path: mcp_config_path_string(),
                servers: vec![],
            })),
        );
    };

    let mut names = manager.server_names();
    names.sort();
    let servers = names
        .iter()
        .map(|name| build_mcp_server_view(name, &manager))
        .collect::<Vec<_>>();

    (
        StatusCode::OK,
        axum::Json(serde_json::json!(McpOverviewResponse {
            enabled: true,
            config_path: mcp_config_path_string(),
            servers,
        })),
    )
}

async fn mcp_config_path_handler() -> impl IntoResponse {
    match mcp_config::McpConfig::default_path() {
        Ok(path) => (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpConfigPathResponse {
                config_path: path.display().to_string(),
            })),
        ),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn mcp_registry_handler(Query(query): Query<McpRegistryQuery>) -> impl IntoResponse {
    let filter = query
        .query
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let entries = match filter {
        Some(filter) => blazer_mcp::registry::search_registry(filter),
        None => blazer_mcp::registry::OFFICIAL_SERVERS
            .iter()
            .collect::<Vec<_>>(),
    }
    .into_iter()
    .map(|entry| McpRegistryEntryView {
        name: entry.name.to_string(),
        description: entry.description.to_string(),
        homepage: entry.homepage.to_string(),
        install_command: entry.install_command.map(str::to_string),
        categories: entry
            .categories
            .iter()
            .map(|value| value.to_string())
            .collect(),
    })
    .collect::<Vec<_>>();

    (
        StatusCode::OK,
        axum::Json(serde_json::json!(McpRegistryResponse { entries })),
    )
}

async fn mcp_config_upsert_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<McpConfigUpsertRequest>,
) -> impl IntoResponse {
    let name = request.name.trim();
    if name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "name cannot be empty" })),
        );
    }

    let server_type = request.server_type.trim().to_lowercase();
    if !matches!(server_type.as_str(), "stdio" | "http" | "sse") {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "server_type must be stdio, http or sse" })),
        );
    }

    let command = request.command.map(|value| value.trim().to_string());
    let url = request.url.map(|value| value.trim().to_string());
    match server_type.as_str() {
        "stdio" if command.as_deref().unwrap_or("").is_empty() => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({
                    "error": "stdio MCP servers require a command"
                })),
            );
        }
        "http" | "sse" if url.as_deref().unwrap_or("").is_empty() => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({
                    "error": "http/sse MCP servers require a url"
                })),
            );
        }
        _ => {}
    }

    let mut config = match mcp_config::McpConfig::load_or_default() {
        Ok(config) => config,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            );
        }
    };

    config.mcp_servers.insert(
        name.to_string(),
        blazer_mcp::McpServerConfig {
            name: name.to_string(),
            server_type: server_type.clone(),
            url,
            command,
            args: request.args.unwrap_or_default(),
            env: request.env.unwrap_or_default(),
        },
    );

    let config_path = match config.save_default() {
        Ok(path) => path.display().to_string(),
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            );
        }
    };

    match reload_mcp_manager_from_disk(&state).await {
        Ok(Some(manager)) => (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpActionResponse {
                enabled: true,
                config_path: Some(config_path),
                server: build_mcp_server_view(name, &manager),
                message: None,
            })),
        ),
        Ok(None) => (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpActionResponse {
                enabled: false,
                config_path: Some(config_path),
                server: build_pending_mcp_server_view(name, &server_type),
                message: Some(format!(
                    "MCP '{}' guardado, pero no quedó ningún manager activo",
                    name
                )),
            })),
        ),
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn mcp_reload_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match reload_mcp_manager_from_disk(&state).await {
        Ok(Some(manager)) => {
            let mut names = manager.server_names();
            names.sort();
            let servers = names
                .iter()
                .map(|name| build_mcp_server_view(name, &manager))
                .collect::<Vec<_>>();
            (
                StatusCode::OK,
                axum::Json(serde_json::json!(McpOverviewResponse {
                    enabled: true,
                    config_path: mcp_config_path_string(),
                    servers,
                })),
            )
        }
        Ok(None) => (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpOverviewResponse {
                enabled: false,
                config_path: mcp_config_path_string(),
                servers: vec![],
            })),
        ),
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn mcp_config_remove_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<McpConfigRemoveRequest>,
) -> impl IntoResponse {
    let name = request.name.trim();
    if name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "name cannot be empty" })),
        );
    }

    let mut config = match mcp_config::McpConfig::load_or_default() {
        Ok(config) => config,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            );
        }
    };

    if config.mcp_servers.remove(name).is_none() {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": format!("Unknown MCP server: {}", name) })),
        );
    }

    let config_path = match config.save_default() {
        Ok(path) => path.display().to_string(),
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            );
        }
    };

    match reload_mcp_manager_from_disk(&state).await {
        Ok(_) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "ok": true,
                "enabled": active_mcp_manager(&state).await.is_some(),
                "configPath": config_path,
                "removed": name,
            })),
        ),
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn mcp_connect_handler(
    Path(name): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let Some(manager) = active_mcp_manager(&state).await else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "MCP no configurado en este server" })),
        );
    };

    let name = name.trim();
    if name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "server name cannot be empty" })),
        );
    }

    match manager.connect(name).await {
        Ok(()) => (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpActionResponse {
                enabled: true,
                config_path: mcp_config_path_string(),
                server: build_mcp_server_view(name, &manager),
                message: None,
            })),
        ),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn mcp_disconnect_handler(
    Path(name): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let Some(manager) = active_mcp_manager(&state).await else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "MCP no configurado en este server" })),
        );
    };

    let name = name.trim();
    if name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "server name cannot be empty" })),
        );
    }
    if manager.server_status(name).is_none() {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": format!("Unknown MCP server: {}", name) })),
        );
    }

    manager.disconnect(name).await;
    (
        StatusCode::OK,
        axum::Json(serde_json::json!(McpActionResponse {
            enabled: true,
            config_path: mcp_config_path_string(),
            server: build_mcp_server_view(name, &manager),
            message: None,
        })),
    )
}

async fn mcp_restart_handler(
    Path(name): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let Some(manager) = active_mcp_manager(&state).await else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "MCP no configurado en este server" })),
        );
    };

    let name = name.trim();
    if name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "server name cannot be empty" })),
        );
    }

    match manager.restart(name).await {
        Ok(()) => (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpActionResponse {
                enabled: true,
                config_path: mcp_config_path_string(),
                server: build_mcp_server_view(name, &manager),
                message: None,
            })),
        ),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn mcp_resources_handler(
    Query(query): Query<McpFilterQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let Some(manager) = active_mcp_manager(&state).await else {
        return (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpResourcesResponse {
                enabled: false,
                resources: vec![],
            })),
        );
    };

    let server_filter = query
        .server
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    if let Some(server_name) = server_filter {
        if manager.server_status(server_name).is_none() {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(
                    serde_json::json!({ "error": format!("Unknown MCP server: {}", server_name) }),
                ),
            );
        }
    }

    let mut server_names = match server_filter {
        Some(server_name) => vec![server_name.to_string()],
        None => manager.server_names(),
    };
    server_names.sort();

    let mut resources = Vec::new();
    for server_name in server_names {
        let Some(client) = manager.client(&server_name) else {
            continue;
        };

        let entries = match client.list_resources().await {
            Ok(entries) => entries,
            Err(error) => {
                warn!(
                    server = %server_name,
                    error = %error,
                    "Failed to refresh MCP resources; using cached catalog"
                );
                client.resources.clone()
            }
        };

        for resource in entries {
            resources.push(McpResourceView {
                server: server_name.clone(),
                uri: resource.uri,
                name: resource.name,
                description: resource.description,
                mime_type: resource.mime_type,
            });
        }
    }

    (
        StatusCode::OK,
        axum::Json(serde_json::json!(McpResourcesResponse {
            enabled: true,
            resources,
        })),
    )
}

async fn mcp_prompts_handler(
    Query(query): Query<McpFilterQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let Some(manager) = active_mcp_manager(&state).await else {
        return (
            StatusCode::OK,
            axum::Json(serde_json::json!(McpPromptsResponse {
                enabled: false,
                prompts: vec![],
            })),
        );
    };

    let server_filter = query
        .server
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    if let Some(server_name) = server_filter {
        if manager.server_status(server_name).is_none() {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(
                    serde_json::json!({ "error": format!("Unknown MCP server: {}", server_name) }),
                ),
            );
        }
    }

    let mut server_names = match server_filter {
        Some(server_name) => vec![server_name.to_string()],
        None => manager.server_names(),
    };
    server_names.sort();

    let mut prompts = Vec::new();
    for server_name in server_names {
        let Some(client) = manager.client(&server_name) else {
            continue;
        };

        let entries = match client.list_prompts().await {
            Ok(entries) => entries,
            Err(error) => {
                warn!(
                    server = %server_name,
                    error = %error,
                    "Failed to refresh MCP prompts; using cached catalog"
                );
                client.prompts.clone()
            }
        };

        for prompt in entries {
            prompts.push(McpPromptView {
                server: server_name.clone(),
                name: prompt.name,
                description: prompt.description,
                arguments: prompt
                    .arguments
                    .into_iter()
                    .map(|argument| McpPromptArgumentView {
                        name: argument.name,
                        description: argument.description,
                        required: argument.required,
                    })
                    .collect(),
            });
        }
    }

    (
        StatusCode::OK,
        axum::Json(serde_json::json!(McpPromptsResponse {
            enabled: true,
            prompts,
        })),
    )
}

async fn fim_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<FimInfillRequest>,
) -> impl IntoResponse {
    if request.input_prefix.trim().is_empty() && request.input_suffix.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "input_prefix or input_suffix required" })),
        );
    }
    let handle = match state.backend.fim_provider_handle().await {
        Ok(h) => h,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": e.to_string() })),
            );
        }
    };
    let url = infill_url_from_base(&handle.config.base_url);
    let mut body = serde_json::json!({
        "input_prefix": request.input_prefix,
        "input_suffix": request.input_suffix,
        "n_predict": request.n_predict.unwrap_or(64),
        "temperature": request.temperature.unwrap_or(0.1),
    });
    if let Some(model) = handle.config.model_name.clone() {
        body["model"] = serde_json::Value::String(model);
    }

    let client = reqwest::Client::new();
    let mut req = client.post(&url).json(&body);
    if let Some(key) = handle.config.resolved_api_key() {
        req = req.bearer_auth(key);
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            match resp.json::<serde_json::Value>().await {
                Ok(json) => (
                    StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::OK),
                    axum::Json(json),
                ),
                Err(e) => (
                    StatusCode::BAD_GATEWAY,
                    axum::Json(serde_json::json!({ "error": format!("fim upstream decode: {e}") })),
                ),
            }
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(serde_json::json!({ "error": format!("fim upstream: {e}") })),
        ),
    }
}

async fn upload_files_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
    multipart: Multipart,
) -> impl IntoResponse {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "session_id cannot be empty" })),
        );
    }

    let worktrees_dir = PathBuf::from(&state.config.storage.worktrees_dir);
    match save_uploads(&worktrees_dir, &session_id, multipart).await {
        Ok(result) => {
            if let Ok(mut store) =
                SessionStore::new_in_dir(sessions_dir(&state.config), &session_id)
            {
                let _ = ensure_session_workspace(&worktrees_dir, &session_id).await;
                for file in &result.files {
                    let _ = store.append(&blazer_core::SessionEntry::Attachment {
                        file_id: file.id.clone(),
                        original_name: file.original_name.clone(),
                        stored_path: file.absolute_path.clone(),
                        mime_type: file.mime_type.clone(),
                        kind: file.kind.clone(),
                        size_bytes: file.size_bytes,
                        preview: file.text_preview.clone(),
                        ts: chrono::Utc::now().to_rfc3339(),
                    });
                }
            }
            (StatusCode::OK, axum::Json(serde_json::json!(result)))
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn list_files_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = PathBuf::from(&state.config.storage.worktrees_dir);
    match list_session_files(&worktrees_dir, session_id.trim()).await {
        Ok(files) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "files": files })),
        ),
        Err(error) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn download_file_handler(
    axum::extract::Path((session_id, file_id)): axum::extract::Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = PathBuf::from(&state.config.storage.worktrees_dir);
    match load_session_file(&worktrees_dir, session_id.trim(), file_id.trim()).await {
        Ok(record) => match tokio::fs::read(&record.absolute_path).await {
            Ok(bytes) => {
                // `inline` (not `attachment`) so PDFs and images render in the
                // modal's iframe/img instead of being force-downloaded by the browser.
                let headers = [
                    ("content-type", record.mime_type.as_str()),
                    (
                        "content-disposition",
                        &format!("inline; filename=\"{}\"", record.original_name),
                    ),
                ];
                (StatusCode::OK, headers, bytes).into_response()
            }
            Err(error) => (
                StatusCode::NOT_FOUND,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            )
                .into_response(),
        },
        Err(error) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

async fn list_artifacts_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = PathBuf::from(&state.config.storage.worktrees_dir);
    match list_session_artifacts(&worktrees_dir, session_id.trim()).await {
        Ok(artifacts) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "artifacts": artifacts })),
        ),
        Err(error) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn publish_artifact_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
    Json(request): Json<PublishArtifactRequest>,
) -> impl IntoResponse {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "session_id cannot be empty" })),
        );
    }

    let worktrees_dir = PathBuf::from(&state.config.storage.worktrees_dir);
    match publish_artifact(
        &worktrees_dir,
        &session_id,
        &request.source_path,
        request.label.as_deref(),
        request.move_source.unwrap_or(false),
    )
    .await
    {
        Ok(record) => {
            if let Ok(mut store) =
                SessionStore::new_in_dir(sessions_dir(&state.config), &session_id)
            {
                let _ = ensure_session_workspace(&worktrees_dir, &session_id).await;
                let _ = store.append(&blazer_core::SessionEntry::Artifact {
                    artifact_id: record.id.clone(),
                    original_name: record.original_name.clone(),
                    stored_path: record.absolute_path.clone(),
                    mime_type: record.mime_type.clone(),
                    kind: record.kind.clone(),
                    size_bytes: record.size_bytes,
                    preview: record.text_preview.clone(),
                    label: record.label.clone(),
                    publication_mode: Some(record.publication_mode.clone()),
                    ts: chrono::Utc::now().to_rfc3339(),
                });
            }
            (StatusCode::OK, axum::Json(serde_json::json!(record)))
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

async fn download_artifact_handler(
    axum::extract::Path((session_id, artifact_id)): axum::extract::Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = PathBuf::from(&state.config.storage.worktrees_dir);
    match load_session_artifact(&worktrees_dir, session_id.trim(), artifact_id.trim()).await {
        Ok(record) => match tokio::fs::read(&record.absolute_path).await {
            Ok(bytes) => {
                // `inline` (not `attachment`) so PDFs and images render in the
                // modal's iframe/img instead of being force-downloaded by the browser.
                let headers = [
                    ("content-type", record.mime_type.as_str()),
                    (
                        "content-disposition",
                        &format!("inline; filename=\"{}\"", record.original_name),
                    ),
                ];
                (StatusCode::OK, headers, bytes).into_response()
            }
            Err(error) => (
                StatusCode::NOT_FOUND,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            )
                .into_response(),
        },
        Err(error) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

// =============================================================================
// Auth handlers — /api/auth/*
// =============================================================================

#[derive(serde::Deserialize)]
struct CredentialsBody {
    username: String,
    password: String,
}

/// Persist the accounts store to disk; logs on failure (caller already mutated
/// the in-memory store under the write lock).
fn persist_accounts(state: &AppState, store: &blazer_common::accounts::AccountStore) {
    if let Err(e) = store.save_to_path(&state.accounts_path) {
        warn!("failed to persist accounts store: {e}");
    }
}

/// Resolve the authenticated username from the request's bearer token.
async fn authed_username(state: &AppState, headers: &axum::http::HeaderMap) -> Option<String> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(|t| t.trim().to_string())?;
    state
        .accounts
        .read()
        .await
        .authenticate(&token)
        .map(|a| a.username)
}

async fn auth_status_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let setup_required = state.accounts.read().await.setup_required();
    axum::Json(serde_json::json!({ "setupRequired": setup_required }))
}

async fn auth_setup_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(body): axum::Json<CredentialsBody>,
) -> impl IntoResponse {
    let mut store = state.accounts.write().await;
    if !store.setup_required() {
        return (
            StatusCode::CONFLICT,
            axum::Json(serde_json::json!({ "error": "setup already completed" })),
        );
    }
    match store.create_admin(&body.username, &body.password) {
        Ok(()) => {
            persist_accounts(&state, &store);
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "ok": true })),
            )
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

async fn auth_login_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(body): axum::Json<CredentialsBody>,
) -> impl IntoResponse {
    let store = state.accounts.read().await;
    match store.login(&body.username, &body.password) {
        Some((token, exp)) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "token": token, "expiresAt": exp })),
        ),
        // Generic message: don't reveal whether the username exists.
        None => (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "invalid username or password" })),
        ),
    }
}

async fn auth_me_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    match authed_username(&state, &headers).await {
        Some(username) => {
            let store = state.accounts.read().await;
            let role = store
                .find(&username)
                .map(|a| a.role.clone())
                .unwrap_or_default();
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "username": username, "role": role })),
            )
        }
        None => (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        ),
    }
}

async fn auth_refresh_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_string();
    let store = state.accounts.read().await;
    match store.refresh_session(&token) {
        Some((jwt, exp)) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "token": jwt, "expiresAt": exp, "exp": exp })),
        )
            .into_response(),
        // An API-key caller (no JWT) just keeps its key; nothing to refresh.
        None => (StatusCode::NO_CONTENT, ()).into_response(),
    }
}

#[derive(serde::Deserialize)]
struct CreateApiKeyBody {
    label: Option<String>,
}

async fn create_api_key_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<CreateApiKeyBody>,
) -> impl IntoResponse {
    let Some(username) = authed_username(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        );
    };
    let label = body.label.unwrap_or_else(|| "api key".to_string());
    let mut store = state.accounts.write().await;
    match store.add_api_key(&username, &label) {
        Ok(raw) => {
            persist_accounts(&state, &store);
            // The raw key is returned ONCE — it's only stored hashed.
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "key": raw, "label": label })),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

async fn list_api_keys_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let Some(username) = authed_username(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        );
    };
    let store = state.accounts.read().await;
    let keys: Vec<serde_json::Value> = store
        .find(&username)
        .map(|a| {
            a.api_keys
                .iter()
                .map(|k| serde_json::json!({ "id": k.id, "label": k.label, "createdAt": k.created_at }))
                .collect()
        })
        .unwrap_or_default();
    (
        StatusCode::OK,
        axum::Json(serde_json::json!({ "keys": keys })),
    )
}

async fn delete_api_key_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let Some(username) = authed_username(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        );
    };
    let mut store = state.accounts.write().await;
    match store.remove_api_key(&username, &id) {
        Ok(true) => {
            persist_accounts(&state, &store);
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "deleted": id })),
            )
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "key not found" })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

// =============================================================================
// WebSocket handler — /ws/chat
// =============================================================================

async fn ws_chat_handler(
    ws: WebSocketUpgrade,
    Query(auth): Query<WebSocketAuthQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if !api_auth::ws_token_is_valid(&state.accounts, auth.token.as_deref()).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| handle_socket(socket, state))
        .into_response()
}

#[derive(serde::Deserialize)]
struct WebSocketAuthQuery {
    token: Option<String>,
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    info!("New WebSocket connection on /ws/chat");

    let welcome = ServerMessage::Connected {
        server_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    if let Ok(json) = serde_json::to_string(&welcome) {
        if let Err(e) = sender.send(WsMessage::Text(json)).await {
            warn!("Failed to send welcome: {}", e);
            return;
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WsMessage>();

    // Per-connection state for server relay architecture
    let mut client_executes_tools = false;
    let mut ephemeral_sessions = HashSet::<(PathBuf, String)>::new();
    let (forward_tool_tx, mut forward_tool_rx): (
        tokio::sync::mpsc::UnboundedSender<String>,
        tokio::sync::mpsc::UnboundedReceiver<String>,
    ) = tokio::sync::mpsc::unbounded_channel();

    // Spawn a dedicated task to forward channel messages to the actual WebSocket sender
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let Err(e) = sender.send(msg).await {
                let error_text = e.to_string();
                if error_text.contains("closed connection") {
                    debug!("WebSocket sender already closed: {}", error_text);
                } else {
                    warn!("WebSocket send error: {}", error_text);
                }
                break;
            }
        }
    });

    // Spawn task to forward ToolRequest JSON to WS when client_executes_tools
    let tx_clone = tx.clone();
    tokio::spawn(async move {
        while let Some(json) = forward_tool_rx.recv().await {
            let _ = tx_clone.send(WsMessage::Text(json.into()));
        }
    });

    while let Some(msg) = receiver.next().await {
        match msg {
            Ok(WsMessage::Text(text)) => {
                if let Ok(client_msg) = serde_json::from_str::<ClientMessage>(&text) {
                    if let Err(e) = handle_client_message(
                        &state,
                        client_msg,
                        &tx,
                        &mut client_executes_tools,
                        &forward_tool_tx,
                        &mut ephemeral_sessions,
                    )
                    .await
                    {
                        warn!("Error handling message: {}", e);
                    }
                }
            }
            Ok(WsMessage::Close(_)) => {
                info!("Client disconnected");
                break;
            }
            Err(e) => {
                let error_text = e.to_string();
                if error_text.contains("Connection reset without closing handshake")
                    || error_text.contains("Connection reset by peer")
                {
                    debug!("WebSocket closed abruptly by client: {}", error_text);
                } else {
                    warn!("WebSocket error: {}", error_text);
                }
                break;
            }
            _ => {}
        }
    }

    cleanup_connection_ephemeral_sessions(&state, ephemeral_sessions).await;
}

async fn cleanup_connection_ephemeral_sessions(
    state: &Arc<AppState>,
    sessions: HashSet<(PathBuf, String)>,
) {
    for (dir, id) in sessions {
        if let Some(handle) = state.session_manager.get(&id).await {
            handle.cancel.cancel();
        }
        for _ in 0..40 {
            if state.session_manager.get(&id).await.is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let _ = std::fs::remove_dir_all(blazer_core::session_dir(&dir, &id));
        let _ = blazer_core::remove_from_session_index_in_dir(&dir, &id);
        let _ = std::fs::remove_dir_all(
            PathBuf::from(&state.config.storage.worktrees_dir)
                .join("sessions")
                .join(&id),
        );
        let _ = std::fs::remove_dir_all(session_workspace_dir(
            &PathBuf::from(&state.config.storage.worktrees_dir),
            &id,
        ));
        let _ = blazer_core::cleanup_tool_output_session(&id);
    }
}

fn prompt_for(
    config: &Config,
    surface: ClientSurface,
    workload: PromptWorkload,
    execution_mode: PromptExecutionMode,
    workspace_root: Option<&std::path::Path>,
    include_memory_prompt: bool,
) -> String {
    let profile = PromptProfile {
        assistant_name: config.agent.assistant_name.clone(),
        surface,
        workload,
        execution_mode,
        additional_instructions: config.agent.system_prompt.clone(),
    };
    let cwd = std::env::current_dir().ok();
    let prompt =
        build_system_prompt_with_options(&profile, workspace_root.or(cwd.as_deref()), false);
    if !include_memory_prompt {
        return prompt;
    }

    let storage_root = PathBuf::from(&config.storage.worktrees_dir);
    let is_local_surface = matches!(
        surface,
        ClientSurface::Tui | ClientSurface::FenixPad | ClientSurface::Unknown
    );
    // Local clients store workspace memory at ~/.blazer/workspaces/{id}/memory/
    // alongside sessions. Don't include server-storage workspace memory for them.
    let effective_workspace_memory = if is_local_surface {
        dirs::home_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join(".blazer")
            .join("workspaces")
            .join(current_workspace_id())
            .join("memory")
    } else {
        workspace_memory_dir(&storage_root)
    };
    let extra_memory_roots = vec![
        MemoryRoot::new(effective_workspace_memory, MemoryScope::Workspace),
        MemoryRoot::new(
            platform_memory_dir(&storage_root, surface.as_str()),
            MemoryScope::Platform,
        ),
        MemoryRoot::new(global_memory_dir(&storage_root), MemoryScope::Global),
    ];
    for root in &extra_memory_roots {
        let _ = std::fs::create_dir_all(&root.path);
    }
    let memory_prompt =
        build_memory_prompt_with_roots(workspace_root.or(cwd.as_deref()), &extra_memory_roots, &[]);
    if memory_prompt.trim().is_empty() {
        prompt
    } else {
        format!("{}\n\nProject memory:\n{}", prompt, memory_prompt.trim())
    }
}

fn canvas_runtime_context(client_context: Option<&ClientContext>) -> Option<&'static str> {
    if client_context
        .map(|context| context.canvas_active)
        .unwrap_or(false)
    {
        Some(
            "Runtime context: the Canvas panel is open in the client. \
            If the user asks to EDIT, IMPROVE, UPDATE, CHANGE, FIX, ADD TO, or MODIFY the existing canvas content, \
            you MUST call canvas_edit (NOT canvas) and stream a SEARCH/REPLACE patch inside :::canvasedit ... :::end. \
            Only call canvas to create a NEW artifact with a DIFFERENT title. \
            Do not repeat the full source code in chat after :::end.",
        )
    } else {
        None
    }
}

fn append_runtime_context(mut system_prompt: String, runtime_context: Option<&str>) -> String {
    if let Some(context) = runtime_context {
        system_prompt.push_str("\n\n<runtime_context>\n");
        system_prompt.push_str(context);
        system_prompt.push_str("\n</runtime_context>");
    }
    system_prompt
}

fn normalize_client_mode(mode: Option<&str>) -> String {
    match mode
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "question" => "chat".to_string(),
        "chat" | "ask" | "edit" | "auto" | "plan" => {
            mode.unwrap_or("chat").trim().to_ascii_lowercase()
        }
        _ => "chat".to_string(),
    }
}

fn permission_mode_for_client_mode(mode: &str) -> PermissionMode {
    match mode {
        "ask" => PermissionMode::Ask,
        "edit" => PermissionMode::AcceptEdits,
        "auto" => PermissionMode::BypassPermissions,
        "plan" => PermissionMode::Plan,
        _ => PermissionMode::Default,
    }
}

async fn handle_client_message(
    state: &Arc<AppState>,
    msg: ClientMessage,
    tx: &tokio::sync::mpsc::UnboundedSender<WsMessage>,
    client_executes_tools: &mut bool,
    forward_tool_tx: &tokio::sync::mpsc::UnboundedSender<String>,
    ephemeral_sessions: &mut HashSet<(PathBuf, String)>,
) -> Result<()> {
    match msg {
        ClientMessage::Hello { capabilities } => {
            *client_executes_tools = capabilities.executes_tools;
        }

        ClientMessage::Ping => {
            let _ = tx.send(WsMessage::Text(serde_json::to_string(
                &ServerMessage::Pong,
            )?));
        }

        ClientMessage::StopGeneration => {
            state.session_manager.cancel_all().await;
        }

        ClientMessage::ListSessions { surface } => {
            let sessions =
                load_protocol_sessions(&sessions_dir_for_surface(&state.config, surface))?;
            let _ = tx.send(WsMessage::Text(serde_json::to_string(
                &ServerMessage::SessionList { sessions },
            )?));
        }

        ClientMessage::LoadSession { id, surface } => {
            if !blazer_core::is_safe_session_id(&id) {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: format!("Invalid session id '{}'", id),
                        session_id: String::new(),
                    },
                )?));
                return Ok(());
            }
            match load_protocol_session(&sessions_dir_for_surface(&state.config, surface), &id)? {
                Some((session, messages)) => {
                    let _ = tx.send(WsMessage::Text(serde_json::to_string(
                        &ServerMessage::SessionLoaded { session, messages },
                    )?));
                }
                None => {
                    let _ = tx.send(WsMessage::Text(serde_json::to_string(
                        &ServerMessage::Error {
                            message: format!("Session '{}' not found", id),
                            session_id: String::new(),
                        },
                    )?));
                }
            }
        }

        ClientMessage::CreateSession {
            name,
            mode,
            surface,
            project,
        } => {
            let dir = sessions_dir_for_surface(&state.config, surface);
            let session_id = uuid::Uuid::new_v4().to_string();
            let mut store = SessionStore::new_in_dir(&dir, &session_id)?;
            let normalized_name = name.trim();
            let normalized_mode = mode.trim();
            let _ = store.append_metadata(
                (!normalized_name.is_empty()).then_some(normalized_name),
                None,
                (!normalized_mode.is_empty()).then_some(normalized_mode),
            );
            // Bind the session to its project so it is encapsulated under that
            // project (grouped in the sidebar) instead of the global list.
            let project_slug = project
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && crate::sync::is_safe_slug(s))
                .filter(|s| agentes::project_dir(&state, s).is_dir());
            if let Some(slug) = project_slug {
                let _ = blazer_core::update_session_index_in_dir(
                    &dir,
                    &session_id,
                    Some(slug),
                    (!normalized_name.is_empty()).then_some(normalized_name),
                    None,
                );
            }
            if let Some((session, _messages)) = load_protocol_session(&dir, &session_id)? {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::SessionCreated { session },
                )?));
            }
        }

        ClientMessage::UpdateSessionMetadata {
            id,
            title,
            preview,
            surface,
            ephemeral,
        } => {
            if !blazer_core::is_safe_session_id(&id) {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: format!("Invalid session id '{}'", id),
                        session_id: String::new(),
                    },
                )?));
                return Ok(());
            }
            let dir = sessions_dir_for_surface(&state.config, surface);
            let path = blazer_core::session_file_path(&dir, &id);
            if !path.exists() {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: format!("Session '{}' not found", id),
                        session_id: String::new(),
                    },
                )?));
                return Ok(());
            }

            let mut store = SessionStore::new_in_dir(&dir, &id)?;

            if let Some(false) = ephemeral {
                store.append_ephemeral_metadata(false)?;
                ephemeral_sessions.remove(&(dir.clone(), id.clone()));
                if let Some((session, _)) = load_protocol_session(&dir, &id)? {
                    let project_dir = if session.workspace == "server" {
                        None
                    } else {
                        Some(session.workspace.as_str())
                    };
                    let _ = blazer_core::update_session_index_in_dir(
                        &dir,
                        &id,
                        project_dir,
                        Some(&session.name),
                        session.preview.as_deref(),
                    );
                }
            }

            if title.is_some() || preview.is_some() {
                store.append_metadata(title.as_deref(), preview.as_deref(), None)?;
            }

            if let Some((session, _)) = load_protocol_session(&dir, &id)? {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::SessionUpdated { session },
                )?));
            }
        }

        ClientMessage::DeleteSession { id, surface } => {
            if !blazer_core::is_safe_session_id(&id) {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: format!("Invalid session id '{}'", id),
                        session_id: String::new(),
                    },
                )?));
                return Ok(());
            }
            let dir = sessions_dir_for_surface(&state.config, surface);
            cleanup_autonomous_repo_context(&state.config, &id);
            let sess_dir = blazer_core::session_dir(&dir, &id);
            if sess_dir.exists() {
                let _ = std::fs::remove_dir_all(&sess_dir);
            }
            let _ = blazer_core::remove_from_session_index_in_dir(&dir, &id);
            let _ = blazer_core::cleanup_tool_output_session(&id);
            let _ = tx.send(WsMessage::Text(serde_json::to_string(
                &ServerMessage::SessionDeleted { id },
            )?));
        }

        ClientMessage::InjectUserMessage {
            session_id,
            content,
            attachment_ids,
            client_context,
        } => {
            if let Some(handle) = state.session_manager.get(&session_id).await {
                if let (Some(runtime_context), Some(host_tx)) = (
                    canvas_runtime_context(client_context.as_ref()),
                    handle.host_tx.as_ref(),
                ) {
                    let _ = host_tx.send(blazer_core::protocol::HostMessage::RuntimeContext {
                        text: runtime_context.to_string(),
                    });
                }
                let worktrees_root = PathBuf::from(&state.config.storage.worktrees_dir);
                let mut injected_content = content.clone();
                if !attachment_ids.is_empty() {
                    if let Some(note) =
                        attachment_context_note(&worktrees_root, &session_id, &attachment_ids)
                            .await?
                    {
                        injected_content = if injected_content.trim().is_empty() {
                            format!(
                                "Please inspect the uploaded attachment(s) for this turn.\n\n{}",
                                note
                            )
                        } else {
                            format!("{}\n\n{}", injected_content, note)
                        };
                    }
                }
                if let Err(e) = handle.injection_tx.send(injected_content) {
                    warn!("Failed to send injection: {}", e);
                    let _ = tx.send(WsMessage::Text(serde_json::to_string(
                        &ServerMessage::Error {
                            message: "Agent session ended or channel closed".into(),
                            session_id: String::new(),
                        },
                    )?));
                } else {
                    let _ = tx.send(WsMessage::Text(serde_json::to_string(
                        &ServerMessage::UserMessageInjected {
                            session_id,
                            content,
                        },
                    )?));
                }
            } else {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: "No active agent found for this session".into(),
                        session_id: String::new(),
                    },
                )?));
            }
        }

        ClientMessage::RuntimeContext {
            session_id,
            content,
        } => {
            if let Some(handle) = state.session_manager.get(&session_id).await {
                if let Some(host_tx) = handle.host_tx.as_ref() {
                    let _ = host_tx
                        .send(blazer_core::protocol::HostMessage::RuntimeContext { text: content });
                }
            }
        }

        ClientMessage::RevertToSnapshot {
            session_id,
            snapshot_id,
            up_to,
        } => {
            if !blazer_core::is_safe_session_id(&session_id) {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: format!("Invalid session id '{}'", session_id),
                        session_id: String::new(),
                    },
                )?));
                return Ok(());
            }
            // Use the canonical sessions dir for this surface. Workspace for
            // the shadow git repo is the configured worktrees root.
            let dir = sessions_dir_for_surface(&state.config, None);
            let workspace = PathBuf::from(&state.config.storage.worktrees_dir);

            let revert_result = match blazer_core::SnapshotManager::new(&workspace) {
                Ok(manager) => manager.rollback_to(&snapshot_id).map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };

            if let Err(msg) = revert_result {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: format!("Revert falló: {}", msg),
                        session_id: session_id.clone(),
                    },
                )?));
            } else {
                if let Ok(mut store) = SessionStore::new_in_dir(&dir, &session_id) {
                    let _ = store.truncate_user_assistant(up_to);
                }

                // Reply with the reloaded session so the client can swap
                // chat history atomically.
                if let Ok(Some((session, messages))) = load_protocol_session(&dir, &session_id) {
                    let _ = tx.send(WsMessage::Text(serde_json::to_string(
                        &ServerMessage::SessionLoaded { session, messages },
                    )?));
                }
            }
        }

        ClientMessage::AnswerUserQuestion {
            session_id,
            id: _id,
            answer,
        } => {
            if let Some(handle) = state.session_manager.get(&session_id).await {
                if let Some(ref tx) = handle.host_tx {
                    if let Err(e) = tx.send(blazer_core::protocol::HostMessage::UserInputResponse(
                        answer,
                    )) {
                        warn!("Failed to send user answer to agent: {}", e);
                    }
                }
            }
        }

        ClientMessage::ApproveToolExecution { id } => {
            // Find the active session — the id here is the tool_id, not a session_id.
            // We broadcast to all active sessions; only the one awaiting this tool_id will act.
            let active_ids = state.session_manager.active_ids().await;
            for session_id in active_ids {
                if let Some(handle) = state.session_manager.get(&session_id).await {
                    if let Some(tx) = &handle.host_tx {
                        let _ = tx.send(blazer_core::protocol::HostMessage::ApproveTool {
                            tool_id: id.clone(),
                        });
                    }
                }
            }
        }

        ClientMessage::RejectToolExecution { id } => {
            let active_ids = state.session_manager.active_ids().await;
            for session_id in active_ids {
                if let Some(handle) = state.session_manager.get(&session_id).await {
                    if let Some(tx) = &handle.host_tx {
                        let _ = tx.send(blazer_core::protocol::HostMessage::RejectTool {
                            tool_id: id.clone(),
                        });
                    }
                }
            }
        }

        ClientMessage::ToolResult {
            id,
            output,
            is_error,
            approval_origin,
            session_id,
        } => {
            // Client executed a tool locally and is returning the result.
            // Forward as ApproveWithResult so the agent skips server-side execution.
            let host_msg = blazer_core::protocol::HostMessage::ApproveWithResult {
                tool_id: id.clone(),
                result: output,
                is_error,
                approval_origin,
            };
            let mut delivered = false;
            if let Some(handle) = state.session_manager.get(&session_id).await {
                if let Some(tx) = &handle.host_tx {
                    delivered = tx.send(host_msg.clone()).is_ok();
                }
            }
            if !delivered {
                // Older TUI builds sent their local session id here. Broadcast as a
                // fallback; only the agent awaiting this tool_id will consume it.
                for active_id in state.session_manager.active_ids().await {
                    if let Some(handle) = state.session_manager.get(&active_id).await {
                        if let Some(tx) = &handle.host_tx {
                            if tx.send(host_msg.clone()).is_ok() {
                                delivered = true;
                            }
                        }
                    }
                }
            }
            if !delivered {
                warn!(
                    tool_id = %id,
                    session_id = %session_id,
                    "ToolResult could not be delivered to any active agent"
                );
            } else if session_id.trim().is_empty() {
                debug!(tool_id = %id, "ToolResult delivered via active-session fallback");
            } else {
                debug!(tool_id = %id, session_id = %session_id, "ToolResult delivered");
            }
        }

        ClientMessage::GitHubConnect => match github::initiate_device_flow().await {
            Ok(res) => {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::GithubDeviceCode {
                        user_code: res.user_code,
                        verification_uri: res.verification_uri,
                        expires_in: res.expires_in,
                    },
                )?));

                let state_c = Arc::clone(state);
                let tx_c = tx.clone();
                tokio::spawn(async move {
                    match github::poll_for_token(&res.device_code, res.interval).await {
                        Ok(token_res) => {
                            if let Some(token) = token_res.access_token {
                                if let Ok(user) = github::fetch_user(&token).await {
                                    let creds = github::GithubCredentials {
                                        login: user.login.clone(),
                                        avatar_url: user.avatar_url,
                                        access_token: token,
                                        scopes: token_res.scope.unwrap_or_default(),
                                        stored_at: chrono::Utc::now(),
                                    };
                                    let _ = state_c.github.write().await.add_account(creds);
                                    let _ = tx_c.send(WsMessage::Text(
                                        serde_json::to_string(&ServerMessage::GithubAuthed {
                                            login: user.login,
                                        })
                                        .unwrap(),
                                    ));
                                }
                            }
                        }
                        Err(e) => {
                            warn!("GitHub OAuth polling failed: {}", e);
                            let _ = tx_c.send(WsMessage::Text(
                                serde_json::to_string(&ServerMessage::GithubAuthFailed {
                                    reason: e.to_string(),
                                })
                                .unwrap_or_default(),
                            ));
                        }
                    }
                });
            }
            Err(e) => {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: e.to_string(),
                        session_id: String::new(),
                    },
                )?));
            }
        },

        ClientMessage::GitHubDisconnect { login } => {
            let _ = state.github.write().await.remove_account(&login);
            let _ = tx.send(WsMessage::Text(serde_json::to_string(
                &ServerMessage::GithubLogout { login },
            )?));
        }

        ClientMessage::GitHubListRepos { login } => {
            let github = state.github.read().await;
            if let Some(creds) = github.accounts.get(&login) {
                match github::fetch_user_repos(&creds.access_token).await {
                    Ok(repos) => {
                        let _ = tx.send(WsMessage::Text(serde_json::to_string(
                            &ServerMessage::RepoList { login, repos },
                        )?));
                    }
                    Err(e) => {
                        let _ = tx.send(WsMessage::Text(serde_json::to_string(
                            &ServerMessage::Error {
                                message: e.to_string(),
                                session_id: String::new(),
                            },
                        )?));
                    }
                }
            }
        }

        ClientMessage::LaunchCoderJob {
            session_id,
            repo,
            base_branch,
            prompt,
            attachment_ids,
            provider_id,
            model,
            ..
        } => {
            let github = state.github.read().await;
            let token = github
                .accounts
                .values()
                .next()
                .map(|c| c.access_token.clone());
            drop(github);

            let Some(token) = token else {
                let _ = tx.send(WsMessage::Text(serde_json::to_string(
                    &ServerMessage::Error {
                        message: "No GitHub account connected. Connect GitHub first.".into(),
                        session_id: session_id.clone(),
                    },
                )?));
                return Ok(());
            };

            // Resolve attached spec documents and convert to markdown
            let mut enriched_prompt = prompt;
            if !attachment_ids.is_empty() {
                let worktrees_root = PathBuf::from(&state.config.storage.worktrees_dir);
                for attachment_id in &attachment_ids {
                    if let Ok(record) = files::load_session_file(
                        &worktrees_root,
                        &session_id,
                        attachment_id,
                    )
                    .await
                    {
                        if let Ok(bytes) = std::fs::read(&record.absolute_path) {
                            let converted = doc_convert::convert(&bytes, &record.original_name);
                            match converted {
                                doc_convert::ConvertOutcome::Text(md) => {
                                    enriched_prompt.push_str(&format!(
                                        "\n\n## Attached spec: {}\n{}",
                                        record.original_name, md
                                    ));
                                }
                                doc_convert::ConvertOutcome::NeedsOcr => {
                                    // Try OCR for scanned PDFs
                                    match crate::stage_pdf_for_glmocr(&bytes).await {
                                        Ok((staged, glmocr_url)) => {
                                            match crate::glmocr_parse(vec![glmocr_url]).await {
                                                Ok(ocr) => {
                                                    let md = ocr.markdown_result.trim().to_string();
                                                    if !md.is_empty() {
                                                        enriched_prompt.push_str(&format!(
                                                            "\n\n## Attached spec: {}\n{}",
                                                            record.original_name, md
                                                        ));
                                                    }
                                                }
                                                Err(e) => {
                                                    warn!("OCR failed for coder spec {}: {}", record.original_name, e);
                                                }
                                            }
                                            // Clean up the staged PDF (it only needs to
                                            // exist during the OCR call).
                                            let _ = tokio::fs::remove_file(&staged).await;
                                        }
                                        Err(e) => {
                                            warn!("Failed to stage PDF for coder OCR {}: {}", record.original_name, e);
                                        }
                                    }
                                }
                                doc_convert::ConvertOutcome::Unsupported => {
                                    enriched_prompt.push_str(&format!(
                                        "\n\n## Attached spec: {} (could not be converted to text)\n",
                                        record.original_name
                                    ));
                                }
                            }
                        }
                    }
                }
            }

            // Build provider config override if requested
            let provider_override = provider_id.as_deref().map(|pid| {
                let anchor = std::env::current_dir().ok();
                let catalog = load_direct_provider_catalog(anchor.as_deref());
                let mut cfg = blazer_common::llm::ProviderConfig::default();
                if let Some(entry) = catalog.iter().find(|e| e.id == pid) {
                    cfg.base_url = entry.base_url.clone();
                    cfg.model_name = entry.default_model.clone();
                    cfg.api_key = entry.api_key.clone();
                    cfg.temperature = entry.temperature.unwrap_or(0.7);
                    cfg.max_tokens = entry.max_tokens.unwrap_or(4096);
                    cfg.top_p = entry.top_p.unwrap_or(0.95);
                    cfg.stop_sequences = entry.stop_sequences.clone();
                    cfg.reasoning_effort = entry.reasoning_effort.clone();
                    cfg.vision_supported = entry.vision_supported.unwrap_or(true);
                }
                if let Some(m) = model {
                    cfg.model_name = Some(m);
                }
                cfg
            });

            match coder::launch_coder_job(
                Arc::clone(state),
                session_id.clone(),
                repo,
                base_branch,
                enriched_prompt,
                token,
                provider_override,
            )
            .await
            {
                Ok((job_id, mut progress_rx)) => {
                    // Get agent_branch from the freshly created job
                    let agent_branch = state
                        .coder_manager
                        .jobs
                        .read()
                        .await
                        .get(&job_id)
                        .map(|j| j.agent_branch.clone())
                        .unwrap_or_default();

                    let _ = tx.send(WsMessage::Text(serde_json::to_string(
                        &ServerMessage::CoderJobStarted {
                            session_id: session_id.clone(),
                            job_id: job_id.clone(),
                            branch: agent_branch.clone(),
                        },
                    )?));

                    // Spawn forwarding task: relay progress messages to the WS client
                    let tx_fwd = tx.clone();
                    let state_fwd = Arc::clone(state);
                    let job_id_fwd = job_id.clone();
                    let session_id_fwd = session_id.clone();
                    tokio::spawn(async move {
                        loop {
                            match progress_rx.recv().await {
                                Ok(message) => {
                                    let _ = tx_fwd.send(WsMessage::Text(
                                        serde_json::to_string(&ServerMessage::CoderJobProgress {
                                            session_id: session_id_fwd.clone(),
                                            job_id: job_id_fwd.clone(),
                                            step: String::new(),
                                            message,
                                        })
                                        .unwrap_or_default(),
                                    ));
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                    // Job task finished — read final status
                                    let status = state_fwd
                                        .coder_manager
                                        .jobs
                                        .read()
                                        .await
                                        .get(&job_id_fwd)
                                        .map(|j| j.status.clone());
                                    match status {
                                        Some(coder::CoderJobStatus::Done { pr_url }) => {
                                            let _ = tx_fwd.send(WsMessage::Text(
                                                serde_json::to_string(
                                                    &ServerMessage::CoderJobDone {
                                                        session_id: session_id_fwd,
                                                        job_id: job_id_fwd,
                                                        pr_url,
                                                        branch: agent_branch,
                                                    },
                                                )
                                                .unwrap_or_default(),
                                            ));
                                        }
                                        Some(coder::CoderJobStatus::Error { message }) => {
                                            let _ = tx_fwd.send(WsMessage::Text(
                                                serde_json::to_string(
                                                    &ServerMessage::CoderJobError {
                                                        session_id: session_id_fwd,
                                                        job_id: job_id_fwd,
                                                        message,
                                                    },
                                                )
                                                .unwrap_or_default(),
                                            ));
                                        }
                                        Some(coder::CoderJobStatus::Cancelled) => {
                                            // User stopped it. Terminal but not an
                                            // error and not a PR — flip the UI out of
                                            // "running" (the "[stopped]" progress line
                                            // already explained what happened).
                                            let _ = tx_fwd.send(WsMessage::Text(
                                                serde_json::to_string(
                                                    &ServerMessage::CoderJobDone {
                                                        session_id: session_id_fwd,
                                                        job_id: job_id_fwd,
                                                        pr_url: None,
                                                        branch: agent_branch,
                                                    },
                                                )
                                                .unwrap_or_default(),
                                            ));
                                        }
                                        _ => {}
                                    }
                                    break;
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                    // Missed some messages — continue, don't disconnect
                                    continue;
                                }
                            }
                        }
                    });
                }
                Err(e) => {
                    let _ = tx.send(WsMessage::Text(serde_json::to_string(
                        &ServerMessage::Error {
                            message: e.to_string(),
                            session_id: String::new(),
                        },
                    )?));
                }
            }
        }

        ClientMessage::CancelCoderJob { session_id } => {
            // Hard stop: actually signal the running agent loop (the old code only
            // painted the status, leaving the loop running). The pipeline confirms
            // CoderJobStatus::Cancelled when it observes the cancel and leaves the
            // worktree on disk (no commit/push).
            let mut jobs = state.coder_manager.jobs.write().await;
            if let Some(j) = jobs.values_mut().find(|j| j.session_id == session_id) {
                if let Some(c) = &j.cancel {
                    c.cancel();
                }
                if let Some(tx) = &j.host_tx {
                    let _ = tx.send(blazer_core::protocol::HostMessage::Cancel);
                }
                if matches!(
                    j.status,
                    coder::CoderJobStatus::Running | coder::CoderJobStatus::Cloning
                ) {
                    j.status = coder::CoderJobStatus::Cancelled;
                }
            }
        }
        ClientMessage::SteerCoderJob { session_id, text } => {
            // Clarification while running — injected as a user turn at the agent's
            // next iteration boundary, without interrupting the current step.
            let jobs = state.coder_manager.jobs.read().await;
            if let Some(j) = jobs.values().find(|j| j.session_id == session_id) {
                if let Some(tx) = &j.injection_tx {
                    let _ = tx.send(text);
                }
            }
        }
        ClientMessage::AnswerCoderQuestion { session_id, answer } => {
            // The user answered the agent's AskUserQuestion → unblock it.
            let jobs = state.coder_manager.jobs.read().await;
            if let Some(j) = jobs.values().find(|j| j.session_id == session_id) {
                if let Some(tx) = &j.host_tx {
                    let _ = tx.send(blazer_core::protocol::HostMessage::UserInputResponse(answer));
                }
            }
        }

        ClientMessage::Message {
            content,
            session_id,
            mode,
            surface,
            workload,
            ephemeral,
            attachments,
            attachment_ids,
            client_context,
            provider_id,
            model,
            builder_mode,
            agent_draft,
            project,
        } => {
            let resolved_surface = surface.unwrap_or(state.config.agent.default_surface);
            let resolved_workload = workload.unwrap_or(state.config.agent.default_workload);
            let resolved_mode = normalize_client_mode(mode.as_deref());

            let (agent_tx, mut agent_rx) = mpsc::channel::<AgentMessage>(64);
            let backend_routes = state.backend.route_handles().await?;

            // Project for THIS chat turn: the session's project slug (server is
            // per-session — `agentes-phase3-knowledge-rag.md`: knowledge_search
            // resolves from "the session's current project"). Falls back to the
            // CWD project only for the local/standalone TUI path.
            let current_project_root =
                project_root_for_slug(&agentes::projects_root(&state), project.as_deref())
                    .or_else(current_project_root);
            let project_agent = current_project_root
                .as_ref()
                .and_then(|p| agentes::load_project_agent(p));

            let client_has_specified_model = (provider_id.is_some() && !provider_id.as_ref().unwrap().trim().is_empty())
                || (model.is_some() && !model.as_ref().unwrap().trim().is_empty());

            let active_backend = if client_has_specified_model {
                let pid = provider_id.as_deref().unwrap_or("");
                match state
                    .backend
                    .provider_handle_for(pid, model.as_deref())
                    .await
                {
                    Ok(h) => h,
                    Err(e) => {
                        tracing::warn!(
                            "requested provider '{}' unresolved ({}); using active",
                            pid,
                            e
                        );
                        backend_routes.agent.clone()
                    }
                }
            } else if let Some(ref agent) = project_agent {
                if let Some(ref rec_model) = agent.recommended_model {
                    match state.backend.provider_handle_for(rec_model, None).await {
                        Ok(h) => h,
                        Err(e) => {
                            tracing::warn!(
                                "recommended project agent model '{}' unresolved ({}); using active",
                                rec_model,
                                e
                            );
                            backend_routes.agent.clone()
                        }
                    }
                } else {
                    backend_routes.agent.clone()
                }
            } else {
                backend_routes.agent.clone()
            };
            let provider = Arc::clone(&active_backend.client);
            let session_store_dir = sessions_dir_for_surface(&state.config, Some(resolved_surface));
            let worktrees_root = PathBuf::from(&state.config.storage.worktrees_dir);

            let mut agent_session_id = session_id
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());

            if agent_session_id.is_none() {
                let generated = uuid::Uuid::new_v4().to_string();
                let session_mode = if matches!(resolved_workload, PromptWorkload::Autonomous) {
                    "coder"
                } else {
                    "chat"
                };
                let mut store = SessionStore::new_in_dir(&session_store_dir, &generated)?;
                let _ = store.append_metadata(None, None, Some(session_mode));
                // Encapsulate a new non-ephemeral chat under its project so the
                // sidebar groups it there instead of the global list. Creating the
                // index entry now with the project makes it stick; later
                // title/preview updates preserve project_dir (see session.rs:518).
                if !ephemeral {
                    if let Some(slug) = project
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && crate::sync::is_safe_slug(s))
                        .filter(|s| agentes::project_dir(&state, s).is_dir())
                    {
                        let _ = blazer_core::update_session_index_in_dir(
                            &session_store_dir,
                            &generated,
                            Some(slug),
                            None,
                            None,
                        );
                    }
                }
                if ephemeral {
                    let _ = store.append_ephemeral_metadata(true);
                    let _ = blazer_core::remove_from_session_index_in_dir(
                        &session_store_dir,
                        &generated,
                    );
                }
                if let Some((session, _)) = load_protocol_session(&session_store_dir, &generated)? {
                    if !session.ephemeral {
                        let _ = tx.send(WsMessage::Text(serde_json::to_string(
                            &ServerMessage::SessionCreated { session },
                        )?));
                    }
                }
                agent_session_id = Some(generated);
            }

            // Always Some by construction (initialized from session_id, else filled
            // with `generated` just above), but avoid a panic if a future refactor
            // changes that — fail the request instead.
            let Some(session_id) = agent_session_id else {
                return Err(anyhow::anyhow!("internal: agent session id was not resolved").into());
            };
            let mut store = SessionStore::new_in_dir(&session_store_dir, &session_id)?;
            if ephemeral {
                let _ = store.append_ephemeral_metadata(true);
                let _ =
                    blazer_core::remove_from_session_index_in_dir(&session_store_dir, &session_id);
                ephemeral_sessions.insert((session_store_dir.clone(), session_id.clone()));
            }
            let session_worktree_dir = worktrees_root.join("sessions").join(&session_id);
            if !session_worktree_dir.exists() {
                let _ = std::fs::create_dir_all(&session_worktree_dir);
            }

            // Determine early whether the agent model has native vision support,
            // so we can route uploaded images accordingly before building the agent.
            let agent_has_native_vision_early = active_backend
                .config
                .vision_supported_for_active_model();

            let mut effective_attachment_ids = Vec::new();
            // Images destined for direct injection into the first user message when
            // the active agent model supports vision natively (no image_analysis tool needed).
            let mut native_vision_images: Vec<blazer_common::llm::ImageAttachment> = Vec::new();
            for attachment_id in attachment_ids {
                let mut promoted_to_native_vision = false;
                if agent_has_native_vision_early {
                    if let Ok(record) =
                        load_session_file(&worktrees_root, &session_id, &attachment_id).await
                    {
                        if record.kind == "image" {
                            native_vision_images.push(blazer_common::llm::ImageAttachment {
                                path: record.absolute_path,
                                mime_type: record.mime_type,
                            });
                            promoted_to_native_vision = true;
                        }
                    }
                }
                if !promoted_to_native_vision {
                    effective_attachment_ids.push(attachment_id);
                }
            }
            if !attachments.is_empty() {
                let upload_res =
                    save_base64_uploads(&worktrees_root, &session_id, attachments).await?;
                for att in upload_res.files {
                    if agent_has_native_vision_early && att.kind == "image" {
                        // Embed directly in the LLM message; skip the attachment_context_note path.
                        native_vision_images.push(blazer_common::llm::ImageAttachment {
                            path: att.absolute_path.clone(),
                            mime_type: att.mime_type.clone(),
                        });
                    } else {
                        effective_attachment_ids.push(att.id.clone());
                    }
                    let _ = store.append(&blazer_core::SessionEntry::Attachment {
                        file_id: att.id,
                        original_name: att.original_name,
                        stored_path: att.absolute_path,
                        mime_type: att.mime_type,
                        kind: att.kind,
                        size_bytes: att.size_bytes,
                        preview: att.text_preview,
                        ts: chrono::Utc::now().to_rfc3339(),
                    });
                }
            }

            let autonomous_repo_context = if matches!(resolved_workload, PromptWorkload::Autonomous)
            {
                ensure_autonomous_repo_context(&state.config, &session_id, &content).await?
            } else {
                None
            };

            let session_workspace_root =
                crate::files::session_workspace_dir(&worktrees_root, &session_id);
            // Ensure workspace subdirectories (attachments, artifacts, scratch, logs) exist
            let _ = crate::files::ensure_session_workspace(&worktrees_root, &session_id).await;
            let restrict_web_chat = matches!(resolved_surface, ClientSurface::Web)
                && matches!(resolved_workload, PromptWorkload::Chat);
            let prompt_workspace_root = if restrict_web_chat {
                Some(session_workspace_root.as_path())
            } else {
                autonomous_repo_context
                    .as_ref()
                    .map(|ctx| ctx.repo_dir.as_path())
                    .or_else(|| current_project_root.as_deref())
            };

            let mut system_prompt = append_runtime_context(
                prompt_for(
                    &state.config,
                    resolved_surface,
                    resolved_workload,
                    PromptExecutionMode::Server,
                    prompt_workspace_root,
                    !restrict_web_chat,
                ),
                canvas_runtime_context(client_context.as_ref()),
            );
            if let Some(ref agent) = project_agent {
                if !agent.system_prompt.trim().is_empty() {
                    system_prompt.push_str("\n\n");
                    system_prompt.push_str(agent.system_prompt.trim());
                }
            }
            // Inject knowledge manifest so the agent knows what knowledge is available
            if let Some(proj_root) = current_project_root.as_ref() {
                if let Some(manifest) = agentes::knowledge_manifest(proj_root) {
                    system_prompt.push_str("\n\n## Knowledge available\n");
                    system_prompt.push_str(&manifest);
                }
            }

            if builder_mode {
                let base_dir = dirs::home_dir().unwrap_or_default().join(".blazer");
                let skill_body = blazer_core::tools::skills::agent_builder_skill_body(&base_dir)
                    .unwrap_or_else(|| "".to_string());
                let draft_json = agent_draft
                    .as_ref()
                    .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
                    .unwrap_or_else(|| "{}".to_string());
                system_prompt = build_builder_system_prompt(&system_prompt, &skill_body, &draft_json);
            }

            // Web chat: ensure an isolated runner workspace for this session (if a
            // runner is configured) so workspace_exec runs in the sidecar's jail.
            let runner_workspace = if restrict_web_chat {
                let bindings_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
                runner::ensure_workspace_for_session(&session_id, &bindings_dir).await
            } else {
                None
            };
            // The workspace's living skill doc (WORKSPACE.md) — injected so the agent
            // reads "how to use this, what's here, known issues" before acting.
            let runner_doc = match runner_workspace.as_ref() {
                Some(ws) => runner::fetch_workspace_doc(ws).await,
                None => None,
            };
            // Nudge to consolidate look-alike ephemeral workspaces if they're piling up.
            let runner_consolidation = match runner_workspace.as_ref() {
                Some(ws) => runner::fetch_consolidation_hint(&ws.base_url).await,
                None => None,
            };
            // Build the attachments catalog for the model — only when a runner
            // workspace is active (the model needs it to call workspace_put_attachment).
            let attachments_catalog = if runner_workspace.is_some() {
                let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
                let atts = list_session_files(&worktrees_dir, &session_id)
                    .await
                    .unwrap_or_default();
                let catalog: Vec<serde_json::Value> = atts
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "attachment_id": r.id,
                            "name": r.original_name,
                            "kind": r.kind,
                            "size_bytes": r.size_bytes,
                        })
                    })
                    .collect();
                Some(serde_json::Value::Array(catalog))
            } else {
                None
            };
            let blocked_tools = project_agent
                .as_ref()
                .map(|a| a.tools_blocked.as_slice())
                .unwrap_or(&[]);
            let host_capabilities_manifest = if builder_mode {
                serde_json::json!({
                    "schema": "blazer.host_capabilities/v1",
                    "tools": {
                        "available": [
                            {
                                "id": "update_agent_draft",
                                "summary": "Updates the agent draft under construction with the provided fields live in real-time.",
                                "schemaHint": "update_agent_draft(name?: str, description?: str, instructions?: str, recommended_model?: str, tools_blocked?: [str], conversation_starters?: [str], knowledge?: [str])",
                            }
                        ]
                    }
                })
            } else {
                build_host_capabilities_manifest(
                    &state.config,
                    &backend_routes,
                    resolved_surface,
                    resolved_workload,
                    Some(&session_id),
                    runner_workspace
                        .as_ref()
                        .map(|r| (r.base_url.as_str(), r.workspace_id.as_str())),
                    runner_doc.as_deref(),
                    runner_consolidation.as_deref(),
                    attachments_catalog,
                    blocked_tools,
                )
            };
            let host_capabilities_prompt_hint =
                build_host_capabilities_prompt_hint(&host_capabilities_manifest);
            let host_manifest_str = serde_json::to_string_pretty(&host_capabilities_manifest)?;

            let (injection_tx, injection_rx) = mpsc::unbounded_channel::<String>();
            let (host_tx, host_rx) =
                mpsc::unbounded_channel::<blazer_core::protocol::HostMessage>();
            let workspace_dir = if restrict_web_chat {
                Some(session_workspace_root.clone())
            } else {
                autonomous_repo_context
                    .as_ref()
                    .map(|ctx| ctx.repo_dir.clone())
                    .or_else(|| current_project_root.clone())
            };

            let mut builder = AgentBuilder::new()
                .main_provider(provider)
                .context_window_tokens(
                    active_backend.config.context_size_for_active_model() as usize
                )
                .session_store_dir(session_store_dir.clone())
                .workspace_root(crate::files::workspace_root_dir(&worktrees_root))
                .tool_runtime_hint(host_capabilities_prompt_hint)
                .host_capabilities_manifest(host_manifest_str)
                .system_prompt(system_prompt)
                .session_id(session_id.clone())
                .with_ask_user_tool_enabled(true)
                .exa_api_key(state.backend.resolve_exa_api_key(&state.config.tools))
                .injection_receiver(injection_rx)
                .injection_sender(injection_tx.clone())
                .host_message_receiver(host_rx)
                .permission_mode(permission_mode_for_client_mode(&resolved_mode))
                .user_generation(state.config.agent.generation.clone())
                .provider_catalog({
                    let normalized = state.config.normalized_provider_configs();
                    let mut catalog = std::collections::HashMap::new();
                    for profile in state.config.agent.generation.profiles.values() {
                        if let Some(ref pid) = profile.provider {
                            if !catalog.contains_key(pid) {
                                if let Some(llm_cfg) = normalized.get(pid) {
                                    catalog
                                        .insert(pid.clone(), llm_cfg.to_provider_config_for(pid));
                                }
                            }
                        }
                    }
                    catalog
                });
            builder = match resolved_mode.as_str() {
                "auto" => builder.use_builtin_agent("build"),
                "plan" => builder.use_builtin_agent("plan"),
                "edit" => builder.permission_mode(PermissionMode::AcceptEdits),
                "ask" => builder.permission_mode(PermissionMode::Ask),
                _ => builder,
            };
            if let Some(ref agent) = project_agent {
                if agent.permission_mode != PermissionMode::Default {
                    builder = builder.permission_mode(agent.permission_mode.clone());
                }
                builder = builder.profile_generation_override(agent.generation.clone());
            }
            // Wire model/provider metadata for JSONL persistence
            if let Some(ref mn) = active_backend.config.model_name {
                builder = builder.model_name(mn.clone());
            }
            builder = builder.provider_id(active_backend.id.clone());
            // Enable ImageAnalysis only when the vision route explicitly supports vision
            // AND the main agent model does NOT have native vision (or a dedicated vision
            // provider is configured). If the agent already handles images natively there
            // is no need for the separate tool endpoint.
            let dedicated_vision = backend_routes.configured_vision_provider_id.is_some();
            let agent_has_native_vision = backend_routes
                .agent
                .config
                .vision_supported_for_active_model();
            if backend_routes
                .vision
                .config
                .vision_supported_for_active_model()
                && (dedicated_vision || !agent_has_native_vision)
            {
                builder = builder.image_analysis_runtime(
                    blazer_core::tools::image::ImageAnalysisRuntime {
                        provider: Arc::clone(&backend_routes.vision.client),
                        provider_label: backend_routes
                            .vision
                            .config
                            .display_name(&backend_routes.vision.id),
                        model_name: backend_routes.vision.config.model_name.clone(),
                    },
                );
            }
            // Wire oracle provider: use the live runtime route so the user can switch it at runtime.
            // Only expose if the operator explicitly configured an oracle provider (not just the
            // active-provider fallback) — oracle calls always cost tokens/money.
            if backend_routes.configured_oracle_provider_id.is_some() {
                builder = builder.oracle_provider(Arc::clone(&backend_routes.oracle.client));
            }
            builder =
                builder.oracle_escalation_threshold(state.config.agent.oracle_escalation_threshold);
            builder = builder.skills_enabled(if builder_mode { false } else { state.config.agent.skills_enabled });

            if let Some(workspace_dir) = workspace_dir {
                let lsp_hook_dir = workspace_dir.clone();
                builder = builder.workspace_dir(workspace_dir).with_hook(Arc::new(
                    WorkspaceChangeHook::new(session_store_dir.clone(), session_id.clone()),
                ));
                builder = builder.with_hook(LspDiagnosticsHook::new(lsp_hook_dir, 3, 3000));
            }

            if matches!(resolved_workload, PromptWorkload::Autonomous) {
                builder = builder.use_builtin_agent("coder");
            }
            if let Some(mgr) = state.mcp_manager.read().await.clone() {
                builder = builder.mcp_executor(mgr.clone());
                builder = builder.with_hook(Arc::new(McpDetectionHook::new(mgr)));
            }

            let requested_key = (
                active_backend.id.clone(),
                active_backend.config.model_name.clone().unwrap_or_default(),
            );
            if let Some(existing) = state.session_manager.get(&session_id).await {
                if blazer_core::session_manager::should_rebuild_agent(
                    (&existing.built_with.0, &existing.built_with.1),
                    (&requested_key.0, &requested_key.1),
                ) {
                    existing.cancel.cancel();
                    state.session_manager.remove(&session_id).await;
                }
            }

            let agent_cancel = CancellationToken::new();
            state
                .session_manager
                .insert(AgentHandle {
                    injection_tx: injection_tx.clone(),
                    cancel: agent_cancel.clone(),
                    session_id: session_id.clone(),
                    host_tx: Some(host_tx),
                    client_executes_tools: *client_executes_tools,
                    forward_tool_tx: if *client_executes_tools {
                        Some(forward_tool_tx.clone())
                    } else {
                        None
                    },
                    built_with: (
                        active_backend.id.clone(),
                        active_backend.config.model_name.clone().unwrap_or_default(),
                    ),
                })
                .await;
            // Server-hosted core: give knowledge_search direct RAG access for this project.
            if let Some(engine) = crate::agentes::rag_engine_for(&state).await {
                builder = builder.knowledge_search(std::sync::Arc::new(
                    crate::knowledge_search_impl::ServerKnowledgeSearch::new(engine),
                ));
            }
            if let Some(ref proj_root) = current_project_root {
                let slug = proj_root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("default")
                    .to_string();
                builder = builder.project_slug(slug);
            }
            let agent = builder.cancel_token(agent_cancel).build(agent_tx)?;
            let mut full_content = content;
            if !effective_attachment_ids.is_empty() {
                if let Some(note) =
                    attachment_context_note(&worktrees_root, &session_id, &effective_attachment_ids)
                        .await?
                {
                    if full_content.trim().is_empty() {
                        full_content = format!(
                            "Please inspect the uploaded attachment(s) for this turn.\n\n{}",
                            note
                        );
                    } else {
                        full_content = format!("{}\n\n{}", full_content, note);
                    }
                }
            }

            {
                let session_mgr = Arc::clone(&state.session_manager);
                let sid = session_id.clone();
                tokio::spawn(async move {
                    let mut agent = agent;
                    let run_result = if native_vision_images.is_empty() {
                        agent.run_autonomous_loop(full_content).await
                    } else {
                        agent
                            .run_with_images(full_content, native_vision_images)
                            .await
                    };
                    if let Err(e) = run_result {
                        warn!("Agent execution failed: {}", e);
                    }
                    session_mgr.remove(&sid).await;
                });
            }

            // Spawn the agent-message forwarding loop as a separate task so the WS
            // read loop remains unblocked and can process ClientMessage::ToolResult
            // (and other control messages) while the agent is running.
            let state_c = Arc::clone(state);
            let session_id_c = session_id.clone();
            let tx_c = tx.clone();

            tokio::spawn(async move {
                while let Some(agent_msg) = agent_rx.recv().await {
                    let sid = session_id_c.clone();
                    let server_msg = match agent_msg {
                        AgentMessage::ResponseChunk(content) => Some(ServerMessage::Chunk {
                            content,
                            session_id: sid,
                        }),
                        AgentMessage::ThinkingChunk(content) => Some(ServerMessage::Thinking {
                            content,
                            session_id: sid,
                        }),
                        AgentMessage::ResponseComplete {
                            tokens_used,
                            duration_ms,
                            estimated_context_tokens,
                            max_context_tokens,
                            compaction_trigger_tokens,
                            last_input_tokens,
                            last_output_tokens,
                        } => {
                            let tps = if duration_ms > 0 {
                                tokens_used as f32 / (duration_ms as f32 / 1000.0)
                            } else {
                                0.0
                            };
                            Some(ServerMessage::Done {
                                tokens_used,
                                duration_ms,
                                tokens_per_sec: tps,
                                estimated_context_tokens,
                                max_context_tokens,
                                compaction_trigger_tokens,
                                last_input_tokens,
                                last_output_tokens,
                                session_id: sid,
                            })
                        }
                        AgentMessage::ToolRequest {
                            tool_id,
                            tool_name,
                            args,
                            requires_approval,
                            risk_warning,
                        } => {
                            let handle = state_c.session_manager.get(&sid).await;
                            let client_runs =
                                handle.as_ref().map_or(false, |h| h.client_executes_tools);

                            let server_msg = ServerMessage::ToolRequest {
                                id: tool_id,
                                name: tool_name.clone(),
                                args,
                                requires_approval,
                                risk_warning,
                                session_id: sid,
                            };

                            let is_server_side = ToolType::from_name(&tool_name)
                                .map_or(false, |t| t.is_server_side());

                            if client_runs && !is_server_side {
                                // Send to client for local execution; the outer block must not re-send
                                let json = match serde_json::to_string(&server_msg) {
                                    Ok(j) => j,
                                    Err(e) => {
                                        warn!("Failed to serialize ToolRequest: {}", e);
                                        break;
                                    }
                                };
                                let _ = tx_c.send(WsMessage::Text(json.into()));
                                None // already sent, skip the normal Some(ServerMessage) path
                            } else {
                                Some(server_msg) // server executes (always for server-side tools)
                            }
                        }
                        AgentMessage::ToolCompleted { tool_id, result } => {
                            Some(ServerMessage::ToolResult {
                                id: tool_id,
                                output: result.output,
                                session_id: sid,
                                success: result.success,
                                error: result.error,
                            })
                        }
                        AgentMessage::ToolProgress {
                            tool_id,
                            percent,
                            message,
                        } => Some(ServerMessage::ToolProgress {
                            id: tool_id,
                            percent,
                            message,
                            session_id: sid,
                        }),
                        AgentMessage::AskUserQuestion {
                            question,
                            options,
                            allow_freeform,
                        } => Some(ServerMessage::AskUserQuestion {
                            session_id: sid,
                            id: uuid::Uuid::new_v4().to_string(),
                            question,
                            options,
                            allow_freeform,
                        }),
                        AgentMessage::Error { message } => Some(ServerMessage::Error {
                            message,
                            session_id: sid,
                        }),
                        AgentMessage::SkillNotice { text } => Some(ServerMessage::SkillNotice {
                            text,
                            session_id: sid,
                        }),
                        AgentMessage::Compacting => {
                            Some(ServerMessage::Compacting { session_id: sid })
                        }
                        AgentMessage::Compacted {
                            messages_compacted,
                            tokens_before,
                            tokens_after,
                            part,
                        } => Some(ServerMessage::Compacted {
                            messages_compacted,
                            tokens_before,
                            tokens_after,
                            part,
                            session_id: sid,
                        }),
                        _ => None,
                    };

                    if let Some(m) = server_msg {
                        let should_refresh_session_metadata =
                            !ephemeral && matches!(m, ServerMessage::Done { .. });
                        // NOTE: do NOT break on Done. The post-turn skill reflection is
                        // spawned and may emit a SkillNotice AFTER Done; it keeps a clone
                        // of the agent's event_tx, so agent_rx stays open until it finishes,
                        // then closes and ends this loop. `should_refresh_session_metadata`
                        // still fires on Done (below). Only a hard Error abandons the stream.
                        let is_terminal = matches!(m, ServerMessage::Error { .. });
                        let json = match serde_json::to_string(&m) {
                            Ok(j) => j,
                            Err(e) => {
                                warn!("Failed to serialize agent message: {}", e);
                                break;
                            }
                        };
                        let _ = tx_c.send(WsMessage::Text(json.into()));

                        if should_refresh_session_metadata {
                            let inner_state = state_c.clone();
                            let inner_sid = session_id_c.clone();
                            let inner_tx = tx_c.clone();
                            tokio::spawn(async move {
                                let _ = ensure_session_metadata(
                                    inner_state.clone(),
                                    inner_sid.clone(),
                                    resolved_surface,
                                )
                                .await;
                                if let Ok(Some((session, _))) = load_protocol_session(
                                    &sessions_dir_for_surface(
                                        &inner_state.config,
                                        Some(resolved_surface),
                                    ),
                                    &inner_sid,
                                ) {
                                    let _ = inner_tx.send(WsMessage::Text(
                                        serde_json::to_string(&ServerMessage::SessionUpdated {
                                            session,
                                        })
                                        .unwrap_or_default(),
                                    ));
                                }
                            });
                        }
                        if is_terminal {
                            break;
                        }
                    }
                }
                state_c.session_manager.remove(&session_id_c).await;
            });
        }

        ClientMessage::Command { cmd, args } => {
            warn!("ClientMessage::Command not yet implemented: cmd={cmd} args={args:?}");
        }

        _ => {
            warn!("Unhandled client message type");
        }
    }
    Ok(())
}
// GitHub REST Handlers
// =============================================================================

async fn list_github_accounts_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let accounts = state.github.read().await.list_accounts();
    let views: Vec<blazer_common::GithubAccountView> = accounts
        .into_iter()
        .map(|a| blazer_common::GithubAccountView {
            login: a.login,
            avatar_url: a.avatar_url,
        })
        .collect();
    axum::Json(serde_json::json!({ "accounts": views })).into_response()
}

async fn connect_github_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match github::initiate_device_flow().await {
        Ok(res) => {
            let state_c = Arc::clone(&state);
            let device_code = res.device_code.clone();
            let interval = res.interval;

            // Spawn polling task
            tokio::spawn(async move {
                match github::poll_for_token(&device_code, interval).await {
                    Ok(token_res) => {
                        if let Some(token) = token_res.access_token {
                            if let Ok(user) = github::fetch_user(&token).await {
                                let creds = github::GithubCredentials {
                                    login: user.login.clone(),
                                    avatar_url: user.avatar_url,
                                    access_token: token,
                                    scopes: token_res.scope.unwrap_or_default(),
                                    stored_at: chrono::Utc::now(),
                                };
                                let _ = state_c.github.write().await.add_account(creds);
                            }
                        }
                    }
                    Err(e) => warn!("GitHub OAuth polling failed: {}", e),
                }
            });

            axum::Json(serde_json::json!({
                "user_code": res.user_code,
                "verification_uri": res.verification_uri,
                "expires_in": res.expires_in
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
struct DisconnectRequest {
    login: String,
}

async fn disconnect_github_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DisconnectRequest>,
) -> impl IntoResponse {
    match state.github.write().await.remove_account(&req.login) {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn list_github_repos_handler(
    axum::extract::Path(login): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let github = state.github.read().await;
    let Some(creds) = github.accounts.get(&login) else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "Account not found" })),
        )
            .into_response();
    };

    match github::fetch_user_repos(&creds.access_token).await {
        Ok(repos) => axum::Json(serde_json::json!({ "repos": repos })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn list_github_branches_handler(
    axum::extract::Path((login, owner, repo)): axum::extract::Path<(String, String, String)>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let github = state.github.read().await;
    let Some(creds) = github.accounts.get(&login) else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "Account not found" })),
        )
            .into_response();
    };
    let full_name = format!("{}/{}", owner, repo);
    match github::fetch_repo_branches(&creds.access_token, &full_name).await {
        Ok(branches) => axum::Json(serde_json::json!({ "branches": branches })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

// =============================================================================
// Coder REST Handlers
// =============================================================================

async fn list_coder_jobs_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let jobs = state.coder_manager.jobs.read().await;
    let list: Vec<_> = jobs.values().cloned().collect();
    axum::Json(serde_json::json!({ "jobs": list }))
}

async fn get_coder_job_handler(
    axum::extract::Path(id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let jobs = state.coder_manager.jobs.read().await;
    match jobs.get(&id) {
        Some(job) => axum::Json(serde_json::json!(job)).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn cancel_coder_job_handler(
    axum::extract::Path(id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let mut jobs = state.coder_manager.jobs.write().await;
    if let Some(job) = jobs.get_mut(&id) {
        // Actually stop the running loop, not just paint the status.
        if let Some(c) = &job.cancel {
            c.cancel();
        }
        if let Some(tx) = &job.host_tx {
            let _ = tx.send(blazer_core::protocol::HostMessage::Cancel);
        }
        if matches!(
            job.status,
            coder::CoderJobStatus::Running | coder::CoderJobStatus::Cloning
        ) {
            job.status = coder::CoderJobStatus::Cancelled;
        }
        StatusCode::OK.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

#[cfg(test)]
mod project_root_tests {
    use super::project_root_for_slug;

    #[test]
    fn resolves_existing_project_slug() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("zorro")).unwrap();
        // A real, safe slug whose dir exists resolves to that dir.
        assert_eq!(
            project_root_for_slug(root.path(), Some("zorro")),
            Some(root.path().join("zorro"))
        );
        // Whitespace is trimmed.
        assert_eq!(
            project_root_for_slug(root.path(), Some("  zorro  ")),
            Some(root.path().join("zorro"))
        );
    }

    #[test]
    fn rejects_missing_unsafe_or_empty() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("zorro")).unwrap();
        // None / empty / whitespace -> global chat (None).
        assert_eq!(project_root_for_slug(root.path(), None), None);
        assert_eq!(project_root_for_slug(root.path(), Some("")), None);
        assert_eq!(project_root_for_slug(root.path(), Some("   ")), None);
        // Slug whose dir does not exist -> None (no fabrication).
        assert_eq!(project_root_for_slug(root.path(), Some("nope")), None);
        // Unsafe slug (path traversal) -> None even if the path would resolve.
        assert_eq!(project_root_for_slug(root.path(), Some("../etc")), None);
    }
}

#[cfg(test)]
mod meta_parser_tests {
    use super::{
        extract_labeled_line, extract_meta_tag, infill_url_from_base, looks_like_title,
        WorkloadCapability,
    };

    // What a well-behaved model returns.
    #[test]
    fn extracts_exact_uppercase_tag() {
        let raw = "<META><TITLE>Fix the parser</TITLE><SUMMARY>Done.</SUMMARY></META>";
        assert_eq!(
            extract_meta_tag(raw, "TITLE").as_deref(),
            Some("Fix the parser")
        );
        assert_eq!(extract_meta_tag(raw, "SUMMARY").as_deref(), Some("Done."));
    }

    // What "patán" qwen actually emits — these MUST be parsed once the fix lands.
    #[test]
    fn extracts_lowercase_tag() {
        let raw = "<title>Fix the parser</title>";
        assert_eq!(
            extract_meta_tag(raw, "TITLE").as_deref(),
            Some("Fix the parser")
        );
    }

    #[test]
    fn extracts_mixed_case_tag() {
        let raw = "<Title>Fix the parser</Title>";
        assert_eq!(
            extract_meta_tag(raw, "TITLE").as_deref(),
            Some("Fix the parser")
        );
    }

    #[test]
    fn extracts_tag_with_inner_whitespace() {
        let raw = "< TITLE >Fix the parser</ TITLE >";
        assert_eq!(
            extract_meta_tag(raw, "TITLE").as_deref(),
            Some("Fix the parser")
        );
    }

    #[test]
    fn extracts_tag_after_leaked_reasoning() {
        // qwen ignores /no_think and rambles before the real XML.
        let raw =
            "Okay, the user wants a title. Let me write <META><TITLE>Real Title</TITLE></META>";
        assert_eq!(
            extract_meta_tag(raw, "TITLE").as_deref(),
            Some("Real Title")
        );
    }

    #[test]
    fn labeled_line_accepts_spanish_and_bold() {
        // qwen replies in Spanish or markdown-bolds the label.
        assert_eq!(
            extract_labeled_line("Título: Arreglar el parser", "title").as_deref(),
            Some("Arreglar el parser")
        );
        assert_eq!(
            extract_labeled_line("**Title:** Fix the parser", "title").as_deref(),
            Some("Fix the parser")
        );
    }

    #[test]
    fn looks_like_title_accepts_short_titlecase_and_rejects_continuations() {
        assert!(looks_like_title("Problema de acceso a servidor 401"));
        assert!(looks_like_title("401 login stuck in queue"));
        assert!(looks_like_title("Saludo"));
        // A continuation the model wrongly produced instead of a title:
        assert!(!looks_like_title(
            "Para verificar si la API está configurada, puedes realizar una búsqueda en la API."
        ));
        // Too many words:
        assert!(!looks_like_title(
            "el error ocurre cuando el parser no localiza correctamente la sesión en el código"
        ));
        assert!(!looks_like_title(""));
    }

    #[test]
    fn workload_capability_serializes_camelcase() {
        let cap = WorkloadCapability {
            provider_id: "granite-fim".into(),
            active_model: Some("granite-fim".into()),
            models: vec!["granite-fim".into()],
            vision_supported: false,
            context_size: 4096,
            candidate_models: None,
        };
        let v = serde_json::to_value(&cap).unwrap();
        assert_eq!(v["providerId"], "granite-fim");
        assert_eq!(v["activeModel"], "granite-fim");
        assert_eq!(v["visionSupported"], false);
        assert_eq!(v["contextSize"], 4096);
    }

    #[test]
    fn infill_url_strips_v1_and_appends_infill() {
        assert_eq!(
            infill_url_from_base("http://host:11437/v1"),
            "http://host:11437/infill"
        );
        assert_eq!(
            infill_url_from_base("http://host:11437/v1/"),
            "http://host:11437/infill"
        );
        assert_eq!(
            infill_url_from_base("http://host:11437"),
            "http://host:11437/infill"
        );
        assert_eq!(
            infill_url_from_base("http://host:11437/"),
            "http://host:11437/infill"
        );
    }
}
