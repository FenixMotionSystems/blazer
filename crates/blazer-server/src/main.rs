// `serde_json::json!` expands one level of macro recursion per key, and the
// capabilities payload in backend_handlers.rs has enough keys to exhaust the
// 128 default — adding a single field to it is what tripped this. Raising the
// limit here beats splitting that object into pieces nobody would keep
// together.
#![recursion_limit = "256"]

// mimalloc returns freed memory to the OS (glibc retains it), keeping the server's
// RSS tracking live usage instead of ballooning under tool-call load.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use anyhow::Result;
use axum::{
    body::Body,
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Json, Query, Request, State,
    },
    http::{header, Method, StatusCode},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Router,
};
use blazer_common::llm::{
    create_provider, ChatInput, ChatMessage as LlmChatMessage, ImageAttachment, StreamEvent,
};
use blazer_common::{
    build_memory_prompt_with_options, build_system_prompt_with_options, ClientContext,
    ClientMessage, ClientSurface, MemoryRoot, MemoryScope, PromptExecutionMode, PromptProfile,
    PromptWorkload, ServerMessage, ToolType,
};
use blazer_core::lsp::hook::LspDiagnosticsHook;
use blazer_core::{
    load_protocol_session, load_protocol_sessions, run_git, sanitize_session_preview,
    sanitize_session_title, session_has_locked_title, AgentBuilder, AgentMessage, PermissionMode,
    SessionStore, WorkspaceChangeHook, Worktree, WorktreeManager, WorktreeStatus,
};
use futures::{FutureExt, SinkExt, StreamExt};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;
use tower_http::{
    cors::{Any, CorsLayer},
    services::ServeDir,
};
use tracing::{debug, error, info, warn};

use axum::http::HeaderValue;

mod accounts_handler;
mod agent_draft;
mod agent_probe;
mod agentes;
mod audio;
mod config_desk;
mod config_designer;
mod api_auth;
mod auth_handlers;
mod backend_handlers;
mod chatgpt_auth;
mod coder;
mod connectors_handlers;
mod coauthor_settings;
mod notify_settings;
mod decision_handlers;
mod doc_convert;
mod events;
mod file_handlers;
mod files;
mod generation_card;
mod generation_settings;
mod github;
mod host_capabilities;
mod knowledge_search_impl;
mod ledger_handler;
mod live_sinks;
mod login_limit;
mod mcp_config;
mod mcp_handlers;
mod mcp_project;
mod memory_api;
mod model_favorites;
mod ocr_handlers;
mod permissions_handlers;
mod personalization;
mod pieces;
mod push;
mod relay;
#[cfg(test)]
mod relay_test_support;
mod relay_anthropic;
mod relay_responses;
mod remote;
mod research;
mod runner;
mod session_manager;
mod session_search;
mod speech_relay;
mod sessions;
mod skills_api;
mod sync;
mod util;

use blazer_server::{backend, config, run_snippets, slots};

use auth_handlers::{
    auth_change_password_handler, auth_login_handler, auth_logout_handler, auth_me_handler,
    auth_refresh_handler, auth_setup_handler, auth_status_handler, create_api_key_handler,
    delete_api_key_handler, list_api_keys_handler,
};
use backend::BackendManager;
use backend_handlers::{
    add_provider_handler, agent_tools_handler, backend_complete_handler, backend_handler, backend_title_handler,
    capabilities_handler, delete_exa_key_handler, delete_search_key_handler, diagnostics_handler,
    get_exa_key_handler, get_search_keys_handler, health_handler, model_metadata_handler,
    provider_catalog_handler, provider_models_handler, refresh_models_handler, remove_model_handler,
    remove_provider_handler, research_settings_get_handler, research_settings_update_handler,
    set_provider_enabled_handler,
    local_slots_props_handler, set_local_slots_handler,
    lora_adapters_handler, remove_model_variant_handler, set_model_variant_handler,
    select_backend_handler, set_exa_key_handler, set_model_context_handler,
    set_model_metadata_handler, set_model_output_tokens_handler, set_model_reasoning_effort_handler,
    set_model_tool_mode_handler, set_search_key_handler, set_search_tier_handler, tool_schema_handler,
    tools_handler,
    update_backend_handler, update_backend_routes_handler, valid_efforts_handler,
};
use blazer_mcp::McpDetectionHook;
use config::{Config, ProviderSource};
use file_handlers::{
    adopt_attachment_handler, asset_references_handler, delete_asset_handler,
    download_artifact_handler, download_file_handler, generated_media_handler,
    list_artifacts_handler, list_assets_handler, list_files_handler, list_library_handler,
    list_project_assets_handler, publish_artifact_handler, upload_files_handler,
};
use files::{
    attachment_context_note, current_workspace_id, ensure_session_workspace, global_memory_dir,
    list_session_files, load_session_file, platform_memory_dir, repo_worktree_dir,
    save_base64_uploads, session_workspace_dir, workspace_memory_dir, workspace_sessions_dir,
};
use host_capabilities::{
    build_host_capabilities_manifest, build_host_capabilities_prompt_hint,
};
use live_sinks::LiveSinks;
use mcp_handlers::{
    mcp_config_path_handler, mcp_config_remove_handler, mcp_config_upsert_handler,
    mcp_connect_handler, mcp_disconnect_handler, mcp_oauth_callback_handler,
    mcp_oauth_start_handler, mcp_overview_handler, mcp_prompts_handler, mcp_registry_handler,
    mcp_reload_handler, mcp_resources_handler, mcp_restart_handler, mcp_tools_handler,
};
use ocr_handlers::{
    fim_handler, glmocr_parse, ocr_handler, remote_tool_execute_handler, stage_pdf_for_glmocr,
};
use session_manager::{AgentHandle, SessionManager};
use sessions::{
    archive_session_handler, delete_session_handler, export_session_handler,
    import_session_handler, list_sessions_handler, rename_session_handler,
    session_prefs_handler, session_status_handler, set_session_prefs_handler,
};
use util::*;

/// Returns the sessions base directory from config.
pub(crate) fn sessions_dir(config: &Config) -> PathBuf {
    sessions_dir_for_surface(config, None)
}

pub(crate) fn sessions_dir_for_surface(config: &Config, surface: Option<ClientSurface>) -> PathBuf {
    let surface = surface.unwrap_or(config.agent.default_surface);
    PathBuf::from(&config.storage.sessions_dir).join(surface.as_str())
}

/// Run the turn's future with a panic caught.
///
/// `Ok(Ok(()))` is a turn that finished, `Ok(Err(..))` one that failed the way
/// it always could (lote 147 answers that one), and `Err(detail)` a task that
/// panicked — the case that had no answer at all (21.3).
async fn watched_turn<F>(turn: F) -> Result<Result<(), anyhow::Error>, String>
where
    F: std::future::Future<Output = anyhow::Result<()>>,
{
    match std::panic::AssertUnwindSafe(turn).catch_unwind().await {
        Ok(finished) => Ok(finished),
        Err(payload) => Err(panic_message(payload.as_ref())),
    }
}

/// What the tab is told when the turn's task panicked.
///
/// The `code` is what the chat translates, and it is the same kind of answer as
/// `turn_failed`: the message that asked is left with its retry, so the turn can
/// be sent again.
fn turn_crashed_frame(session_id: &str, detail: &str) -> ServerMessage {
    ServerMessage::Error {
        message: format!("The turn was cut short by an internal fault: {detail}"),
        session_id: session_id.to_string(),
        code: Some("turn_crashed".to_string()),
    }
}

/// What a panic payload says, when it says anything.
///
/// `panic!("…")` carries a `&str`, `panic!("{}", x)` a `String`, and a boxed
/// error nothing readable here. The sentence is for the log and for the tail of
/// the line the tab shows, never a whole answer.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_string();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "panic sin mensaje".to_string()
}

/// The steps of a turn that are worth waking a closed tab for: a call waiting
/// on the person's permission, a question waiting on their answer, and the end
/// of the turn.
fn push_reason_for_step(step: &ServerMessage) -> Option<push::PushReason> {
    match step {
        ServerMessage::ToolRequest {
            requires_approval: true,
            name,
            ..
        } => Some(push::PushReason::Permission {
            tool: Some(name.clone()),
        }),
        ServerMessage::AskUserQuestion { .. } => Some(push::PushReason::Answer),
        ServerMessage::Done { .. } => Some(push::PushReason::Done),
        _ => None,
    }
}

/// The name a notice calls the session. The frame does not carry it, so it is
/// read from the same file the list reads; a nameless session is named by id.
fn session_title_for_notice(
    config: &Config,
    surface: ClientSurface,
    session_id: &str,
) -> String {
    let dir = sessions_dir_for_surface(config, Some(surface));
    match load_protocol_session_with_index_workspace(&dir, session_id) {
        Ok(Some((session, _))) if !session.name.trim().is_empty() => session.name,
        _ => session_id.to_string(),
    }
}

fn load_protocol_sessions_for_surface_with_index_workspace(
    config: &Config,
    surface: Option<ClientSurface>,
) -> Result<Vec<blazer_common::Session>> {
    let dir = sessions_dir_for_surface(config, surface);
    let mut sessions = load_protocol_sessions(&dir)?;

    for session in &mut sessions {
        apply_index_workspace_to_session(&dir, session);
    }

    Ok(sessions)
}

fn apply_index_workspace_to_session(dir: &std::path::Path, session: &mut blazer_common::Session) {
    if let Some(entry) = blazer_core::load_session_index_in_dir(dir)
        .unwrap_or_default()
        .into_iter()
        .find(|entry| entry.id == session.id)
    {
        if let Some(project) = entry.project_dir {
            session.workspace = project;
        }
        session.agent_slug = entry.agent_slug;
    }
}

fn load_protocol_session_with_index_workspace(
    dir: &std::path::Path,
    session_id: &str,
) -> Result<Option<(blazer_common::Session, Vec<blazer_common::ChatMessage>)>> {
    let Some((mut session, messages)) = load_protocol_session(dir, session_id)? else {
        return Ok(None);
    };
    apply_index_workspace_to_session(dir, &mut session);
    Ok(Some((session, messages)))
}

/// Answers a client that opens a session: the transcript it has on disk, then —
/// when a turn is still writing it — what that turn has already written.
///
/// The order is the point. The snapshot makes the surface repaint, so anything
/// that arrives before it is thrown away with the old list; the words already on
/// the wire go after it, and the same lock moves the run's stream to this
/// connection, so no chunk falls between the two.
///
/// Returns whether the session exists at all: an unknown id is told so on the
/// wire rather than left waiting.
async fn send_session_snapshot(
    state: &Arc<AppState>,
    id: &str,
    surface: Option<ClientSurface>,
    tx: &tokio::sync::mpsc::UnboundedSender<WsMessage>,
) -> Result<bool> {
    let sessions_dir = sessions_dir_for_surface(&state.config, surface);
    match load_protocol_session_with_index_workspace(&sessions_dir, id)? {
        Some((session, messages)) => {
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::SessionLoaded { session, messages })?.into(),
            ));
            // Opening a session is also how a client says "I am watching this
            // one". After a reload that is the only signal there is, and
            // without it a run started by the previous connection would spend
            // the rest of its life talking to a socket nobody is listening on —
            // and a connection that joined mid-answer had no way of knowing
            // what had already been written.
            // The catch-up frame goes out from inside `attach`, under the lock
            // that moves the stream here: sent here instead, a chunk written
            // in between would reach this socket first and be overwritten by
            // the catch-up that does not contain it.
            if state.live_sinks.attach(id, tx.clone()).await? {
                info!("Reattaching live stream for session {id} to this connection");
            }
            Ok(true)
        }
        None => {
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::Error {
                    message: format!("Session '{id}' not found"),
                    session_id: String::new(),
                    code: None,
                })?
                .into(),
            ));
            Ok(false)
        }
    }
}

fn valid_existing_project_slug(state: &AppState, project: Option<&str>) -> Option<String> {
    project
        .map(str::trim)
        .filter(|slug| !slug.is_empty() && crate::sync::is_safe_slug(slug))
        .filter(|slug| agentes::project_dir(state, slug).is_dir())
        .map(ToOwned::to_owned)
}

/// The project a chat turn belongs to.
///
/// The client says it on every turn, but a client that forgets (or a chat that
/// predates the field) must not silently run outside its project: memory,
/// knowledge and plans would all lose it. When the turn carries nothing, use
/// the project the session itself records, which is the index entry for a
/// saved chat and the transcript's own start line for a temporary one.
fn resolve_turn_project(
    state: &AppState,
    dir: &std::path::Path,
    session_id: Option<&str>,
    client_project: Option<String>,
) -> Option<String> {
    if client_project
        .as_deref()
        .is_some_and(|project| !project.trim().is_empty())
    {
        return client_project;
    }
    let id = session_id.map(str::trim).filter(|id| !id.is_empty())?;
    if !blazer_core::is_safe_session_id(id) {
        return None;
    }
    let indexed = blazer_core::load_session_index_in_dir(dir)
        .unwrap_or_default()
        .into_iter()
        .find(|entry| entry.id == id)
        .and_then(|entry| entry.project_dir);
    if let Some(slug) = valid_existing_project_slug(state, indexed.as_deref()) {
        return Some(slug);
    }
    let (session, _) = load_protocol_session(dir, id).ok()??;
    valid_existing_project_slug(state, Some(session.workspace.as_str()))
}

/// Opens the transcript store for a turn.
///
/// A chat born in a project records that project on its first line. A
/// temporary chat is kept out of the session index, so that line is the only
/// place its project survives until the user saves it.
fn open_session_store_for_turn(
    dir: &std::path::Path,
    session_id: &str,
    project: Option<&str>,
) -> Result<SessionStore> {
    Ok(SessionStore::new_in_dir_with_project(
        dir,
        session_id,
        project.map(std::path::Path::new),
    )?)
}

/// Whether the transcript currently marks the chat as temporary.
fn session_is_ephemeral(dir: &std::path::Path, session_id: &str) -> bool {
    load_protocol_session(dir, session_id)
        .ok()
        .flatten()
        .is_some_and(|(session, _)| session.ephemeral)
}

/// What promoting a temporary chat to a saved one left to do.
struct PromotionOutcome {
    /// The title is still the provisional one (the first user message), so a
    /// real one has to be generated now: it was skipped while the chat was
    /// temporary.
    needs_title: bool,
}

/// Turns a temporary chat into a saved one.
fn promote_ephemeral_session(
    state: &AppState,
    dir: &std::path::Path,
    id: &str,
) -> Result<Option<PromotionOutcome>> {
    let mut store = SessionStore::new_in_dir(dir, id)?;
    store.append_ephemeral_metadata(false)?;
    let Some((session, messages)) = load_protocol_session_with_index_workspace(dir, id)? else {
        return Ok(None);
    };
    // session.workspace is NOT always a project slug — it's the
    // "server" sentinel, a real project slug, OR (for a session
    // never bound to a project) the session's own per-session
    // scratch/worktree path, an unrelated concept. Only accept
    // it as project_dir when it validates as a real, existing
    // project (same check every other project-binding call site
    // uses) — otherwise this silently clobbers a real project
    // assignment with garbage on the next metadata update.
    let project_dir = if session.workspace == "server" {
        None
    } else {
        valid_existing_project_slug(state, Some(session.workspace.as_str()))
    };
    let _ = blazer_core::update_session_index_in_dir(
        dir,
        id,
        project_dir.as_deref(),
        Some(&session.name),
        session.preview.as_deref(),
        None,
    );
    let first_user = messages
        .iter()
        .find(|message| is_human_turn(message))
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty());
    let has_reply = messages.iter().any(|message| {
        matches!(message.role, blazer_common::MessageRole::Assistant)
            && !message.content.trim().is_empty()
    });
    let needs_title = !session_has_locked_title(dir, id)
        && has_reply
        && first_user.is_some_and(|first_user| {
            metadata_needs_refresh(&session.name, session.preview.as_deref(), first_user)
        });
    Ok(Some(PromotionOutcome { needs_title }))
}

/// Where a web chat keeps its plans and todo list.
///
/// Every web chat runs in one shared workspace root, so leaving this to the
/// workspace made a plan written in one project show up in another (seen live
/// 2026-09-28). A chat in a real project shares the project's own directory; a
/// chat outside any project keeps its plans to itself.
pub(crate) fn plans_scope_for_project(
    state: &AppState,
    project: Option<&str>,
) -> blazer_core::PlansScope {
    match valid_existing_project_slug(state, project) {
        Some(slug) => {
            blazer_core::PlansScope::Dir(agentes::project_dir(state, &slug).join("agent-state"))
        }
        None => blazer_core::PlansScope::Session,
    }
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
    /// The MCP servers a project brings (its `.mcp.json`), one manager each,
    /// built the first time a session works there (lote 4 of the 01-12 design,
    /// task 4). They sit beside the server's own and never replace them.
    pub(crate) project_mcp: Arc<mcp_project::ProjectMcpManagers>,
    pub github: Arc<RwLock<github::GithubState>>,
    pub coder_manager: Arc<coder::CoderManager>,
    pub session_manager: Arc<SessionManager>,
    /// The calls the model relay is running, one per conversation, so a stop
    /// or a second answer really cancels the one still generating (`P18`).
    pub relay_turns: Arc<relay::RelayTurns>,
    pub accounts: api_auth::Accounts,
    pub accounts_path: Arc<std::path::PathBuf>,
    /// Live `[research]` settings (server.toml defaults overlaid with the
    /// writable store) — the Deep Research settings tab edits these.
    pub research_config: Arc<tokio::sync::RwLock<config::ResearchConfig>>,
    /// Live `[tools.web]` settings — Zone A toggles, same edit path.
    pub tools_web_config: Arc<tokio::sync::RwLock<config::ToolsWebConfig>>,
    /// Search tier per provider id, settable at runtime from any surface.
    pub search_tiers: Arc<tokio::sync::RwLock<std::collections::BTreeMap<String, String>>>,
    /// Live `[agent] skills_enabled` (server.toml default overlaid with the
    /// writable skills store). OFF is not a filter: the skills index never
    /// enters the system prompt and a load is refused with the reason, while
    /// the tool that loads one stays in the list (decided 13-12-2026), so
    /// switching them on works in the turn that follows.
    /// Read at agent-build time, which happens per turn — a toggle from the
    /// settings modal lands on the next turn, no restart.
    pub skills_enabled: Arc<tokio::sync::RwLock<bool>>,
    /// The commit signature's switch (`/api/settings/coauthor`). ON by
    /// default, like the TUI's `/tools coauthor`. Read when a coder job is
    /// launched: OFF means the commits in that job carry no `Co-Authored-By`
    /// trailer at all.
    pub coauthor: Arc<tokio::sync::RwLock<bool>>,
    /// The notices' switch (`/api/settings/notify`): whether any device may be
    /// told that something needs its person, and for what. OFF from the
    /// factory (decision 6.4), read by the push notifier on every notice.
    pub notify: Arc<tokio::sync::RwLock<notify_settings::NotifySettings>>,
    /// The ChatGPT device login currently in flight, if any. In memory on
    /// purpose: the window is fifteen minutes, and a half-finished auth
    /// handshake on disk is a liability with no matching benefit.
    pub chatgpt_login: chatgpt_auth::PendingLoginState,
    /// Where each session's live events go right now. See [`LiveSinks`].
    pub live_sinks: LiveSinks,
    /// The Nexus event mailbox: one JSONL plus the live SSE fan-out. See
    /// [`events`].
    pub events: Arc<events::EventStore>,
    /// What the server knows about its pieces right now. Filled by the
    /// background probe; `/api/capabilities` only ever reads it. See
    /// [`pieces`].
    pub pieces: Arc<pieces::PieceRegistry>,
    /// Sessions whose owner is somewhere else (a TUI today, the headless host
    /// later): announcements, watchers and the orders crossing between them.
    /// See [`remote`].
    pub remote: remote::RemoteSessions,
    /// Browser notices that survive a closed tab: VAPID, subscriptions, the
    /// presence of a visible tab and the sending. See [`push`].
    pub push: push::PushService,
    /// Failed logins per client address. In memory, reset by a restart.
    pub(crate) login_limit: Arc<login_limit::LoginLimiter>,
    /// The server's ear: one Parakeet for every client, or Voxtral with the
    /// server's own key (lote 137, decision b). Read from `BLAZER_AUDIO_*` at
    /// startup — see [`audio`].
    pub audio: Arc<audio::AudioEar>,
}

#[derive(Clone, Debug)]
struct AutonomousRepoContext {
    repo_dir: PathBuf,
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
    #[serde(alias = "tool_name")]
    tool_name: String,
    args: serde_json::Value,
    /// Project context from the calling core (for server-hosted tools like
    /// knowledge_search). Absent on older clients → handler falls back.
    #[serde(default)]
    project: Option<String>,
    /// Session id from the host manifest — session-scoped storage for
    /// server-side web tools (web_cache, research run dirs).
    #[serde(default)]
    session_id: Option<String>,
    /// Deep Research run id — forces the Zone A research behaviors (filter
    /// pass on, fetch-to-file into the run's pages/ with evidence numbering).
    #[serde(default)]
    research_run: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteToolExecuteResponse {
    success: bool,
    output: String,
    #[serde(default)]
    error: Option<String>,
    /// The connector of this server that answered 401, when that is why the
    /// call failed: the login that fixes it happens in the web, so a client has
    /// to be able to say where instead of showing a bare status (lote 119).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sign_in_required: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpOverviewResponse {
    enabled: bool,
    config_path: Option<String>,
    servers: Vec<McpServerView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpActionResponse {
    enabled: bool,
    config_path: Option<String>,
    server: McpServerView,
    message: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpConfigPathResponse {
    config_path: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpConfigUpsertRequest {
    name: String,
    server_type: String,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<std::collections::HashMap<String, String>>,
    url: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    bearer_token_env: Option<String>,
    /// The checkbox «fiarse de su “solo lectura”». Absent is off for a server
    /// the form adds, and keeps what the file already says when it edits one
    /// (decision of 11-12, question 23.4).
    trust_read_only_hints: Option<bool>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpConfigRemoveRequest {
    name: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpServerView {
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
    /// `required` when the server wants a login this machine does not have yet,
    /// `authenticated` when a token is on disk, `not_required` for a local one.
    oauth: String,
}

/// The query a browser comes back with at the end of an MCP login.
#[derive(serde::Deserialize)]
pub(crate) struct McpOAuthCallbackQuery {
    #[serde(default)]
    pub(crate) code: Option<String>,
    #[serde(default)]
    pub(crate) state: Option<String>,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) error_description: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpResourcesResponse {
    enabled: bool,
    resources: Vec<McpResourceView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpResourceView {
    server: String,
    uri: String,
    name: String,
    description: Option<String>,
    mime_type: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpPromptsResponse {
    enabled: bool,
    prompts: Vec<McpPromptView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpPromptView {
    server: String,
    name: String,
    description: Option<String>,
    arguments: Vec<McpPromptArgumentView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpPromptArgumentView {
    name: String,
    description: Option<String>,
    required: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpRegistryResponse {
    entries: Vec<McpRegistryEntryView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpRegistryEntryView {
    name: String,
    description: String,
    homepage: String,
    install_command: Option<String>,
    categories: Vec<String>,
}

#[derive(serde::Deserialize, Default)]
pub(crate) struct McpRegistryQuery {
    query: Option<String>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpFilterQuery {
    server: Option<String>,
}

/// Key of "an autonomous job needs a project". The words live in the web's
/// `i18n.ts` (`serverCoderNoProject`); the sentence beside it is the fallback
/// for a client that does not know the key.
const CODER_NO_PROJECT: &str = "coder_no_project";

/// The launch refusal for an autonomous job that arrived with no project.
///
/// A coder job clones, branches and pushes, so it has to know whose repository
/// it is working on. There is no default: the folder the server was started in
/// is its own, and guessing it would hand somebody else's project a branch it
/// never asked for (107 report §6.4).
fn coder_no_project_refusal(session_id: &str) -> ServerMessage {
    ServerMessage::Error {
        message: "An autonomous job needs a project: none arrived and the session has none."
            .to_string(),
        session_id: session_id.to_string(),
        code: Some(CODER_NO_PROJECT.to_string()),
    }
}

async fn ensure_autonomous_repo_context(
    config: &Config,
    project_root: &std::path::Path,
    session_id: &str,
    task_description: &str,
) -> Result<Option<AutonomousRepoContext>> {
    if !is_git_repo(project_root) {
        return Ok(None);
    }

    let storage_root = PathBuf::from(&config.storage.worktrees_dir);
    // Session dirs only; the assets pile is not this path's concern.
    let _ = ensure_session_workspace(&storage_root, session_id, None).await?;
    let repo_dir = repo_worktree_dir(&storage_root, session_id);

    if is_git_repo(&repo_dir) {
        return Ok(Some(AutonomousRepoContext { repo_dir }));
    }

    if repo_dir.exists() {
        let _ = std::fs::remove_dir_all(&repo_dir);
    }

    let manager = WorktreeManager::new(project_root);
    let base_ref = manager
        .current_branch()?
        .unwrap_or_else(|| "HEAD".to_string());
    let _worktree = manager.create_at_path(session_id, task_description, &base_ref, &repo_dir)?;

    Ok(Some(AutonomousRepoContext { repo_dir }))
}

fn cleanup_autonomous_repo_context(
    config: &Config,
    project_root: Option<&std::path::Path>,
    session_id: &str,
) {
    let Some(project_root) = project_root else {
        return;
    };
    if !is_git_repo(project_root) {
        return;
    }

    let storage_root = PathBuf::from(&config.storage.worktrees_dir);
    let repo_dir = repo_worktree_dir(&storage_root, session_id);
    if !repo_dir.exists() || !is_git_repo(&repo_dir) {
        return;
    }

    let branch = git_branch(&repo_dir).unwrap_or_else(|| format!("blazer/{}", session_id));
    let manager = WorktreeManager::new(project_root);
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
    let _ = run_git(project_root, &["branch", "-D", &branch]);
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

/// One-shot completion on the pair the CALLER names.
///
/// The server is a relay: an auxiliary call (a title, a session's metadata) that
/// names nothing is answered by whatever provider is active here, which is only
/// what some other session touched last. On 03-12 that is how a session whose
/// bar said `gpt-6.2-sol` was titled by the local model.
async fn complete_with_backend(
    state: Arc<AppState>,
    system: String,
    prompt: String,
    max_tokens: u32,
    temperature: f32,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<String> {
    let handle = state
        .backend
        .provider_handle_for_request(provider, model)
        .await?;
    complete_with_handle(handle, system, prompt, max_tokens, temperature).await
}

pub(crate) async fn complete_with_handle(
    handle: backend::BackendProviderHandle,
    system: String,
    prompt: String,
    max_tokens: u32,
    temperature: f32,
) -> Result<String> {
    complete_with_handle_in_slot(handle, None, system, prompt, max_tokens, temperature).await
}

/// The same one-shot helper, with the provider's slot scheduler when the
/// caller has one.
///
/// Loose work still says so (`slot_call_kind` below) and still goes nowhere
/// when the provider reserved no slots; with slots it goes to the aux one, so a
/// title never lands on a conversation's KV cache.
pub(crate) async fn complete_with_handle_in_slot(
    handle: backend::BackendProviderHandle,
    scheduler: Option<std::sync::Arc<blazer_server::slots::SlotScheduler>>,
    system: String,
    prompt: String,
    max_tokens: u32,
    temperature: f32,
) -> Result<String> {
    let mut config = handle.config.to_provider_config_for(&handle.id);
    // Explicit per-call cap (title/summary) — a declared value.
    config.max_tokens = Some(max_tokens);
    config.temperature = Some(temperature);
    let plain: Arc<dyn blazer_common::llm::LlmProvider> = create_provider(config);
    let provider = match scheduler {
        Some(scheduler) => slots::pinned_provider(
            Arc::clone(&plain),
            scheduler,
            &handle.config.base_url,
            handle.config.resolved_api_key(),
        )
        .map(|pinned| pinned as Arc<dyn blazer_common::llm::LlmProvider>)
        .unwrap_or(plain),
        None => plain,
    };
    let mut rx = provider.stream_completion(
        ChatInput {
            system,
            messages: vec![LlmChatMessage::text("user", prompt)],
            // LOOSE WORK. A title, a recap, the web filter: never resumed, so
            // it must not take a conversation's llama-server slot. With an aux
            // slot configured it goes there; with none, the scheduler leaves it
            // unpinned and llama.cpp chooses, as before.
            slot_call_kind: blazer_common::llm::CallKind::Aux,
            // These are one-shot helpers with small caps, and reasoning here is
            // pure loss: there is no next turn to replay it into (the Reasoning
            // event below is already discarded), and a thinking model spends the
            // cap before it ever answers. On 2026-08-22 the research reviewer
            // returned 256 tokens of `<think>` and not one word of critique —
            // which was then injected into the conversation as its feedback.
            //
            // "none" is capability-guarded downstream: templates without the
            // toggle are left exactly as they were.
            reasoning_effort: Some("none".to_string()),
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
            // Text protocol here — title generation never requests native tool calls.
            StreamEvent::ToolCalls(_) | StreamEvent::ToolCallDelta { .. } => {}
            // One-shot helper: no next turn to replay reasoning into, and no
            // surface here waiting for subscription windows. The cache split
            // is priced with the main turn.
            StreamEvent::Reasoning(_)
            | StreamEvent::Usage(_)
            | StreamEvent::CacheUsage { .. }
            | StreamEvent::CacheDiagnostics(_) => {}
        }
    }

    // A model that ignores the toggle still thinks out loud, and inline
    // reasoning is not an answer. Strip it rather than hand a caller
    // somebody's private deliberation as their result.
    Ok(blazer_core::agent::strip_thinking_blocks(&content)
        .trim()
        .to_string())
}

/// OpenCode's title-generation system prompt. The Gemma title model was
/// fine-tuned against this; the "same language as the user message" rule is
/// what makes it title Spanish input correctly.
const OPENCODE_TITLE_PROMPT: &str = "You are a title generator. You output ONLY a thread title. Nothing else.\n\n<task>\nGenerate a brief title that would help the user find this conversation later.\n\nFollow all rules in <rules>\nUse the <examples> so you know what a good title looks like.\nYour output must be:\n- A single line\n- ≤50 characters\n- No explanations\n</task>\n\n<rules>\n- you MUST use the same language as the user message you are summarizing\n- Title must be grammatically correct and read naturally - no word salad\n- Never include tool names in the title (e.g. \"read tool\", \"bash tool\", \"edit tool\")\n- Focus on the main topic or question the user needs to retrieve\n- Vary your phrasing - avoid repetitive patterns like always starting with \"Analyzing\"\n- When a file is mentioned, focus on WHAT the user wants to do WITH the file, not just that they shared it\n- Keep exact: technical terms, numbers, filenames, HTTP codes\n- Remove: the, this, my, a, an\n- Never assume tech stack\n- Never use tools\n- NEVER respond to questions, just generate a title for the conversation\n- The title should NEVER include \"summarizing\" or \"generating\" when generating a title\n- DO NOT SAY YOU CANNOT GENERATE A TITLE OR COMPLAIN ABOUT THE INPUT\n- Always output something meaningful, even if the input is minimal.\n- If the user message is short or conversational (e.g. \"hello\", \"lol\", \"what's up\", \"hey\"): create a title that reflects the user's tone or intent (such as Greeting, Quick check-in, Light chat, Intro message, etc.)\n</rules>\n\n<examples>\n\"debug 500 errors in production\" -> Debugging production 500 errors\n\"refactor user service\" -> Refactoring user service\n\"why is app.js failing\" -> app.js failure investigation\n\"implement rate limiting\" -> Rate limiting implementation\n\"how do I connect postgres to my API\" -> Postgres API connection\n</examples>";

/// Did a person write this turn, or did the runtime write it into the session?
///
/// Injections — reviewer critiques, search plans, subagent reports, stop
/// notices — are stored with the user role because that is the slot a turn
/// arrives in, not because the user said them. Titling reads "the last user
/// message", so on 2026-08-23 a Spanish question about connectors was named
/// "Coverage evaluation for Moles Mega Fit connector": the last thing in the
/// user slot was the research reviewer, writing in English about coverage.
fn is_human_turn(message: &blazer_common::ChatMessage) -> bool {
    matches!(message.role, blazer_common::MessageRole::User)
        && is_human_turn_for_entry(message.kind.as_deref(), &message.content)
}

/// The authorship half of [`is_human_turn`], apart from the role check.
///
/// The kind decides. The `[Injected]` prefix is only consulted when there is
/// no kind at all, which means one thing: a session written before the kind
/// existed. Every such session on disk still has runtime turns marked only by
/// that prefix, and titling runs over them, so dropping the fallback would
/// re-open the bug for the whole existing archive. It is compatibility, not
/// the mechanism — new sessions never reach it.
fn is_human_turn_for_entry(kind: Option<&str>, content: &str) -> bool {
    match kind {
        Some(kind) => kind != blazer_core::INJECTED_KIND,
        None => !content.trim_start().starts_with("[Injected]"),
    }
}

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

/// What answered a title request, so the caller can tell whether it got the
/// model it asked for or a substitute.
pub(crate) struct GeneratedTitle {
    pub(crate) title: String,
    pub(crate) provider_id: String,
    pub(crate) model: Option<String>,
}

// =============================================================================
// POST /api/sessions/:id/recap — the `/recap` card of the web chat
// =============================================================================

/// Why a recap came out empty. It is a thing the chat says in the person's
/// language, not an error of the server's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecapSkip {
    /// One message is not a story: a recap of it is the message again.
    TooShort,
}

impl RecapSkip {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::TooShort => "too_short",
        }
    }
}

/// What `POST /api/sessions/{id}/recap` answers: the card's two lines, or the
/// key that says why there is no card.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecapReply {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RecapReply {
    fn skipped(reason: &str) -> Self {
        Self {
            summary: None,
            next_action: None,
            reason: Some(reason.to_string()),
        }
    }
}

/// The prompt a recap asks for, or why there is nothing to ask. The pieces are
/// the core's (`blazer_core::recap`), shared with the TUI's card, so both
/// surfaces recap the same text and cut it at the same budget.
pub(crate) fn recap_prompt_for(
    messages: &[blazer_common::ChatMessage],
    budget: usize,
) -> Result<String, RecapSkip> {
    let visible = blazer_core::recap::recap_visible_messages(messages);
    if visible.len() < blazer_core::recap::RECAP_MIN_VISIBLE {
        return Err(RecapSkip::TooShort);
    }
    Ok(blazer_core::recap::recap_prompt(&visible, None, budget))
}

/// `POST /api/sessions/:id/recap` — one side call to the "loose work" route
/// (the title's, which is where recaps belong: `[workloads]` names titles,
/// recaps and the web filter), and the two lines of the card. Nothing is
/// written to the session: the card is a note, not a turn.
pub(crate) async fn session_recap_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> impl IntoResponse {
    if !blazer_core::is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    let dir = sessions_dir(&state.config);
    let Some((_session, messages)) = load_protocol_session_with_index_workspace(&dir, &id)
        .ok()
        .flatten()
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "session not found" })),
        )
            .into_response();
    };
    // A dedicated loose-work route can afford the whole transcript; without one
    // the recap rides the person's own model, so it gets a few cents' worth.
    let dedicated = state.backend.has_title_provider().await;
    let budget = if dedicated {
        blazer_core::recap::RECAP_TRANSCRIPT_BUDGET
    } else {
        blazer_core::recap::RECAP_BUDGET_ON_ACTIVE
    };
    let prompt = match recap_prompt_for(&messages, budget) {
        Ok(prompt) => prompt,
        Err(skip) => {
            return (StatusCode::OK, Json(RecapReply::skipped(skip.reason()))).into_response()
        }
    };
    let handle = match state.backend.title_provider_handle().await {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, session = %id, "no route to write a recap");
            return (StatusCode::OK, Json(RecapReply::skipped("no_model"))).into_response();
        }
    };
    let scheduler = state
        .backend
        .slot_scheduler(&handle.id, &handle.config)
        .await;
    let raw = match complete_with_handle_in_slot(
        handle,
        scheduler,
        blazer_core::recap::RECAP_SYSTEM.to_string(),
        prompt,
        blazer_core::recap::RECAP_MAX_TOKENS,
        0.3,
    )
    .await
    {
        Ok(raw) => raw,
        Err(error) => {
            warn!(%error, session = %id, "the recap call failed");
            return (StatusCode::OK, Json(RecapReply::skipped("model_failed"))).into_response();
        }
    };
    let (summary, next_action) = blazer_core::recap::parse_recap_response(&raw);
    if summary.trim().is_empty() {
        return (StatusCode::OK, Json(RecapReply::skipped("model_failed"))).into_response();
    }
    (
        StatusCode::OK,
        Json(RecapReply {
            summary: Some(summary),
            next_action,
            reason: None,
        }),
    )
        .into_response()
}

// =============================================================================
// POST /api/sessions/:id/btw — the margin of the web chat
// =============================================================================

/// One turn of the margin, as the panel has it on screen. The panel keeps its
/// own little transcript and sends it back whole: the server writes nothing, so
/// the only state a margin has lives in the tab.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub(crate) struct BtwTurn {
    pub role: String,
    pub content: String,
}

/// What `POST /api/sessions/{id}/btw` receives.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct BtwRequest {
    /// The question being asked now.
    pub question: String,
    /// The margin's earlier turns, oldest first. Empty on the first question.
    #[serde(default)]
    pub turns: Vec<BtwTurn>,
    /// The language of the conversation, for the hidden instruction.
    #[serde(default)]
    pub lang: Option<String>,
}

/// What it answers: the margin's reply, or the key that says why there is none.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BtwReply {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl BtwReply {
    fn skipped(reason: &str) -> Self {
        Self {
            answer: None,
            reason: Some(reason.to_string()),
        }
    }
}

/// What a margin may do: everything that looks, and nothing that changes.
///
/// The host manifest is two answers at once — the tools the model is offered
/// (`prompt_tools_from_host_manifest_for`) and the tools the executor lets it
/// run (`ToolType::is_read_only`'s list is the same classification the
/// permission modes use for «this only reads»). Filtering the session's own
/// manifest keeps one list for the three surfaces: the TUI's margin works the
/// same way, and the web's is not a second idea of what a read is
/// (decision 150, lote 221).
pub(crate) fn margin_read_only_manifest(mut manifest: serde_json::Value) -> serde_json::Value {
    let Some(available) = manifest
        .get_mut("tools")
        .and_then(|tools| tools.get_mut("available"))
        .and_then(|available| available.as_array_mut())
    else {
        return manifest;
    };
    available.retain(|entry| {
        entry
            .get("id")
            .and_then(|id| id.as_str())
            .and_then(ToolType::from_name)
            // `ask_user` reads as a read-only tool and is not one here: the
            // margin's panel has no way to put a question on screen, so the
            // call would wait for an answer nobody can give. The question the
            // person wants answered is the one they already typed.
            .is_some_and(|tool| tool.is_read_only() && tool != ToolType::AskUser)
    });
    manifest
}

/// How many characters of the conversation a margin inherits, at most.
///
/// A margin has to know what the conversation was about; it does not have to
/// replay an afternoon of tool output into a context that answers one question.
/// The newest messages are the ones that matter, so the cut is made from the
/// end.
pub(crate) const BTW_TRANSCRIPT_BUDGET: usize = 48_000;

/// The conversation a margin inherits, as wire messages: the visible ones
/// (never an injected notice or a compaction marker), newest kept, oldest
/// dropped when the budget runs out.
///
/// A pure function so the cut and the order are pinned by a test: getting the
/// order wrong turns a question about the end of the conversation into an
/// answer about its beginning.
pub(crate) fn btw_inherited_messages(
    messages: &[blazer_common::ChatMessage],
    budget: usize,
) -> Vec<blazer_common::llm::ChatMessage> {
    use blazer_common::llm::ChatMessage as WireMessage;

    let visible = blazer_core::recap::recap_visible_messages(messages);
    let mut kept: Vec<&blazer_common::ChatMessage> = Vec::new();
    let mut used = 0usize;
    for message in visible.into_iter().rev() {
        let size = message.content.chars().count();
        if !kept.is_empty() && used + size > budget {
            break;
        }
        used += size;
        kept.push(message);
    }
    kept.reverse();
    kept.into_iter()
        .map(|message| {
            let role = match message.role {
                blazer_common::MessageRole::User => "user",
                _ => "assistant",
            };
            WireMessage::text(role, message.content.trim())
        })
        .collect()
}

/// The margin's system prompt: who answers, and the instruction that says what
/// an inherited history is. The text lives in the core so the TUI's margin and
/// this one cannot drift.
pub(crate) fn btw_system_prompt(lang: &str) -> String {
    format!(
        "You are Blazer, the assistant of the conversation this margin was taken from.\n\n{}",
        blazer_core::btw::btw_policy(lang)
    )
}

/// One frame of the margin's stream, as SSE: `{"token": "…"}` while the model
/// writes, then `{"answer": "…"}` or `{"reason": "…"}`. The panel words the
/// reasons itself, so the server only names the key.
type MarginFrame = Result<axum::response::sse::Event, std::convert::Infallible>;

fn margin_event(payload: &serde_json::Value) -> axum::response::sse::Event {
    axum::response::sse::Event::default().data(payload.to_string())
}

/// A margin that never starts (or one that only has a reason to give) still
/// answers with the same stream: one frame, then the end.
fn margin_one_frame(reply: BtwReply) -> axum::response::Response {
    let payload = serde_json::to_value(reply).unwrap_or_default();
    let frame: MarginFrame = Ok(margin_event(&payload));
    axum::response::sse::Sse::new(futures::stream::iter(vec![frame])).into_response()
}

fn margin_frames(
    receiver: mpsc::Receiver<MarginFrame>,
) -> impl futures::Stream<Item = MarginFrame> + Send + 'static {
    futures::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|frame| (frame, receiver))
    })
}

/// How many model calls one margin gets. A margin is a question asked off to
/// the side, not a job: enough rounds to read what it needs, and no more.
const MARGIN_STEPS: usize = 8;

/// Everything one margin needs, gathered before the turn is spawned: the
/// request goes out of scope the moment the stream starts.
struct MarginTurn {
    /// The conversation the margin was taken from. Its id is the slot its model
    /// call rides in, and the session the manifest describes.
    parent_id: String,
    messages: Vec<blazer_common::ChatMessage>,
    turns: Vec<BtwTurn>,
    question: String,
    lang: String,
    /// The project the parent belongs to, for its memory.
    project: Option<String>,
    provider: Arc<dyn blazer_common::llm::LlmProvider>,
    context_tokens: usize,
    output_reserve: usize,
    tool_mode: blazer_common::llm::ToolMode,
}

/// `POST /api/sessions/:id/btw` — the web chat's margin.
///
/// A copy of the conversation, answered from it and written nowhere: the server
/// lays the visible transcript in a session of its own, under the system's temp
/// directory and never under `sessions/`, and runs one turn there with the
/// tools that only look — the shape the TUI's margin has had since the start
/// (decision 150, lote 221). The tools are the session's own manifest with
/// everything that changes something taken out, which is the same list the
/// executor enforces, so a margin cannot write: not a file, not the memory, not
/// a setting.
///
/// The answer streams: `token` frames while the model writes, then one `answer`
/// with the finished text or one `reason` when there is none. Closing the panel
/// is the whole of "discard": the turn is cancelled with the request and the
/// folder goes with it.
pub(crate) async fn session_btw_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(request): Json<BtwRequest>,
) -> axum::response::Response {
    if !blazer_core::is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    if request.question.trim().is_empty() {
        return margin_one_frame(BtwReply::skipped("empty"));
    }
    let dir = sessions_dir(&state.config);
    let Some((_session, messages)) = load_protocol_session_with_index_workspace(&dir, &id)
        .ok()
        .flatten()
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "session not found" })),
        )
            .into_response();
    };

    // The model the conversation is on: a margin answers with the same one, so
    // an API provider's prompt cache is reused and a local model's slot is the
    // conversation's own.
    let pair = blazer_core::load_session_index_in_dir(&dir)
        .unwrap_or_default()
        .into_iter()
        .find(|entry| entry.id == id);
    let (provider_id, model, project) = match &pair {
        Some(entry) => (
            entry.provider_id.clone(),
            entry.model.clone(),
            entry.project_dir.clone(),
        ),
        None => (None, None, None),
    };
    let handle = match state
        .backend
        .provider_handle_for_request(provider_id.as_deref(), model.as_deref())
        .await
    {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, session = %id, "no route to answer a margin");
            return margin_one_frame(BtwReply::skipped("no_model"));
        }
    };
    let scheduler = state
        .backend
        .slot_scheduler(&handle.id, &handle.config)
        .await;

    let mut config = handle.config.to_provider_config_for(&handle.id);
    // An answer, not a card: room for one, and no reasoning to replay into a
    // next turn that does not exist.
    config.max_tokens = Some(4_096);
    config.temperature = Some(0.4);
    let plain: Arc<dyn blazer_common::llm::LlmProvider> = create_provider(config);
    let provider = match scheduler {
        Some(scheduler) => slots::pinned_provider(
            Arc::clone(&plain),
            scheduler,
            &handle.config.base_url,
            handle.config.resolved_api_key(),
        )
        .map(|pinned| pinned as Arc<dyn blazer_common::llm::LlmProvider>)
        .unwrap_or(plain),
        None => plain,
    };

    let turn = MarginTurn {
        parent_id: id.clone(),
        messages,
        turns: request.turns,
        question: request.question.trim().to_string(),
        lang: request.lang.unwrap_or_else(|| "es".to_string()),
        project,
        provider,
        // The margin's own budget: the same window the bar would paint for this
        // pair, through the same chain.
        context_tokens: handle.config.context_window_tokens_for_active_model(&handle.id),
        output_reserve: handle
            .config
            .max_output_tokens_for_active_model()
            .unwrap_or(blazer_common::llm::DEFAULT_MAX_OUTPUT_TOKENS) as usize,
        tool_mode: handle.config.tool_mode_for_active_model(),
    };

    let (tx, rx) = mpsc::channel::<MarginFrame>(64);
    let state_for_turn = Arc::clone(&state);
    tokio::spawn(async move {
        run_margin_turn(state_for_turn, turn, tx).await;
    });

    axum::response::sse::Sse::new(margin_frames(rx))
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

/// Run the margin's one turn and say how it ended, in frames.
///
/// The folder under the temp directory is the margin and nothing else: it is
/// written before the turn (the copy IS the conversation), read by the agent
/// while it runs, and removed here whatever happened.
async fn run_margin_turn(state: Arc<AppState>, turn: MarginTurn, tx: mpsc::Sender<MarginFrame>) {
    let root = std::env::temp_dir().join(format!("blazer-btw-{}", uuid::Uuid::new_v4()));
    let cancel = CancellationToken::new();
    let outcome = margin_turn_in(&state, &turn, &root, cancel.clone(), &tx).await;
    let _ = std::fs::remove_dir_all(&root);
    let reply = match outcome {
        Ok(answer) if !answer.is_empty() => BtwReply {
            answer: Some(answer),
            reason: None,
        },
        Ok(_) => BtwReply::skipped("model_failed"),
        Err(error) => {
            warn!(%error, session = %turn.parent_id, "the margin's turn failed");
            BtwReply::skipped("model_failed")
        }
    };
    let payload = serde_json::to_value(reply).unwrap_or_default();
    let _ = tx.send(Ok(margin_event(&payload))).await;
}

/// The turn itself: the copy, the read-only manifest, the agent, and the pump
/// that turns its chunks into frames.
async fn margin_turn_in(
    state: &Arc<AppState>,
    turn: &MarginTurn,
    root: &std::path::Path,
    cancel: CancellationToken,
    tx: &mpsc::Sender<MarginFrame>,
) -> anyhow::Result<String> {
    std::fs::create_dir_all(root)?;
    // The inherited conversation, laid down in the copy. The agent appends the
    // question and its own answer as it goes; the real transcript is in
    // `sessions/` and nothing here touches it.
    {
        let mut store = open_session_store_for_turn(root, &turn.parent_id, None)?;
        store.append_ephemeral_metadata(true)?;
        for message in btw_inherited_messages(&turn.messages, BTW_TRANSCRIPT_BUDGET) {
            append_margin_message(&mut store, &message.role, &message.content)?;
        }
        for earlier in &turn.turns {
            if earlier.content.trim().is_empty() {
                continue;
            }
            let role = if earlier.role == "assistant" {
                "assistant"
            } else {
                "user"
            };
            append_margin_message(&mut store, role, earlier.content.trim())?;
        }
    }

    // What this margin may do: the session's own tool list, read-only half.
    let routes = state.backend.route_handles().await?;
    let manifest = build_host_capabilities_manifest(
        &state.config,
        &routes,
        ClientSurface::Web,
        PromptWorkload::Chat,
        Some(&turn.parent_id),
        turn.project.as_deref(),
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
    );
    let manifest = margin_read_only_manifest(manifest);
    let manifest_str = serde_json::to_string_pretty(&manifest)?;
    let search_keys = state.backend.resolve_search_keys(
        &state.config.tools,
        &*state.search_tiers.read().await,
    );

    let (event_tx, mut event_rx) = mpsc::channel::<AgentMessage>(64);
    let mut agent = AgentBuilder::new()
        .main_provider(Arc::clone(&turn.provider))
        .context_window_tokens(turn.context_tokens)
        .output_reserve_tokens(turn.output_reserve)
        // The copy's folder, with the parent's id: the transcript it writes is
        // this margin's own, and the model call still rides in the slot the
        // conversation holds.
        .session_store_dir(root.to_path_buf())
        .session_id(turn.parent_id.clone())
        .host_capabilities_manifest(manifest_str)
        .system_prompt(btw_system_prompt(&turn.lang))
        .permission_mode(PermissionMode::Default)
        // Everything offered already only reads; nothing here can ask a person
        // who is looking at a panel with no question in it.
        .with_auto_approve_read_only(true)
        .tool_mode(turn.tool_mode.clone())
        .max_iterations(MARGIN_STEPS)
        .cancel_token(cancel.clone())
        .search_keys(search_keys)
        .build(event_tx)?;

    let question = turn.question.clone();
    let running = tokio::spawn(async move {
        agent
            .run_with_images_with_display(
                question.clone(),
                question,
                Vec::new(),
                blazer_core::agent::AttachmentRecord::WriteHere,
            )
            .await
    });

    let mut answer = String::new();
    while let Some(message) = event_rx.recv().await {
        if let AgentMessage::ResponseChunk(chunk) = message {
            answer.push_str(&chunk);
            let frame = Ok(margin_event(&serde_json::json!({ "token": chunk })));
            if tx.send(frame).await.is_err() {
                // The tab closed: stop asking the model for words nobody reads.
                cancel.cancel();
                break;
            }
        }
    }
    match running.await {
        Ok(Ok(())) => Ok(blazer_core::agent::strip_thinking_blocks(&answer)
            .trim()
            .to_string()),
        Ok(Err(error)) => Err(error),
        Err(error) => Err(anyhow::anyhow!("the margin's task ended badly: {error}")),
    }
}

/// One message of the inherited conversation, as the transcript holds it.
fn append_margin_message(
    store: &mut SessionStore,
    role: &str,
    content: &str,
) -> anyhow::Result<()> {
    let entry = if role == "assistant" {
        blazer_core::SessionEntry::Assistant {
            content: content.to_string(),
            thinking: None,
            ts: blazer_core::session::now_ts(),
            input_tokens: None,
            output_tokens: None,
            model: None,
            provider: None,
            kind: None,
        }
    } else {
        blazer_core::SessionEntry::User {
            content: content.to_string(),
            ts: blazer_core::session::now_ts(),
            kind: None,
        }
    };
    store.append(&entry)
}

/// Generate a session title for `user_message` using the dedicated title
/// provider (OpenCode prompt + guard) — or, when the caller names a model,
/// whatever provider serves it. Returns `None` when no title provider is
/// configured or the result doesn't look like a title — callers then fall back
/// to the qwen `<META>` flow. The title provider is a separate, configurable
/// endpoint, so this call runs in parallel with the main agent turn.
pub(crate) async fn generate_title(
    state: Arc<AppState>,
    user_message: &str,
    requested_provider: Option<&str>,
    requested_model: Option<&str>,
) -> Option<GeneratedTitle> {
    let names_a_pair = requested_provider.is_some() || requested_model.is_some();
    let handle = if names_a_pair {
        match state
            .backend
            .provider_handle_for_request(requested_provider, requested_model)
            .await
        {
            Ok(handle) => handle,
            // A title must not cost the caller; falling back to the configured
            // title route is allowed here, and the response says what was used.
            Err(error) => {
                tracing::warn!(target: "blazer::backend", %error, "requested title pair unavailable, using the configured title route");
                state.backend.title_provider_handle().await.ok()?
            }
        }
    } else {
        if !state.backend.has_title_provider().await {
            return None;
        }
        state.backend.title_provider_handle().await.ok()?
    };
    let provider_id = handle.id.clone();
    let model = handle.config.model_name.clone();
    let scheduler = state
        .backend
        .slot_scheduler(&handle.id, &handle.config)
        .await;
    let raw = complete_with_handle_in_slot(
        handle,
        scheduler,
        OPENCODE_TITLE_PROMPT.to_string(),
        truncate_inline(user_message, 500),
        32,
        0.2,
    )
    .await
    .ok()?;
    let candidate = raw.lines().next().unwrap_or("").trim().to_string();
    if looks_like_title(&candidate) {
        sanitize_session_title(&candidate).map(|title| GeneratedTitle {
            title,
            provider_id,
            model,
        })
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
    let Some((session, messages)) = load_protocol_session_with_index_workspace(&dir, &session_id)?
    else {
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
        .find(|message| is_human_turn(message))
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty());
    // Use the LAST assistant message for the preview (most recent context).
    let last_assistant = messages
        .iter()
        .rev()
        .find(|message| matches!(message.role, blazer_common::MessageRole::Assistant))
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty());
    // Use the FIRST substantial user message, not the last: the last one is
    // how "Quick check in" titled a whole IRS2092 session whose last words
    // were "." (2026-10-21). One-word nudges and steer wrappers are not
    // titles either way; fall back to the plain first message when the
    // session never had anything substantial.
    let last_user = messages
        .iter()
        .filter(|message| is_human_turn(message))
        .map(|message| message.content.trim())
        .filter(|content| !content.is_empty())
        .find(|content| {
            content.len() >= 12 && !content.starts_with("[User has steered") && *content != "."
        })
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

    // The pair this session runs on — its own record, recovered from the
    // transcript when an old one never wrote it (see
    // `blazer_core::session::session_model_pair_from_entries`). Never the
    // server's active provider: that is only the last one anyone used.
    let pair = blazer_core::load_session_model_pair_in_dir(&dir, &session_id);

    // Preferred path: the dedicated title route (separate, parallel endpoint).
    let mut title = generate_title(
        state.clone(),
        representative_user,
        pair.provider_id.as_deref(),
        pair.model.as_deref(),
    )
    .await
    .map(|generated| generated.title);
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
        let raw = complete_with_backend(
            state.clone(),
            system,
            prompt,
            512,
            0.2,
            pair.provider_id.as_deref(),
            pair.model.as_deref(),
        )
        .await?;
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

/// The CORS policy for the API, built from `[server] cors_allowed_origins`.
///
/// `None` means no CORS layer at all, which is the default: the web UI is
/// served from this same origin in production, so a browser never needs the
/// headers, and `Access-Control-Allow-Origin: *` handed every page on the
/// internet the right to read the API with the visitor's token. The list is for
/// the Vite dev server (`web/`), which really does live on another origin. Only
/// the origins are restricted; methods and headers stay open for the origins
/// that made it through, which is what an API client needs.
fn cors_layer(allowed_origins: &[String]) -> Option<CorsLayer> {
    if allowed_origins.is_empty() {
        return None;
    }
    let origins: Vec<HeaderValue> = allowed_origins
        .iter()
        .filter_map(|origin| match origin.trim().parse::<HeaderValue>() {
            Ok(value) => Some(value),
            Err(_) => {
                warn!(
                    origin,
                    "ignoring unparseable [server] cors_allowed_origins entry"
                );
                None
            }
        })
        .collect();
    if origins.is_empty() {
        return None;
    }
    Some(
        CorsLayer::new()
            .allow_origin(origins)
            .allow_methods(Any)
            .allow_headers(Any),
    )
}

/// The routes that stand in front of the account check: a browser reaches them
/// carrying no bearer token of its own, so the layer that guards the rest of
/// the API cannot be what guards these.
///
/// - the health check, for whatever watches this server;
/// - the auth bootstrap, because the web needs to know which screen to show
///   before anybody is signed in;
/// - the two WebSocket handshakes, which carry their token in the query;
/// - and the way back from an authorization server, which is a navigation
///   across origins and carries nothing at all (lote 119).
///
/// Kept as a function of its own so a test can send a request through it
/// without building the server.
fn browser_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/health", get(health_handler))
        // Auth bootstrap — always reachable (outside the protected layer): the web
        // needs status to know which screen to show, and setup/login to get in.
        .route("/api/auth/status", get(auth_status_handler))
        .route("/api/auth/setup", post(auth_setup_handler))
        .route("/api/auth/login", post(auth_login_handler))
        .route("/ws/chat", get(ws_chat_handler))
        // Remote control: the owner's link and one browser per session. Both
        // authenticate on the handshake's token, exactly like /ws/chat.
        .route(
            blazer_common::remote_session::REMOTE_OWNER_PATH,
            get(remote::ws_remote_owner_handler),
        )
        .route(
            "/ws/remote/watch/{session_id}",
            get(remote::ws_remote_watch_handler),
        )
        // A connector's login ends here. The browser arrives from somebody
        // else's server following a redirect: no Authorization header, and a
        // token in the query would be one in a log and in the browser's
        // history. What guards it is what the flow is built on — the `state`,
        // minted here, single use, fifteen minutes, and the PKCE verifier that
        // never leaves this process — which is also why the account check in
        // front of every other route cannot be what guards this one (lote 119).
        .route("/api/mcp/oauth/callback", get(mcp_oauth_callback_handler))
}

/// The web, for a request no API route claimed: what the browser gets.
///
/// Three answers, and the order matters:
///
/// - A path under `/api`, `/v1` or `/ws` is the API's, and nobody serving it is
///   a 404 in JSON. A caller parsing JSON must never be handed a page.
/// - A file that exists in the build is served as it is, with its type: the
///   hashed chunks, the favicon, the service worker, pyodide.
/// - A path that names no file but is a view (`/chat/<id>`, `/ajustes/<sección>`,
///   `/coder/<id>`, `/`) is the app's page, with **200** — the client router
///   reads the address and a shared link opens what it names. The old
///   `not_found_service` answered the same page with a 404, and that is what
///   made a deep link look broken in the deployment.
///
/// A path that names a file that is not there stays a 404: a dead chunk has to
/// fail as a dead chunk, which is what the tab reloads on.
fn web_routes(web_dir: PathBuf) -> Router {
    Router::new().fallback(move |request: Request| {
        let web_dir = web_dir.clone();
        async move { web_answer(&web_dir, request).await }
    })
}

async fn web_answer(web_dir: &std::path::Path, request: Request) -> Response {
    let path = request.uri().path().to_owned();

    if is_api_path(&path) {
        return api_not_found();
    }

    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
            "Method not allowed",
        )
            .into_response();
    }

    // A file that is there is answered by the file server, type and all.
    let mut files = ServeDir::new(web_dir);
    if let Ok(response) = files.try_call(request).await {
        if response.status() != StatusCode::NOT_FOUND {
            return response.map(Body::new);
        }
    }

    if !is_view_path(&path) {
        return not_found();
    }

    match tokio::fs::read(web_dir.join("index.html")).await {
        Ok(page) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            // A redeploy renames every chunk, so the page has to be asked about
            // again: a cached one points at files that no longer exist.
            .header(header::CACHE_CONTROL, "no-cache")
            .body(if method == Method::HEAD {
                Body::empty()
            } else {
                Body::from(page)
            })
            .expect("a page response is well formed"),
        Err(error) => {
            // No build beside the binary: the API is still a server, and a page
            // that is not there is a 404.
            warn!(
                "web: no page to answer {path} with, in {}: {error}",
                web_dir.display()
            );
            not_found()
        }
    }
}

/// The paths the API owns. Not "a path with a dot": a conversation id can hold
/// anything a browser can put in an address.
fn is_api_path(path: &str) -> bool {
    ["/api", "/v1", "/ws"].iter().any(|prefix| {
        path == *prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// A path that names a view instead of a file.
///
/// The build's own folder is files and nothing else, and a last segment with a
/// dot is a file (`favicon.ico`, `app.css`, `x.js`): those get a 404 when they
/// are missing instead of the page.
fn is_view_path(path: &str) -> bool {
    if path.starts_with("/_app/") {
        return false;
    }
    path.rsplit('/')
        .next()
        .is_some_and(|last| !last.contains('.'))
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "Not found",
    )
        .into_response()
}

fn api_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": "not found" })),
    )
        .into_response()
}

#[tokio::main]
async fn main() -> Result<()> {
    // The filter used to be this literal string, which meant two things nobody
    // intended: `RUST_LOG` was ignored outright (the deployment sets
    // `RUST_LOG=blazer_server=info,tower_http=warn` and it never applied), and
    // `blazer_core` — the whole agent, tools and skills engine — logged NOTHING
    // in production at any level. That is why the post-turn skill reflection
    // could stop producing notices and stay broken: even its own timeout
    // warning had nowhere to go. Honour RUST_LOG, and keep blazer_core in the
    // fallback so a default deployment can still see agent-level warnings.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new("blazer_server=debug,blazer_core=info,tower_http=debug")
    });
    tracing_subscriber::fmt().with_env_filter(filter).init();

    // The spending ledger is ON by default: this server is the one book every
    // surface's spend ends up in, and a server that silently keeps none is how
    // the TUI's calls went unrecorded for months. `BLAZER_LEDGER_DIR` says
    // where; `BLAZER_LEDGER=off` turns it off (a container whose disk does not
    // survive a redeploy, or a machine that must not write).
    match blazer_common::ledger::server_dir() {
        Some(dir) if blazer_common::ledger::ledger_enabled() => {
            info!("Spending ledger: {}", dir.display());
            blazer_common::ledger::activate(dir);
        }
        Some(_) => info!("Spending ledger: off (BLAZER_LEDGER=off)"),
        None => tracing::warn!("Spending ledger: no home directory, not writing"),
    }

    // Internal server-to-server token: generated once at startup and exported
    // into our own process env so the agents we spawn inherit it. Tools that call
    // back into /api/tools/execute (artifact runner, workspace_manage, …) send it
    // as the bearer to pass auth on that endpoint only. Generated
    // here (not read from deploy env) so it rotates per process and is never on disk.
    if std::env::var("BLAZER_INTERNAL_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty())
        .is_none()
    {
        use rand::RngCore;
        let mut bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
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
            "Starting Blazer Server"
        );
    }
    // There is always a manager, even with nothing configured: agents keep the
    // one they were built with, and a server added later must reach them too.
    let mcp_servers = match mcp_config::McpConfig::load_default() {
        Ok(config) => config.map(|config| config.mcp_servers).unwrap_or_default(),
        Err(error) => {
            warn!("Ignoring MCP config: {}", error);
            Default::default()
        }
    };
    info!("Loading MCP config with {} servers", mcp_servers.len());
    // Lote 49b: a `connectors.json` from before the MCP switch has no `mcp`
    // map, and the servers in `mcp.json` were working until this upgrade. They
    // stay on; one added later is born off. It runs with an empty set too, so a
    // fresh server is marked as migrated and switches nothing on.
    if let Some(path) = blazer_common::connectors::ConnectorsConfig::home_path() {
        let names: Vec<String> = mcp_servers.keys().cloned().collect();
        let _ = blazer_common::connectors::ConnectorsConfig::load_migrating_mcp_switches(
            &path, &names,
        );
    }
    let mgr = Arc::new(blazer_mcp::McpConnectionManager::new(mcp_servers));
    let mgr_c = Arc::clone(&mgr);
    tokio::spawn(async move {
        if let Err(e) = mgr_c.connect_all().await {
            warn!("MCP servers initial connection failed: {}", e);
        }
    });
    let mcp_manager = Some(mgr);

    tokio::spawn(async {
        let _ = blazer_common::models_dev::refresh_cache_if_stale().await;
    });

    // Live model lists are kept in memory only, so after every restart each
    // provider knew just its configured models until someone refreshed from
    // the web (27-11: Mistral showed only codestral to MCP agents). Ask them
    // all once, in the background.
    {
        let backend = Arc::clone(&backend);
        tokio::spawn(async move {
            let answered = backend
                .refresh_all_models(std::time::Duration::from_secs(20))
                .await;
            info!(answered, "startup model refresh done");
        });
    }

    // Prices and model data go stale (MiMo-V2.6-Pro went from $0.43 to $3.50
    // while the book kept the old one): re-read each provider's own table now
    // and then. Off the startup path, with a random head start.
    {
        use blazer_common::price_book as pb;
        let hours = config
            .backend
            .price_refresh_hours
            .unwrap_or(pb::DEFAULT_REFRESH_HOURS);
        if hours > 0 {
            if let Some(book_path) = pb::default_path() {
                let backend = Arc::clone(&backend);
                tokio::spawn(async move {
                    let every = hours * 3600;
                    tokio::time::sleep(std::time::Duration::from_secs(pb::jitter_secs(300))).await;
                    loop {
                        // Moved prices are logged where they are found.
                        let _ = backend.refresh_published_data(&book_path, every).await;
                        // Look again at most every half hour or a quarter of the
                        // interval; `due` decides whether anything is asked.
                        let tick = (every / 4).clamp(60, 1800);
                        tokio::time::sleep(std::time::Duration::from_secs(
                            tick + pb::jitter_secs(tick / 5),
                        ))
                        .await;
                    }
                });
            }
        }
    }

    // Deep Research live settings: server.toml defaults overlaid with the
    // writable store (~/.blazer/research-settings.json) — the same
    // backend-config update path every other setting uses. Built before the
    // sweep task so it can read retention live.
    let stored_research_settings = research::load_settings_store();
    let research_config = Arc::new(tokio::sync::RwLock::new(
        stored_research_settings
            .research
            .clone()
            .unwrap_or_else(|| config.research.clone()),
    ));
    let tools_web_config = Arc::new(tokio::sync::RwLock::new(
        stored_research_settings
            .tools_web
            .clone()
            .unwrap_or_else(|| config.tools.web.clone()),
    ));
    // Same overlay as the research settings above: server.toml supplies the
    // default, the writable store wins when the user has toggled it.
    let skills_enabled = Arc::new(tokio::sync::RwLock::new(
        skills_api::resolve_skills_enabled(
            &skills_api::load_settings_store(),
            config.agent.skills_enabled,
        ),
    ));
    // The web's commit-signature switch, same overlay as the two above: the
    // writable store wins when the person has touched it.
    let coauthor = Arc::new(tokio::sync::RwLock::new(coauthor_settings::resolve_coauthor(
        &coauthor_settings::load_settings_store(),
    )));
    // The notices' preference: one answer for every device, OFF until somebody
    // turns it on, and a store that cannot be read stays off.
    let notify = Arc::new(tokio::sync::RwLock::new(notify_settings::load_notify()));
    // Runtime tiers win over server.toml, same precedence as every other
    // setting the UI can change.
    let search_tiers = Arc::new(tokio::sync::RwLock::new(
        if stored_research_settings.search_tiers.is_empty() {
            config.tools.search_tiers.clone()
        } else {
            stored_research_settings.search_tiers.clone()
        },
    ));

    // Deep Research retention sweep (spec §B3): runs on startup and hourly,
    // deleting run-dir ephemerals and stale web_cache past the TTL
    // (`[research] retention_hours`, default 24, live-editable).
    research::spawn_sweep_task(
        sessions_dir_for_surface(&config, Some(ClientSurface::Web)),
        Arc::clone(&research_config),
    );

    // The agent designer has its own prompt now (DA1, 2026-11-30), so the
    // `agent-builder` seed skill is gone from the binary and from the startup:
    // it used to land in <blazer_dir()>/skills and show up in the skill list of
    // EVERY chat, where it talks about tools those chats do not have. What the
    // old startup installed is removed here (answer 7 of the design: by code,
    // not by hand). Idempotent: with no copy left it does nothing.
    let base = blazer_core::blazer_dir();
    match blazer_core::tools::skills::remove_legacy_agent_builder_skill(&base) {
        Ok(removed) if removed > 0 => {
            tracing::info!("Removed the legacy agent-builder skill the old startup installed")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("Failed to remove the legacy agent-builder skill: {}", e),
    }

    // Periodic skills audit: prune consistently-failing skills in background.
    // Gated by `skills_audit_interval_hours > 0` in config (default 0 = disabled).
    if config.agent.skills_audit_interval_hours > 0 {
        let interval_hours = config.agent.skills_audit_interval_hours;
        tokio::spawn(async move {
            let base = blazer_core::blazer_dir();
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

    // Local accounts: only a missing store may enter setup mode. A corrupt or
    // unreadable store must fail closed; treating it as empty would reopen the
    // unauthenticated admin bootstrap on an already configured server.
    let accounts_path = blazer_common::accounts::default_accounts_path()
        .unwrap_or_else(|| std::path::PathBuf::from(".blazer/accounts.json"));
    let account_store = blazer_common::accounts::AccountStore::load_from_path(&accounts_path)?;
    if account_store.setup_required() {
        warn!("no admin account yet — server is in SETUP MODE; create the admin via the web/API");
    }
    let accounts: api_auth::Accounts = Arc::new(RwLock::new(account_store));

    // One push service for the process: the remote registry and the turn loops
    // both hand it the moments worth a notice.
    let push = push::PushService::open(&config, Arc::clone(&notify));

    // The ear asks the backend it already has for a Mistral key when no
    // variable names one (`audio::ProviderKeys`), read per phrase.
    let audio_providers: Arc<dyn audio::ProviderKeys> = backend.clone();

    let state = AppState {
        config: config.clone(),
        backend,
        mcp_manager: Arc::new(RwLock::new(mcp_manager)),
        project_mcp: Arc::new(Default::default()),
        github: Arc::new(RwLock::new(github::GithubState::new(
            blazer_core::blazer_dir().join("github_accounts.json"),
        ))),
        coder_manager: Arc::new(coder::CoderManager::new(
            PathBuf::from(&config.storage.worktrees_dir)
                .join("coder_jobs")
                .join("index.json"),
        )),
        session_manager: Arc::new(SessionManager::new()),
        relay_turns: Arc::new(relay::RelayTurns::new()),
        accounts: accounts.clone(),
        accounts_path: Arc::new(accounts_path),
        research_config,
        tools_web_config,
        search_tiers,
        skills_enabled,
        coauthor,
        notify,
        chatgpt_login: Default::default(),
        live_sinks: Default::default(),
        events: Arc::new(events::EventStore::open(events::events_file(&config))),
        pieces: Arc::new(pieces::PieceRegistry::new()),
        remote: remote::RemoteSessions::with_notifier(push.notifier()),
        push,
        login_limit: Arc::new(login_limit::LoginLimiter::default()),
        audio: {
            let ear = audio::AudioEar::new(audio::AudioSettings::from_env())
                .with_providers(audio_providers);
            match ear.engine().await {
                Ok(engine) => {
                    // Which provider's key it hears with, never the key: the one
                    // thing a deployment with two Mistral providers has to be
                    // able to read back.
                    let key = match ear.route().await.provider {
                        Some(id) => format!(", with the key of provider `{id}`"),
                        None => String::new(),
                    };
                    info!("Server ear: {}{key}", engine.word());
                }
                Err(error) => info!(
                    "Server ear: nothing yet ({error}). Dictation by the server answers 503 until \
                     BLAZER_AUDIO_SPEECH/model or {} are here, or a Mistral provider is configured",
                    blazer_common::voice::mistral::KEY_ENV
                ),
            }
            Arc::new(ear)
        },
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
            // Heal index entries whose generated title only made it to the
            // .jsonl (broken-apply era): the auto-namer skips them forever,
            // so adopt the jsonl title into every surface's index once here.
            if let Some(surfaces_root) = sess_dir.parent() {
                if let Ok(entries) = std::fs::read_dir(surfaces_root) {
                    for surface in entries.flatten().filter(|e| e.path().is_dir()) {
                        match blazer_core::reconcile_index_titles_from_meta(surface.path()) {
                            Ok(n) if n > 0 => info!(
                                "Session title repair: adopted {} jsonl titles in {}",
                                n,
                                surface.path().display()
                            ),
                            Ok(_) => {}
                            Err(e) => warn!("Session title repair failed: {}", e),
                        }
                    }
                }
            }
        });
    }

    // CORS — for the Vite dev server and nothing else. In production the web UI
    // is served from this same origin, so a browser never asks for these
    // headers, and an origin that gets them is a page nobody here wrote.
    let cors_origins = config.server.cors_allowed_origins.clone();

    // The web lives at `/` and every view has its own address (lote 157).
    let web_dir = PathBuf::from(
        config
            .server
            .web_dir
            .clone()
            .unwrap_or_else(|| "web/build".into()),
    );

    let state = Arc::new(state);
    spawn_ephemeral_session_sweep(Arc::clone(&state));
    // A command the executor's memory watchdog kills is an error in the turn
    // that ran it and nothing else (decision of 13-12-2026, undoing the inbox
    // line of 11-12): the guard is about the machine's memory, the person reads
    // it where the work is, and `runner.command_killed` no longer exists.
    // Every piece is asked from the first second and then every fifteen, off
    // the request path and off the startup path: a piece that is slow costs a
    // state in `/api/capabilities`, never a hung request or a missed deploy.
    pieces::spawn_prober(Arc::clone(&state));

    // Self-heal knowledge that was uploaded before an embeddings provider was
    // configured (its ingestion was silently skipped). Runs in the background so
    // it never delays the server accepting connections.
    {
        // Give pre-scoping uploads a home in their project's pile before anything
        // lists them. Copies only, idempotent, so it is safe on every boot; see
        // files::migrate_shared_assets_into_projects for why it never deletes.
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let worktrees = PathBuf::from(&state.config.storage.worktrees_dir);
            let sessions = sessions_dir(&state.config);
            match files::migrate_shared_assets_into_projects(&worktrees, &sessions).await {
                Ok(report) if report.copied > 0 || report.failed > 0 => tracing::info!(
                    copied = report.copied,
                    already_present = report.already_present,
                    left_shared = report.left_shared,
                    failed = report.failed,
                    "moved pre-scoping uploads into their projects"
                ),
                Ok(_) => {}
                Err(e) => tracing::warn!("asset migration skipped: {e}"),
            }
        });
    }

    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            agentes::backfill_knowledge_ingestion(&state).await;
            // Same background task rather than a second one: both walk every
            // project and hit the embedder, so running them in sequence keeps
            // startup from firing two ingestion storms at once.
            agentes::backfill_memory_ingestion(&state).await;
        });
    }

    let protected = Router::new()
        .route("/api/capabilities", get(capabilities_handler))
        // Decision f of the pieces design (07-12): a piece that fell is asked
        // for a restart through its supervisor, and this is the button the web
        // presses. The server starts nothing by itself; the one that speaks to
        // Docker is the recipes watcher, and this only asks the address the
        // piece's own variable names.
        .route(
            "/api/pieces/{id}/restart",
            post(pieces::restart_piece_handler),
        )
        // What the web chat's last-word card shows before a paid generation:
        // the fields, the models this model takes, the price, and the call the
        // tool will run. Pricing only — nothing is generated here.
        .route(
            "/api/generation/card",
            post(generation_card::generation_card_handler),
        )
        // Ajustes → Generación: the models this server generates with, and
        // adding one by its fal id. The schemas are downloaded and the
        // operations read from them, so nobody edits generation-models.json by
        // hand.
        .route(
            "/api/generation/models",
            get(generation_settings::models_handler)
                .post(generation_settings::add_model_handler),
        )
        .route("/api/diagnostics", get(diagnostics_handler))
        .route("/api/ledger", get(ledger_handler::ledger_handler))
        // What is left in each provider account this server pays with. The
        // keys live here and never travel; a TUI in server mode reads this
        // instead of asking a provider it holds no key for. Sits beside
        // /api/ledger because they answer the two halves of one question:
        // what this server spent, and what is left to spend.
        .route("/api/accounts", get(accounts_handler::accounts_handler))
        // A machine that books its own calls hands over what this server does
        // not have yet. The union is by id, so a retry is harmless.
        .route(
            "/api/ledger/entries",
            post(ledger_handler::upload_entries_handler)
                .layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/ledger/session/{id}",
            get(ledger_handler::session_cost_handler),
        )
        // Event mailbox (Nexus envelope): example-bot posts here and the
        // Android app reads and streams. Merged beside /api/ledger, so it
        // inherits the same bearer-token auth.
        .merge(events::router(state.events.clone()))
        .route("/api/backend", get(backend_handler))
        // The default pair a request that names neither provider nor model
        // gets. `select` is the name it went by before a session could carry
        // its own pair, and stays as a deprecated alias: same handler, same
        // effect, one place that writes it.
        //
        // Deployment order (design `2026-11-14-modelo-por-sesion`, step 8), and
        // the reason `select` is still here:
        //
        // 1. This server ships first. It takes `provider_id` in the relay body,
        //    stores the pair as `default_provider_id`/`default_model` in
        //    `routes.json`, and reports `default*` in `GET /api/backend`. The
        //    `select` route and the `active*` fields keep mirroring them, so a
        //    client that has not been updated still works.
        // 2. Then the clients stop calling `select` when a SESSION changes its
        //    model, and name their own pair in every request: a request that
        //    names a provider and a model never reads this default. The TUI did
        //    that on 03-12; the web still calls `select` from its model picker
        //    and from `probeServer`.
        // 3. `select` and the `active*` aliases are removed only when no client
        //    in the wild calls them. Removing them earlier turns an old web's
        //    picker into a 404 and its `active*` reads into a missing field.
        .route("/api/backend/default", post(select_backend_handler))
        .route("/api/backend/select", post(select_backend_handler))
        .route("/api/backend/update", post(update_backend_handler))
        .route("/api/backend/routes", post(update_backend_routes_handler))
        .route(
            "/api/backend/research-settings",
            get(research_settings_get_handler).post(research_settings_update_handler),
        )
        // The finished research cards of a conversation, oldest first: after
        // a reload the web rebuilds a run's views (plan · reasoning ·
        // sources · report) from the `card.json` each run keeps beside its
        // report.md.
        .route(
            "/api/research/{session_id}/cards",
            get(research_cards_handler),
        )
        .route("/api/backend/refresh-models", post(refresh_models_handler))
        // llama-server slot positions for a local provider: which slots exist,
        // the aux slot, and whether caches are kept on disk.
        .route("/api/backend/local-slots", post(set_local_slots_handler))
        .route(
            "/api/backend/local-slots/props",
            get(local_slots_props_handler),
        )
        // The cards of a model (`modelVariants`): the same model under another
        // name, with its own text and LoRAs (lote 239).
        .route("/api/backend/model-variant", post(set_model_variant_handler))
        .route(
            "/api/backend/remove-model-variant",
            post(remove_model_variant_handler),
        )
        .route("/api/backend/lora-adapters", get(lora_adapters_handler))
        .route("/api/backend/add-provider", post(add_provider_handler))
        .route(
            "/api/backend/remove-provider",
            post(remove_provider_handler),
        )
        // The switch beside a provider's row in Ajustes → Proveedores (lote
        // 163): off keeps the key and the settings, on brings them back.
        .route(
            "/api/backend/set-provider-enabled",
            post(set_provider_enabled_handler),
        )
        .route("/api/backend/remove-model", post(remove_model_handler))
        .route(
            "/api/backend/model-metadata",
            get(model_metadata_handler).post(set_model_metadata_handler),
        )
        .route(
            "/api/backend/set-model-context",
            post(set_model_context_handler),
        )
        .route(
            "/api/backend/set-model-output-tokens",
            post(set_model_output_tokens_handler),
        )
        .route(
            "/api/backend/set-model-reasoning-effort",
            post(set_model_reasoning_effort_handler),
        )
        .route(
            "/api/backend/set-model-tool-mode",
            post(set_model_tool_mode_handler),
        )
        .route("/api/backend/valid-efforts", get(valid_efforts_handler))
        .route("/api/providers/{id}/models", get(provider_models_handler))
        .route(
            "/api/connectors",
            get(connectors_handlers::list_connectors_handler),
        )
        .route(
            "/api/connectors/{id}",
            axum::routing::put(connectors_handlers::set_connector_handler),
        )
        .route(
            "/api/connectors/mcp/{name}",
            axum::routing::put(connectors_handlers::set_mcp_connector_handler),
        )
        .route(
            "/api/permissions",
            get(permissions_handlers::get_permissions_handler)
                .post(permissions_handlers::add_rule_handler)
                .delete(permissions_handlers::remove_rule_handler),
        )
        .route("/api/tools/search-keys", get(get_search_keys_handler))
        .route(
            "/api/tools/search-key/{provider}",
            axum::routing::put(set_search_key_handler).delete(delete_search_key_handler),
        )
        .route(
            "/api/tools/search-tier/{provider}",
            axum::routing::put(set_search_tier_handler),
        )
        .route(
            "/api/tools/exa-key",
            get(get_exa_key_handler)
                .put(set_exa_key_handler)
                .delete(delete_exa_key_handler),
        )
        .route("/api/backend/complete", post(backend_complete_handler))
        .route("/api/backend/title", post(backend_title_handler))
        .route("/api/auth/chatgpt/start", post(chatgpt_auth::start_handler))
        .route(
            "/api/auth/chatgpt/status",
            get(chatgpt_auth::status_handler),
        )
        .route(
            "/api/auth/chatgpt",
            axum::routing::delete(chatgpt_auth::unlink_handler),
        )
        // The official path's server case: a login pushed from the machine that
        // has the browser (lote 86).
        .route(
            "/api/auth/chatgpt/import",
            post(chatgpt_auth::import_handler),
        )
        // OCR payloads carry base64 images or complete PDFs; lift the default 2MB body cap.
        .route(
            "/api/ocr",
            post(ocr_handler).layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        // The decision workload (`Workload::Decision`): the `auto`-mode
        // reviewer's `/v1/systemone` proxy, small JSON both ways.
        .route("/api/decision", post(decision_handlers::decision_handler))
        .route("/api/tools/execute", post(remote_tool_execute_handler))
        .route("/api/provider-catalog", get(provider_catalog_handler))
        // A relayed conversation carries its images, audio and video inline, and
        // all of them again on every turn: under the default 2 MB cap a couple
        // of screenshots or a minute of speech were a 413.
        .route(
            "/v1/chat/completions",
            post(relay::relay_chat_completions).layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        // The same relay speaking the other two model formats: Anthropic's
        // /v1/messages (Claude Code and friends) and OpenAI's /v1/responses
        // (Codex and friends). Same credential, same provider/model naming,
        // same 128 MB body limit for inline images.
        .route(
            "/v1/messages",
            post(relay_anthropic::relay_messages).layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        .route(
            "/v1/messages/count_tokens",
            post(relay_anthropic::count_tokens).layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        .route(
            "/v1/responses",
            post(relay_responses::relay_responses).layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        .route("/v1/audio/speech", post(speech_relay::relay_audio_speech))
        .route("/api/tools", get(tools_handler))
        .route("/api/agent-tools", get(agent_tools_handler))
        // The designer's draft: what a reload reads back, and where the
        // «Configurar» form saves what the person typed by hand.
        .route(
            "/api/designer-sessions/{session_id}/draft",
            get(agent_draft::draft_get_handler).put(agent_draft::draft_put_handler),
        )
        // «Probar»: the draft agent, run once for real. Nothing that leaves
        // Blazer is made (DA3).
        .route(
            "/api/designer-sessions/{session_id}/test-agent",
            post(agent_draft::test_agent_handler),
        )
        // The configuration designer (lote 40): «Añadir con ayuda» opens a
        // session, the panel reads the draft it is building, the secret field
        // has a route of its own, and «Guardar» is the only thing here that
        // writes a configuration file.
        .route(
            "/api/config-designer-sessions",
            post(config_designer::open_handler),
        )
        .route(
            "/api/config-designer-sessions/{session_id}/draft",
            get(config_designer::draft_get_handler),
        )
        .route(
            "/api/config-designer-sessions/{session_id}/key",
            put(config_designer::key_put_handler).delete(config_designer::key_delete_handler),
        )
        .route(
            "/api/config-designer-sessions/{session_id}/apply",
            post(config_designer::apply_handler),
        )
        .route("/api/tools/schema", get(tool_schema_handler))
        .route("/api/mcp", get(mcp_overview_handler))
        .route("/api/mcp/config", get(mcp_config_path_handler))
        .route("/api/mcp/config/upsert", post(mcp_config_upsert_handler))
        .route("/api/mcp/config/remove", post(mcp_config_remove_handler))
        .route("/api/mcp/registry", get(mcp_registry_handler))
        .route("/api/mcp/reload", post(mcp_reload_handler))
        .route("/api/mcp/connect/{name}", post(mcp_connect_handler))
        .route("/api/mcp/disconnect/{name}", post(mcp_disconnect_handler))
        .route("/api/mcp/restart/{name}", post(mcp_restart_handler))
        .route("/api/mcp/resources", get(mcp_resources_handler))
        .route("/api/mcp/prompts", get(mcp_prompts_handler))
        // A login a browser has to finish: the start answers with the url to
        // open. The way back is not here — it is registered with the routes a
        // browser reaches without a token, because that is what it is.
        .route("/api/mcp/oauth/start/{name}", post(mcp_oauth_start_handler))
        // The connectors the server owns, for a client whose agent has to call
        // them (AGENTS.md, the one exception): tools, schemas, annotations and
        // each server's guide.
        .route("/api/mcp/tools", get(mcp_tools_handler))
        // Session management REST API
        .route("/api/sessions", get(list_sessions_handler))
        // «Buscar a fondo»: the same words, but inside the conversations
        // themselves. The list filters by title; when that finds nothing the
        // chat offers this (09-12). A GET on a path that names no session, so
        // it is registered before the `{id}` routes can see it.
        .route(
            "/api/sessions/deep-search",
            get(session_search::deep_search_handler),
        )
        // Moving one of those sessions to the computer that asks for it
        // (`/take`): the server asks its owner to let go, or — with the owner
        // away — waits for the person's yes before the number moves.
        .route(
            "/api/remote/take/{session_id}",
            post(remote::take_session_handler),
        )
        // A session on another machine leaving a message for a session this
        // server has on offer: relayed to its owner, decided there.
        .route("/api/peers/send", post(remote::send_peer_handler))
        // And the way back for a sender that was never on offer: its answers
        // wait here until it asks for them.
        .route("/api/peers/inbox", get(remote::peer_inbox_handler))
        .route("/api/sessions/{id}", delete(delete_session_handler))
        // What the chat's `/status` card shows: the session's context, its mode
        // and where compaction fires. Measured, never written.
        .route(
            "/api/sessions/{id}/status",
            get(session_status_handler),
        )
        // How the chat is held: the pair its next turn goes with and the mode
        // its turns ask in. Saved with the conversation, read by every device
        // (lote 192).
        .route(
            "/api/sessions/{id}/prefs",
            get(session_prefs_handler).post(set_session_prefs_handler),
        )
        // D6 — out of the list, every file still there; `{"archived": false}`
        // brings it back. `?archived=1` lists the archived ones.
        .route(
            "/api/sessions/{id}/archive",
            post(archive_session_handler),
        )
        .route("/api/sessions/{id}/export", get(export_session_handler))
        .route(
            "/api/export/docx",
            post(crate::doc_convert::export::docx_export_handler),
        )
        .route("/api/sessions/{id}/rename", post(rename_session_handler))
        // `/recap`: one side call on the loose-work route, and the card's two
        // lines. Nothing is written to the session.
        .route(
            "/api/sessions/{id}/recap",
            post(session_recap_handler),
        )
        // `/btw`: the margin. One answer, built from a copy of the transcript,
        // written nowhere — the panel keeps the margin's own turns.
        .route("/api/sessions/{id}/btw", post(session_btw_handler))
        .route(
            "/api/sessions/import",
            // Session archives carry attachments and routinely exceed Axum's 2 MB
            // default (the handler itself allows up to 512 MB unpacked). Without
            // this the import silently 413'd. Match push_sync.
            post(import_session_handler).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        // Skills API (read-only listing for Settings > Skills).
        .route("/api/skills", get(skills_api::index_handler))
        // …and the one thing that section can write: the master switch.
        .route(
            "/api/skills/settings",
            get(skills_api::settings_get_handler).post(skills_api::settings_update_handler),
        )
        // The commit signature: whether the commits Blazer makes on the
        // server name the person as co-author. Same shape as the skills
        // switch above, and the same default (ON).
        .route(
            "/api/settings/coauthor",
            get(coauthor_settings::settings_get_handler)
                .post(coauthor_settings::settings_update_handler),
        )
        // The notices' switch (decision 6.4): off from the factory, and the
        // three boxes under it for the Coder, the long tasks and the
        // permissions. Shared by the web and the TUI, which is why it lives
        // here and not in a browser.
        .route(
            "/api/settings/notify",
            get(notify_settings::settings_get_handler)
                .post(notify_settings::settings_update_handler),
        )
        // The models starred in the chat's chip. They belong to the person, not
        // to a browser: every device reads the same list here (lote 206,
        // decision 5.3). The browser keeps a copy only to paint the chip before
        // this answers.
        .route(
            "/api/model-favorites",
            get(model_favorites::get_handler).put(model_favorites::put_handler),
        )
        // The person's own instructions and tone (lote 156): what the web's
        // Personalización page writes and every prompt the server builds
        // reads. One shape with the terminal's `[person]`.
        .route(
            "/api/settings/personalization",
            get(personalization::settings_get_handler)
                .post(personalization::settings_update_handler),
        )
        // Memory API (shared memory as virtual remote folder).
        .route("/api/memory", get(memory_api::index_handler))
        .route(
            "/api/memory/{scope}/{name}",
            get(memory_api::get_handler)
                .put(memory_api::put_handler)
                .delete(memory_api::delete_handler),
        )
        // Session sync ("git remote for sessions"): per-slug push/pull.
        .route("/api/sync", get(sync::list_slugs_handler))
        .route(
            "/api/sync/{slug}/sessions",
            get(sync::list_sync_sessions_handler),
        )
        .route(
            "/api/sync/{slug}/push",
            post(sync::push_sync_handler).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        .route("/api/sync/{slug}/pull", get(sync::pull_sync_handler))
        // Files
        .route(
            "/api/files/upload/{session_id}",
            // Axum's default body limit is 2 MB, so larger attachments (e.g. a
            // 2.5 MB PDF) silently failed while smaller ones worked. The cap is
            // the shared one: the same number `workspace_put_attachment` uses
            // when it pushes the file on to the runner, base64 included.
            post(upload_files_handler).layer(DefaultBodyLimit::max(
                blazer_common::attachment_limits::MAX_ATTACHMENT_BYTES,
            )),
        )
        .route("/api/assets", get(list_assets_handler))
        // The whole library in one list, by conversation: what the web's
        // `@` picker and the library page show, and what a TUI in server mode
        // fetches so both surfaces offer the same things (03-12).
        .route("/api/library", get(list_library_handler))
        // Make a library item an attachment of this chat without re-uploading.
        .route(
            "/api/attachments/adopt/{session_id}",
            post(adopt_attachment_handler),
        )
        // Fixed segments before the variable so a project literally named
        // "file" cannot shadow the per-file routes.
        .route(
            "/api/assets/project/{slug}",
            get(list_project_assets_handler),
        )
        .route(
            "/api/assets/file/{file_id}/references",
            get(asset_references_handler),
        )
        .route("/api/assets/file/{file_id}", delete(delete_asset_handler))
        .route("/api/files/{session_id}", get(list_files_handler))
        .route(
            "/api/files/download/{session_id}/{file_id}",
            get(download_file_handler),
        )
        // What a turn generated, as bytes (lote 165): `?path=assets/fenix.png`,
        // resolved inside the session's own folders. The web's media card is
        // the only reader; the TUI opens the file directly.
        .route("/api/media/{session_id}", get(generated_media_handler))
        .route("/api/artifacts/{session_id}", get(list_artifacts_handler))
        .route(
            "/api/artifacts/publish/{session_id}",
            post(publish_artifact_handler),
        )
        .route(
            "/api/artifacts/download/{session_id}/{artifact_id}",
            get(download_artifact_handler),
        )
        .route("/api/fim", post(fim_handler))
        // GitHub
        .route("/api/github/accounts", get(list_github_accounts_handler))
        .route("/api/github/connect", post(connect_github_handler))
        .route("/api/github/disconnect", post(disconnect_github_handler))
        .route("/api/github/repos/{login}", get(list_github_repos_handler))
        .route(
            "/api/github/branches/{login}/{owner}/{repo}",
            get(list_github_branches_handler),
        )
        // Coder
        .route("/api/coder/jobs", get(list_coder_jobs_handler))
        .route("/api/coder/jobs/{id}", get(get_coder_job_handler))
        .route("/api/coder/jobs/{id}", delete(delete_coder_job_handler))
        .route(
            "/api/coder/jobs/{id}/cancel",
            post(cancel_coder_job_handler),
        )
        // Continue a stopped job (lote 193): the same resume the tab asks for
        // over the socket, for an API client.
        .route(
            "/api/coder/jobs/{id}/resume",
            post(resume_coder_job_handler),
        )
        // Browser notices with the tab closed: what the page needs to subscribe,
        // the subscription itself, and the presence that keeps the server quiet
        // for the session somebody is looking at.
        .route("/api/push/config", get(push::config_handler))
        .route(
            "/api/push/subscriptions",
            post(push::subscribe_handler).delete(push::unsubscribe_handler),
        )
        .route("/api/push/presence", post(push::presence_handler))
        // Account management (protected: only an authenticated admin can manage keys).
        .route("/api/auth/me", get(auth_me_handler))
        .route("/api/auth/refresh", post(auth_refresh_handler))
        .route(
            "/api/auth/api-keys",
            get(list_api_keys_handler).post(create_api_key_handler),
        )
        .route("/api/auth/api-keys/{id}", delete(delete_api_key_handler))
        // The ear: a phrase whole, or the chunks of one while it is said
        // (lote 137). A Parakeet shared by every client; Voxtral when there is
        // none here. Beside it, not inside, the model relay: transcribing is
        // not a conversation.
        .merge(audio::router())
        // Agentes — project agent CRUD
        .route(
            "/api/projects",
            get(agentes::list_projects_handler).post(agentes::create_project_handler),
        )
        .route(
            "/api/projects/{slug}",
            // DA5: the project's own name and description. Renaming touches
            // `.blazer/project.toml`, never the folder.
            put(agentes::rename_project_handler).delete(agentes::delete_project_handler),
        )
        .route(
            "/api/projects/{slug}/agent",
            get(agentes::get_agent_handler)
                .put(agentes::put_agent_handler)
                .delete(agentes::delete_agent_handler),
        )
        .route(
            "/api/projects/{slug}/agents",
            get(agentes::list_agents_handler).post(agentes::create_agent_handler),
        )
        .route(
            "/api/projects/{slug}/agents/{agent_slug}",
            get(agentes::get_agent_by_slug_handler)
                .put(agentes::put_agent_by_slug_handler)
                .delete(agentes::delete_agent_by_slug_handler),
        )
        // Every save leaves a version: the list, and one of them so «Volver a
        // esta» can write it back through the normal PUT (DA4).
        .route(
            "/api/projects/{slug}/agents/{agent_slug}/history",
            get(agentes::list_agent_history_handler),
        )
        // Change the password with the current one in hand: the store is the
        // only way in, so a password nobody can change is one nobody recovers.
        .route("/api/auth/password", post(auth_change_password_handler))
        // Logging out is the server forgetting the token, not this tab: a copy
        // taken from a phone that was left behind stops working here.
        .route("/api/auth/logout", post(auth_logout_handler))
        .route(
            "/api/projects/{slug}/agents/{agent_slug}/history/{version}",
            get(agentes::get_agent_history_version_handler),
        )
        .route(
            "/api/projects/{slug}/knowledge",
            get(agentes::list_knowledge_handler)
                // Knowledge docs (PDF/docx/…) routinely exceed Axum's 2 MB default
                // body cap, which would silently 413 the upload. Match the 128 MB
                // used by the attachments route.
                .post(agentes::upload_knowledge_handler)
                .layer(DefaultBodyLimit::max(128 * 1024 * 1024)),
        )
        .route(
            "/api/projects/{slug}/knowledge/{name}",
            delete(agentes::delete_knowledge_handler),
        )
        .route(
            "/api/projects/{slug}/memory",
            get(agentes::list_project_memory_handler),
        )
        .route(
            "/api/projects/{slug}/memory/{name}",
            get(agentes::get_project_memory_file_handler)
                .put(agentes::put_project_memory_file_handler)
                .delete(agentes::delete_project_memory_file_handler),
        )
        .route(
            "/api/projects/{slug}/memory/bind",
            post(agentes::bind_project_memory_handler)
                // Choosing its own memory again is how a share is let go.
                .delete(agentes::unbind_project_memory_handler),
        )
        // Whose memory this project reads: «propia» or «compartida con X» (DA5).
        .route(
            "/api/projects/{slug}/memory/binding",
            get(agentes::get_project_memory_binding_handler),
        )
        // Which folders of which machines are linked to this project (DA6).
        .route(
            "/api/projects/{slug}/folders",
            get(agentes::list_linked_folders_handler).post(agentes::announce_folder_handler),
        )
        .route(
            "/api/projects/memory-targets",
            get(agentes::list_memory_targets_handler),
        )
        .layer(middleware::from_fn_with_state(
            accounts.clone(),
            api_auth::require_token,
        ));

    let app = browser_routes()
        .merge(protected)
        // Anything no API route claimed is the web: its files, or the app's
        // page when the path is a view. See `web_routes`.
        .fallback_service(web_routes(web_dir))
        .with_state(state);
    let app = match cors_layer(&cors_origins) {
        Some(cors) => app.layer(cors),
        None => app,
    };

    let addr = format!("{}:{}", config.server.host, config.server.port);
    info!("Blazer server listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    // Asked to leave — Ctrl+C in a terminal, SIGTERM from `docker stop`: stop
    // the commands the tools were running (and everything they started) before
    // the process goes away, or they outlive it with nothing pointing at them.
    // Not a graceful shutdown: that waits for every open connection, and a
    // WebSocket or an event stream never closes on its own.
    let mut quit = blazer_core::tools::process_tree::QuitSignals::listen();
    tokio::select! {
        // With `ConnectInfo` the login throttle can see the address it is
        // counting against; without it there is no client address at all.
        served = async {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
        } => served?,
        _ = tokio::signal::ctrl_c() => {}
        _ = quit.received() => {}
    }
    info!("Blazer server stopping: ending the commands still running");
    blazer_core::tools::process_tree::stop_all().await;

    Ok(())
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
    // The account behind the handshake's token. It travels with the connection
    // because every call this tab makes is that person's spend, in the book.
    let account = match auth.token.as_deref() {
        Some(token) => state.accounts.read().await.authenticate(token.trim()),
        None => None,
    };
    ws.on_upgrade(move |socket| handle_socket(socket, state, account))
        .into_response()
}

#[derive(serde::Deserialize)]
struct WebSocketAuthQuery {
    token: Option<String>,
}

/// Tells this connection about MCP servers changing state, for as long as it is
/// open. A server already down is told at once, and so is one waiting for a
/// sign-in: those events went by before anyone was connected to hear them.
fn forward_mcp_status(
    manager: &blazer_mcp::McpConnectionManager,
    tx: tokio::sync::mpsc::UnboundedSender<WsMessage>,
) {
    let send = |tx: &tokio::sync::mpsc::UnboundedSender<WsMessage>, message: ServerMessage| {
        let text = serde_json::to_string(&message).unwrap_or_default();
        tx.send(WsMessage::Text(text.into())).is_ok()
    };
    for (server, detail) in manager.down_servers() {
        send(
            &tx,
            ServerMessage::McpStatus {
                server,
                state: "down".to_string(),
                detail,
            },
        );
    }
    for server in manager.sign_in_servers() {
        send(
            &tx,
            ServerMessage::McpStatus {
                server,
                state: "signin".to_string(),
                detail: String::new(),
            },
        );
    }
    let mut events = manager.subscribe();
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                _ = tx.closed() => return,
                event = events.recv() => event,
            };
            let message = match event {
                Ok(blazer_mcp::McpEvent::Lost { server, error }) => ServerMessage::McpStatus {
                    server,
                    state: "lost".to_string(),
                    detail: error,
                },
                Ok(blazer_mcp::McpEvent::Recovered { server, .. }) => ServerMessage::McpStatus {
                    server,
                    state: "recovered".to_string(),
                    detail: String::new(),
                },
                Ok(blazer_mcp::McpEvent::Dead { server, error }) => ServerMessage::McpStatus {
                    server,
                    state: "down".to_string(),
                    detail: error,
                },
                // The server's own connectors come back to this server's
                // `/api/mcp/oauth/callback`, so a sign-in is this browser's news
                // too: the Connectors screen offers the button the moment the
                // 401 arrives, instead of at the next reload (lote 119).
                Ok(blazer_mcp::McpEvent::AuthRequired { server }) => ServerMessage::McpStatus {
                    server,
                    state: "signin".to_string(),
                    detail: String::new(),
                },
                Ok(blazer_mcp::McpEvent::Authenticated { server }) => ServerMessage::McpStatus {
                    server,
                    state: "authenticated".to_string(),
                    detail: String::new(),
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            if !send(&tx, message) {
                return;
            }
        }
    });
}

async fn handle_socket(
    socket: WebSocket,
    state: Arc<AppState>,
    account: Option<blazer_common::accounts::Authenticated>,
) {
    let (mut sender, mut receiver) = socket.split();
    info!("New WebSocket connection on /ws/chat");

    let welcome = ServerMessage::Connected {
        server_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    if let Ok(json) = serde_json::to_string(&welcome) {
        if let Err(e) = sender.send(WsMessage::Text(json.into())).await {
            warn!("Failed to send welcome: {}", e);
            return;
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WsMessage>();

    if let Some(manager) = state.mcp_manager.read().await.clone() {
        forward_mcp_status(&manager, tx.clone());
    }

    // Snippet runner (run.* message family): per-connection registry and the
    // langs announcement. Everything else lives in run_snippets.
    let run_cfg = run_snippets::SnippetRunConfig::from_env();
    let mut run_registry = run_snippets::RunRegistry::default();
    run_snippets::send_langs(&run_cfg, &tx).await;

    // Per-connection state for server relay architecture
    let mut client_executes_tools = false;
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
                if run_snippets::is_run_message(&text) {
                    run_snippets::handle(&text, &run_cfg, &mut run_registry, &tx).await;
                } else if let Ok(client_msg) = serde_json::from_str::<ClientMessage>(&text) {
                    if let Err(e) = handle_client_message(
                        &state,
                        client_msg,
                        &tx,
                        &mut client_executes_tools,
                        &forward_tool_tx,
                        account.as_ref(),
                    )
                    .await
                    {
                        warn!("Error handling message: {}", e);
                        // The order's session has to hear that it failed: the
                        // tab wrote the message and would otherwise wait for an
                        // answer that no turn will produce (lote 147).
                        if let Some((session_id, frame)) =
                            order_failed_frame(&text, &e.to_string())
                        {
                            let _ = state.live_sinks.deliver(&session_id, &frame, &tx).await;
                        }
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

    run_snippets::shutdown(run_registry).await;
}

/// The person accepted or dropped a skill proposal from the web: done here,
/// whether or not the session's agent is running. Returns the line to show.
fn answer_skill_proposal(
    sessions_dir: &std::path::Path,
    session_id: &str,
    id: &str,
    accept: bool,
    library: &std::path::Path,
) -> String {
    use blazer_core::skill_proposals::{ProposalStatus, SkillProposals};
    let store =
        SkillProposals::in_state_dir(&blazer_core::session_state_dir(sessions_dir, session_id));
    if accept {
        match store.save(id, library) {
            Ok((saved, _)) => format!("📎 Skill {} guardada.", saved.name),
            Err(e) => format!("No se pudo guardar la skill: {e}"),
        }
    } else {
        match store.set_status(id, ProposalStatus::Rejected) {
            Ok(p) => format!(
                "Propuesta {} descartada; sigue en la lista de esta sesión.",
                p.name
            ),
            Err(e) => format!("No se pudo descartar: {e}"),
        }
    }
}

/// The proposal to put in front of the person again when they open a session
/// they left without answering it.
fn reopened_skill_proposal(
    sessions_dir: &std::path::Path,
    session_id: &str,
) -> Option<ServerMessage> {
    let store = blazer_core::skill_proposals::SkillProposals::in_state_dir(
        &blazer_core::session_state_dir(sessions_dir, session_id),
    );
    store.unanswered().map(|p| ServerMessage::SkillProposal {
        session_id: session_id.to_string(),
        id: p.id,
        name: p.name,
        description: p.description,
    })
}

/// A temporary chat outlives the connection that opened it: closing the tab,
/// refreshing or a dropped socket used to cancel it mid-work and delete it
/// (2026-10-31). It goes after this long without activity.
fn ephemeral_session_max_idle() -> chrono::Duration {
    chrono::Duration::hours(24)
}

/// Temporary chats in `dir` idle for longer than [`ephemeral_session_max_idle`].
fn stale_ephemeral_sessions(
    dir: &std::path::Path,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut stale: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|id| {
            matches!(
                load_protocol_session(dir, id),
                Ok(Some((session, _)))
                    if session.ephemeral && now - session.updated_at > ephemeral_session_max_idle()
            )
        })
        .collect();
    stale.sort();
    stale
}

/// Hourly: delete the temporary chats nobody touched for a day, never one
/// whose agent is still running.
fn spawn_ephemeral_session_sweep(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60 * 60));
        loop {
            tick.tick().await;
            for surface in [
                ClientSurface::Web,
                ClientSurface::Tauri,
                ClientSurface::Tui,
                ClientSurface::FenixPad,
                ClientSurface::BlazerRemote,
            ] {
                let dir = sessions_dir_for_surface(&state.config, Some(surface));
                for id in stale_ephemeral_sessions(&dir, chrono::Utc::now()) {
                    if state.session_manager.get(&id).await.is_some() {
                        continue;
                    }
                    remove_ephemeral_session(&state, &dir, &id);
                    info!(session_id = %id, "temporary chat removed after a day idle");
                }
            }
        }
    });
}

fn remove_ephemeral_session(state: &AppState, dir: &std::path::Path, id: &str) {
    let worktrees = PathBuf::from(&state.config.storage.worktrees_dir);
    let _ = std::fs::remove_dir_all(blazer_core::session_dir(dir, id));
    let _ = blazer_core::remove_from_session_index_in_dir(dir, id);
    let _ = std::fs::remove_dir_all(worktrees.join("sessions").join(id));
    let _ = std::fs::remove_dir_all(session_workspace_dir(&worktrees, id));
    let _ = blazer_core::cleanup_tool_output_session(id);
}

/// What the turn's model takes INSIDE the message: the bytes travel in the
/// first user message — `image_url`, `input_audio`, `video_url` — instead of a
/// note naming the file in the workspace.
///
/// Read from the turn's model, which `active_backend.config` already carries:
/// `provider_handle_for` writes the pair's model into `model_name` before
/// `to_provider_config_for` resolves these flags. Audio used to be anybody's
/// guess — only images were ever promoted, so a `.wav` on a model whose Routing
/// card says audio «yes» reached it as a path and an id («primero bajo el audio
/// al espacio de trabajo», Ember, 08-12).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TurnMediaInputs {
    image: bool,
    audio: bool,
    video: bool,
}

impl TurnMediaInputs {
    fn for_turn(config: &crate::config::LlmConfig) -> Self {
        Self {
            image: config.vision_supported_for_active_model(),
            audio: config.audio_supported_for_active_model(),
            video: config.video_supported_for_active_model(),
        }
    }

    /// The kinds `load_session_file` reports (`files::classify_file_kind`).
    /// Everything else — documents, spreadsheets, text — has no media part in
    /// any dialect, and travels as the note.
    fn accepts(&self, kind: &str) -> bool {
        match kind {
            "image" => self.image,
            "audio" => self.audio,
            "video" => self.video,
            _ => false,
        }
    }
}

/// Split a mid-turn upload into the images the LIVE agent can see natively and
/// everything else. The injection channel carries text only, so before this a
/// picture sent while the agent worked reached it as a note saying vision was
/// needed, even on a model with vision (2026-10-21, MiMo on PrimaLabs: "No la
/// recibo de forma nativa"). The answer depends on the model the running agent
/// was built with, not on whatever the active backend is now.
async fn split_images_for_live_agent(
    state: &Arc<AppState>,
    worktrees_root: &std::path::Path,
    session_id: &str,
    handle: &AgentHandle,
    attachment_ids: &[String],
) -> (Vec<ImageAttachment>, Vec<String>) {
    if handle.host_tx.is_none() || attachment_ids.is_empty() {
        return (Vec::new(), attachment_ids.to_vec());
    }
    let (provider_id, model, _) = &handle.built_with;
    let model = Some(model.as_str()).filter(|m| !m.trim().is_empty());
    let sees_images = match state.backend.provider_handle_for(provider_id, model).await {
        Ok(backend) => backend.config.vision_supported_for_active_model(),
        Err(_) => false,
    };
    if !sees_images {
        return (Vec::new(), attachment_ids.to_vec());
    }
    let project = crate::runner::project_scope_for_session(&state.config, session_id);
    let mut images = Vec::new();
    let mut rest = Vec::new();
    for id in attachment_ids {
        match load_session_file(worktrees_root, session_id, project.as_deref(), id).await {
            Ok(record) if record.kind == "image" => images.push(ImageAttachment {
                path: record.absolute_path,
                mime_type: record.mime_type,
            }),
            _ => rest.push(id.clone()),
        }
    }
    (images, rest)
}

/// The attachments of a message sent mid-turn, split for the LIVE agent: the
/// images its model can see natively, and a note describing everything else.
async fn mid_turn_attachments(
    state: &Arc<AppState>,
    session_id: &str,
    handle: &AgentHandle,
    attachment_ids: &[String],
) -> anyhow::Result<(Vec<ImageAttachment>, Option<String>)> {
    let worktrees_root = PathBuf::from(&state.config.storage.worktrees_dir);
    let (images, attachment_ids) =
        split_images_for_live_agent(state, &worktrees_root, session_id, handle, attachment_ids)
            .await;
    if attachment_ids.is_empty() {
        return Ok((images, None));
    }
    // Confirm the image tool exists before the note names it. Unknown → not
    // named: a named tool the model then calls gets refused
    // ("image_analysis is not a tool available in this turn", 2026-10-21).
    let image_analysis_available = state
        .backend
        .route_handles()
        .await
        .map(|r| r.image_analysis_available())
        .unwrap_or(false);
    let note = attachment_context_note(
        &worktrees_root,
        session_id,
        crate::runner::project_scope_for_session(&state.config, session_id).as_deref(),
        &attachment_ids,
        crate::runner::get_binding(&worktrees_root, session_id).is_some(),
        image_analysis_available,
        &state.config.pdf,
    )
    .await?;
    Ok((images, note))
}

/// The text a live agent receives through the plain injection channel for a
/// message sent mid-turn. Images it can see go ahead on the host channel (the
/// loop attaches them to this text); the rest are described in the note.
async fn mid_turn_text_for_live_agent(
    state: &Arc<AppState>,
    session_id: &str,
    handle: &AgentHandle,
    content: &str,
    attachment_ids: &[String],
) -> anyhow::Result<String> {
    let (images, note) = mid_turn_attachments(state, session_id, handle, attachment_ids).await?;
    let entry = blazer_core::injection_box::PendingInjection {
        id: String::new(),
        text: content.to_string(),
        note,
        images: Vec::new(),
        images_stored: true,
        locked: false,
        after_turn: false,
        steer: false,
    };
    let mut text = entry.model_text();
    if !images.is_empty() {
        if text.trim().is_empty() {
            text = "Look at the attached image(s).".to_string();
        }
        // Sent before the text: the loop attaches them to the next human
        // injection it reads.
        if let Some(host_tx) = handle.host_tx.as_ref() {
            let _ = host_tx.send(blazer_core::protocol::HostMessage::InjectionImages { images });
        }
    }
    Ok(text)
}

/// What the server does with a message the person sent while the agent works.
///
/// The three kinds the TUI has (lote 192), as flags the injection box and the
/// host channel understand:
///
/// - `queue` (Enter): waits for the end of the turn. Nothing is cut.
/// - `now` (Ctrl+Enter): read at the next safe point. Nothing is cut.
/// - `steer` (Ctrl+Shift+Enter): the call in flight is cut and the text is read
///   as a direction change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InjectionPlan {
    pub after_turn: bool,
    pub steer: bool,
    pub hurry: bool,
}

fn injection_plan(
    delivery: Option<blazer_common::protocol::InjectionDelivery>,
    legacy_steer: bool,
) -> InjectionPlan {
    use blazer_common::protocol::InjectionDelivery;
    match delivery.unwrap_or(if legacy_steer {
        InjectionDelivery::Steer
    } else {
        InjectionDelivery::Now
    }) {
        InjectionDelivery::Queue => InjectionPlan {
            after_turn: true,
            steer: false,
            hurry: false,
        },
        InjectionDelivery::Now => InjectionPlan {
            after_turn: false,
            steer: false,
            hurry: false,
        },
        InjectionDelivery::Steer => InjectionPlan {
            after_turn: false,
            steer: true,
            hurry: true,
        },
    }
}

/// "Cut the call in progress": an empty steer only interrupts, and the loop
/// then delivers what is waiting in the injection box at once.
fn hurry_live_agent(handle: &AgentHandle) -> bool {
    match handle.host_tx.as_ref() {
        Some(host_tx) => host_tx
            .send(blazer_core::protocol::HostMessage::Steer {
                text: String::new(),
            })
            .is_ok(),
        None => false,
    }
}

fn prompt_for(
    config: &Config,
    surface: ClientSurface,
    workload: PromptWorkload,
    execution_mode: PromptExecutionMode,
    workspace_root: Option<&std::path::Path>,
    include_memory_prompt: bool,
) -> (String, Option<String>) {
    let profile = PromptProfile {
        assistant_name: config.agent.assistant_name.clone(),
        surface,
        workload,
        execution_mode,
        additional_instructions: config.agent.system_prompt.clone(),
        // The person's own words (lote 156), read per turn: the web's page
        // writes `personalization.json` and the next turn carries it, in the
        // chat and in every relayed conversation the server answers.
        personalization: Some(blazer_common::personalization::Personalization::load_store()),
    };
    // No fallback to the process's folder: a turn with no project has no
    // project block and no project `AGENTS.md`. The server is one process for
    // every conversation it answers, so its own folder is its configuration's,
    // never a session's (107 report §6.4).
    let prompt = build_system_prompt_with_options(&profile, workspace_root, false);
    if !include_memory_prompt {
        return (prompt, None);
    }

    let storage_root = PathBuf::from(&config.storage.worktrees_dir);
    let is_local_surface = matches!(
        surface,
        ClientSurface::Tui | ClientSurface::FenixPad | ClientSurface::Unknown
    );
    // Local clients store workspace memory at ~/.blazer/workspaces/{id}/memory/
    // alongside sessions. Don't include server-storage workspace memory for them.
    let effective_workspace_memory = if is_local_surface {
        blazer_core::blazer_dir()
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
    let memory_prompt = build_memory_prompt_with_options(
        workspace_root,
        &extra_memory_roots,
        &[],
        config.agent.claude_code_skills_enabled,
    );
    // Apart, for the agent to keep the block the session started with: a
    // memory saved mid-session would otherwise move the cached prefix head.
    if memory_prompt.trim().is_empty() {
        (prompt, None)
    } else {
        (
            prompt,
            Some(format!("Project memory:\n{}", memory_prompt.trim())),
        )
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
            you MUST call canvas_edit (NOT canvas) with the changes in `edits`. \
            Only call canvas to create a NEW artifact with a DIFFERENT title. \
            Do not repeat the full source code in chat.",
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

/// Where a conversation with a model of the person's own stays.
///
/// Blazer is self-hosted and one person's: when the conversation runs on a model
/// served from their own machine (`llama-server`), the chat, its transcripts and
/// the logs beside them never leave their server. So a key that appeared in the
/// chat has not been published by appearing in it, and the model telling them it
/// is «burned» is a false alarm about their own house (06-12). What does
/// leave — a file they pass on, a page published, a connector's message — is
/// still worth saying, and the note keeps that half.
const LOCAL_PROVIDER_PRIVACY_NOTE: &str = "\
## Where this conversation stays

This conversation runs on a model served from the person's own machine, not from a company's API. The chat, its transcripts and the logs written beside them stay on their server: nothing said here was handed to a third party by being said. Do not tell them that a key, a password or a private detail is «burned», exposed or already leaked because it went through this chat — it did not leave the house, and saying it did is false.

What does leave is what a step hands out of it: a file they download and pass on, a page published to a public address, a message or a change sent through a connector (mail, GitHub, storage), a query sent to a search engine. Say so plainly, before the step, naming what goes out; keep everything else between the two of you.";

/// The privacy note for this turn, if it is a web chat over a model of the
/// person's own.
///
/// `None` with a provider reached over an API: there the conversation does go to
/// a third party, and a warning about what it means to put a key in a chat is
/// the right one. `lan` counts as the person's own — their own machines, their
/// own network — and reads as `local`.
fn local_provider_privacy_note(
    surface: ClientSurface,
    workload: PromptWorkload,
    designer: bool,
    source: &ProviderSource,
) -> Option<&'static str> {
    if designer || surface != ClientSurface::Web || workload != PromptWorkload::Chat {
        return None;
    }
    matches!(source, ProviderSource::Local | ProviderSource::Lan)
        .then_some(LOCAL_PROVIDER_PRIVACY_NOTE)
}

/// Whether this turn gets a runner workspace: the bubblewrap jail, its guide
/// and the attachments catalog that goes with it.
///
/// The agent designer runs on the same surface as the web chat and under the
/// same default workload, but it has no workspace tool to use a jail with, so
/// a designer session used to open one and leave it empty (P4).
fn turn_owns_workspace(
    surface: ClientSurface,
    workload: PromptWorkload,
    builder_mode: bool,
) -> bool {
    matches!(surface, ClientSurface::Web)
        && matches!(workload, PromptWorkload::Chat)
        && !builder_mode
}

/// The mode a chat turn runs in, from the name the client sent.
///
/// A turn that names none is the first turn of a conversation, and a
/// conversation starts in `auto` on every surface (decided 11-12-2026). A name
/// nobody knows still folds into `chat`, which is the one that asks the most:
/// a typo must never widen what the agent may do on its own.
fn normalize_client_mode(mode: Option<&str>) -> String {
    let named = mode.map(str::trim).unwrap_or("").to_ascii_lowercase();
    match named.as_str() {
        "question" => "chat".to_string(),
        "chat" | "ask" | "edit" | "auto" | "plan" => named,
        "" => blazer_core::DEFAULT_SESSION_MODE.to_string(),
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

/// The mode an agent file's `permission_mode` forces on a turn, when it names
/// one.
///
/// Decided 13-12-2026 (tanda A4): «perfil siempre overridea, si escribes reglas
/// custom, siempre mandan por encima… hay una jerarquía de mando». The mode
/// saved in the agent wins over the chat's selector, and the selector paints
/// the profile's — a chip that says `auto` while the turn asks would be lying.
/// `default` in the file is not a mode but the absence of one: then the
/// person's selector answers, and with nothing chosen, `auto` as before.
pub(crate) fn profile_overrides_turn_mode(
    profile: Option<&blazer_core::AgentDefinition>,
) -> Option<PermissionMode> {
    profile
        .map(|agent| agent.permission_mode.clone())
        .filter(|mode| *mode != PermissionMode::Default)
}

/// What a chat message asks the server for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatOrder {
    /// A turn: the model answers, tools run, the transcript grows.
    Turn,
    /// `/compact`: the session's own transcript is summarised and a compaction
    /// marker is appended. No prompt of the person's reaches the model, and no
    /// user message is written.
    Compact,
}

/// Why an order was refused, with the key the chat words for itself. The
/// server speaks no language of its own (see `ServerMessage::Error`), so the
/// English sentence is only the fallback for a client that does not know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrderRefusal {
    /// A compaction names the session it compacts.
    CompactNeedsSession,
    /// That session is answering right now: a compaction would cut the reply
    /// the person is reading.
    CompactBusy,
}

impl OrderRefusal {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::CompactNeedsSession => "compact_needs_session",
            Self::CompactBusy => "compact_busy",
        }
    }

    pub(crate) fn fallback(self) -> &'static str {
        match self {
            Self::CompactNeedsSession => {
                "a compaction needs the session it compacts: the order carried no session_id"
            }
            Self::CompactBusy => {
                "this conversation is answering right now: compact once it has finished"
            }
        }
    }
}

/// The key a core sentence carries to the chat, when the chat has words of its
/// own for it. The core writes English; `/compact` has a translation.
pub(crate) fn chat_error_code(message: &str) -> Option<&'static str> {
    if message.starts_with("Nothing to compact") {
        Some("compact_nothing")
    } else if message.contains("is open in another window") {
        // The core's `SessionHeldElsewhere`, whose sentence is English and also
        // reaches a log. The chat says it in the reader's language.
        Some("session_open_elsewhere")
    } else {
        None
    }
}

/// A message is a turn unless it says it is a compaction, and a compaction is
/// only accepted for a session that exists and is not answering.
pub(crate) fn chat_order(
    compact: bool,
    session: Option<&str>,
    session_is_busy: bool,
) -> Result<ChatOrder, OrderRefusal> {
    if !compact {
        return Ok(ChatOrder::Turn);
    }
    let Some(_session) = session.map(str::trim).filter(|id| !id.is_empty()) else {
        return Err(OrderRefusal::CompactNeedsSession);
    };
    if session_is_busy {
        return Err(OrderRefusal::CompactBusy);
    }
    Ok(ChatOrder::Compact)
}

/// Whether a turn carries anything at all: words, an uploaded attachment or a
/// legacy inline one. An attachment alone is a message ("mira esto" not
/// needed), and `/compact` is an order with no message behind it at all.
pub(crate) fn is_empty_turn(
    content: &str,
    attachment_ids: &[String],
    attachments: &[String],
    compact: bool,
) -> bool {
    !compact && content.trim().is_empty() && attachment_ids.is_empty() && attachments.is_empty()
}

/// The frame that tells the chat an order was not carried out, addressed to the
/// session the order named.
///
/// Every `?` inside `handle_client_message` used to end in a `tracing::warn!`
/// and nowhere else: the person had written the message, the server had read
/// the frame, and no answer and no error ever came back. The session id is read
/// back from the frame itself, because the handler took the parsed message.
pub(crate) fn order_failed_frame(text: &str, error: &str) -> Option<(String, ServerMessage)> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let session_id = value.get("session_id")?.as_str()?.trim();
    if session_id.is_empty() {
        return None;
    }
    Some((
        session_id.to_string(),
        ServerMessage::Error {
            message: format!("The order could not be carried out: {error}"),
            session_id: session_id.to_string(),
            // A failure the chat already has words for keeps its own key; the
            // rest travel as "the turn failed", which the chat also translates.
            code: Some(chat_error_code(error).unwrap_or("turn_failed").to_string()),
        },
    ))
}

/// The frame that tells the Coder form its launch was refused.
///
/// The tag is the draft session the form launched with: it is the only thing
/// that lets the form claim the message. An empty tag leaves the refusal with no
/// owner — the chat never asked for this job, so it shows nothing and the reason
/// is lost (live 2026-11-30).
fn coder_launch_refusal(session_id: &str, message: impl Into<String>) -> ServerMessage {
    ServerMessage::Error {
        message: message.into(),
        session_id: session_id.to_string(),
        code: None,
    }
}

/// Key of "connect a GitHub account first", the launch refusal people actually
/// read. The words live in the web's `i18n.ts` (`serverCoderNoGithubAccount`),
/// which is the only place that knows what language the reader speaks; the
/// sentence beside it is the fallback for a client that does not know the key.
const CODER_NO_GITHUB_ACCOUNT: &str = "coder_no_github_account";

/// The launch refusal for a repo no connected account can own.
fn coder_no_github_refusal(session_id: &str) -> ServerMessage {
    ServerMessage::Error {
        message: "No GitHub account connected. Connect GitHub first.".to_string(),
        session_id: session_id.to_string(),
        code: Some(CODER_NO_GITHUB_ACCOUNT.to_string()),
    }
}

/// Key of "the provider the form chose does not exist here". The words live in
/// the web's `i18n.ts` (`serverCoderUnknownProvider`); the sentence, which names
/// the provider, is the fallback.
const CODER_UNKNOWN_PROVIDER: &str = "coder_unknown_provider";

/// Why a Coder launch cannot run on the provider the form chose.
#[derive(Debug)]
enum CoderProviderError {
    /// The id is not one this server has: copy the server worded, sent with
    /// its key so the form says it in the reader's language.
    Unknown { provider: String },
    /// The provider is there but could not be built: a real diagnostic, shown
    /// as it came.
    Unresolved { provider: String, reason: String },
}

impl std::fmt::Display for CoderProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown { provider } => write!(
                f,
                "Provider '{provider}' does not exist on this server. Pick another one in the form, or leave it on the server default."
            ),
            Self::Unresolved { provider, reason } => {
                write!(f, "provider '{provider}' could not be resolved: {reason}")
            }
        }
    }
}

impl std::error::Error for CoderProviderError {}

impl CoderProviderError {
    /// The launch refusal for the form that asked, tagged with its draft
    /// session like every other launch refusal.
    fn refusal(&self, session_id: &str) -> ServerMessage {
        let code = match self {
            Self::Unknown { .. } => Some(CODER_UNKNOWN_PROVIDER.to_string()),
            Self::Unresolved { .. } => None,
        };
        ServerMessage::Error {
            message: self.to_string(),
            session_id: session_id.to_string(),
            code,
        }
    }
}

/// The provider a Coder launch will run on, as the form asked for it.
///
/// `None` is the form's "server default" and means exactly that: the coder
/// resolves the active provider itself. A provider id this server does not have
/// is an error — the launch used to drop it and run on the default anyway, which
/// is how a job "ran" on a provider nobody chose and a 401 from it had no way to
/// be explained afterwards (2026-11-30, §4.2).
async fn coder_provider_override(
    state: &Arc<AppState>,
    provider_id: Option<&str>,
    model: Option<&str>,
) -> std::result::Result<Option<(String, blazer_common::llm::ProviderConfig)>, CoderProviderError> {
    let Some(pid) = provider_id else {
        return Ok(None);
    };
    if !state
        .backend
        .providers_snapshot()
        .await
        .contains_key(pid)
    {
        return Err(CoderProviderError::Unknown {
            provider: pid.to_string(),
        });
    }
    let handle = state
        .backend
        .provider_handle_for(pid, model)
        .await
        .map_err(|e| CoderProviderError::Unresolved {
            provider: pid.to_string(),
            reason: e.to_string(),
        })?;
    // The id travels with the config: the ledger groups the spend by it, and
    // the config does not carry it.
    Ok(Some((pid.to_string(), handle.config.to_provider_config_for(pid))))
}

async fn handle_client_message(
    state: &Arc<AppState>,
    msg: ClientMessage,
    tx: &tokio::sync::mpsc::UnboundedSender<WsMessage>,
    client_executes_tools: &mut bool,
    forward_tool_tx: &tokio::sync::mpsc::UnboundedSender<String>,
    account: Option<&blazer_common::accounts::Authenticated>,
) -> Result<()> {
    match msg {
        ClientMessage::Hello { capabilities } => {
            *client_executes_tools = capabilities.executes_tools;
        }

        ClientMessage::Ping => {
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::Pong)?.into(),
            ));
        }

        ClientMessage::StopGeneration { session_id } => {
            // One conversation, and only the one named. A stop without it used
            // to cancel every live generation on the server (2026-11-30), so it
            // is refused here instead of quietly emptying the place.
            if let Err(missing) = state
                .session_manager
                .cancel_generation(session_id.as_deref())
                .await
            {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: missing.to_string(),
                        session_id: String::new(),
                        code: None,
                    })?
                    .into(),
                ));
            }
        }

        ClientMessage::SetPermissionMode { session_id, mode } => {
            // A chat that lives on the server changes mode by sending `mode`
            // with its next message. This order exists for sessions whose owner
            // is a TUI on someone's computer: the remote relay hands it straight
            // to that TUI, which applies it as `/mode` would. Reaching here
            // means a web tab sent it for a server session, where it means
            // nothing yet — say so rather than pretend.
            debug!(
                session = %session_id,
                mode = %mode,
                "set_permission_mode for a server-hosted session: ignored"
            );
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::Error {
                    message: "this session runs on the server: send the new mode with your next message".to_string(),
                    session_id,
                    code: None,
                })?
                .into(),
            ));
        }

        ClientMessage::ListSessions { surface } => {
            let sessions =
                load_protocol_sessions_for_surface_with_index_workspace(&state.config, surface)?;
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::SessionList { sessions })?.into(),
            ));
        }

        ClientMessage::LoadSession { id, surface } => {
            if !blazer_core::is_safe_session_id(&id) {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: format!("Invalid session id '{}'", id),
                        session_id: String::new(),
                        code: None,
                    })?
                    .into(),
                ));
                return Ok(());
            }
            if send_session_snapshot(&state, &id, surface, tx).await? {
                let sessions_dir = sessions_dir_for_surface(&state.config, surface);
                // A skill proposed and left unanswered: the notice lived
                // on the screen only, so offer it again here.
                if let Some(proposal) = reopened_skill_proposal(&sessions_dir, &id) {
                    let _ = tx.send(WsMessage::Text(serde_json::to_string(&proposal)?.into()));
                }
            }
        }

        ClientMessage::CreateSession {
            name,
            mode,
            surface,
            project,
            agent_slug,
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
                    agent_slug.as_deref(),
                );
            }
            if let Some((session, _messages)) =
                load_protocol_session_with_index_workspace(&dir, &session_id)?
            {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::SessionCreated { session })?.into(),
                ));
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
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: format!("Invalid session id '{}'", id),
                        session_id: String::new(),
                        code: None,
                    })?
                    .into(),
                ));
                return Ok(());
            }
            let dir = sessions_dir_for_surface(&state.config, surface);
            let path = blazer_core::session_file_path(&dir, &id);
            if !path.exists() {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: format!("Session '{}' not found", id),
                        session_id: String::new(),
                        code: None,
                    })?
                    .into(),
                ));
                return Ok(());
            }

            let mut store = SessionStore::new_in_dir(&dir, &id)?;

            if let Some(false) = ephemeral {
                let outcome = promote_ephemeral_session(state, &dir, &id)?;
                // Title generation is skipped while a chat is temporary, so
                // saving it is the moment to give it a real title. It runs in
                // the background; the client gets the update when it lands.
                if outcome.is_some_and(|outcome| outcome.needs_title) {
                    let inner_state = state.clone();
                    let inner_id = id.clone();
                    let inner_dir = dir.clone();
                    let inner_tx = tx.clone();
                    let resolved_surface = surface.unwrap_or(state.config.agent.default_surface);
                    tokio::spawn(async move {
                        let _ = ensure_session_metadata(
                            inner_state,
                            inner_id.clone(),
                            resolved_surface,
                        )
                        .await;
                        if let Ok(Some((session, _))) =
                            load_protocol_session_with_index_workspace(&inner_dir, &inner_id)
                        {
                            let _ = inner_tx.send(WsMessage::Text(
                                serde_json::to_string(&ServerMessage::SessionUpdated { session })
                                    .unwrap_or_default()
                                    .into(),
                            ));
                        }
                    });
                }
            }

            if title.is_some() || preview.is_some() {
                store.append_metadata(title.as_deref(), preview.as_deref(), None)?;
            }

            if let Some((session, _)) = load_protocol_session_with_index_workspace(&dir, &id)? {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::SessionUpdated { session })?.into(),
                ));
            }
        }

        ClientMessage::DeleteSession { id, surface } => {
            if !blazer_core::is_safe_session_id(&id) {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: format!("Invalid session id '{}'", id),
                        session_id: String::new(),
                        code: None,
                    })?
                    .into(),
                ));
                return Ok(());
            }
            // Stop any in-flight generation for this session FIRST — otherwise
            // an orphaned agent loop keeps streaming updates for a directory
            // that no longer exists, and the client's defensive upsert
            // (setChatSessionMetadata) resurrects it as a "ghost" entry.
            state.session_manager.cancel(&id).await;
            let dir = sessions_dir_for_surface(&state.config, surface);
            // The worktree an autonomous job made lives in ITS project, which is
            // the one the transcript records — the same resolution the turn
            // used to create it. No project, nothing to remove here.
            let deleted_project = resolve_turn_project(state, &dir, Some(&id), None);
            let deleted_project_root =
                project_root_for_slug(&agentes::projects_root(&state), deleted_project.as_deref());
            cleanup_autonomous_repo_context(&state.config, deleted_project_root.as_deref(), &id);
            let sess_dir = blazer_core::session_dir(&dir, &id);
            if sess_dir.exists() {
                let _ = std::fs::remove_dir_all(&sess_dir);
            }
            let _ = blazer_core::remove_from_session_index_in_dir(&dir, &id);
            let _ = blazer_core::cleanup_tool_output_session(&id);
            // The conversation is gone, so its swarm entry is too (unless a
            // member is still alive): the process map is not a session index.
            blazer_core::swarm_registry::forget_session(&id);
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::SessionDeleted { id })?.into(),
            ));
        }

        ClientMessage::MoveSessionToProject {
            id,
            project_slug,
            surface,
        } => {
            if !blazer_core::is_safe_session_id(&id) {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: format!("Invalid session id '{}'", id),
                        session_id: String::new(),
                        code: None,
                    })?
                    .into(),
                ));
                return Ok(());
            }
            if let Some(ref slug) = project_slug {
                if !crate::sync::is_safe_slug(slug) {
                    let _ = tx.send(WsMessage::Text(
                        serde_json::to_string(&ServerMessage::Error {
                            message: format!("Invalid project slug '{}'", slug),
                            session_id: id.clone(),
                            code: None,
                        })?
                        .into(),
                    ));
                    return Ok(());
                }
            }
            let dir = sessions_dir_for_surface(&state.config, surface);
            // project_dir in the index is the bare slug ("zorro"), not a
            // resolved filesystem path — matching how sessions_for_slug,
            // delete_project_handler, and the client (Sidebar.svelte:
            // `s.projectSlug === activeProject.slug`) all compare it.
            let _ = blazer_core::update_session_index_in_dir(
                &dir,
                &id,
                project_slug.as_deref(),
                None,
                None,
                None,
            );
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::SessionMovedToProject { id, project_slug })?
                    .into(),
            ));
        }

        ClientMessage::InjectUserMessage {
            session_id,
            content,
            attachment_ids,
            client_context,
            steer,
            delivery,
            client_id,
        } => {
            let no_agent = |session_id: String| -> anyhow::Result<WsMessage> {
                Ok(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: "No active agent found for this session".into(),
                        // Named, so a client holding the message in a queue
                        // knows the turn is over and can send it as a new one.
                        session_id,
                        code: None,
                    })?
                    .into(),
                ))
            };
            let Some(handle) = state.session_manager.get(&session_id).await else {
                let _ = tx.send(no_agent(session_id.clone())?);
                return Ok(());
            };
            if let (Some(runtime_context), Some(host_tx)) = (
                canvas_runtime_context(client_context.as_ref()),
                handle.host_tx.as_ref(),
            ) {
                let _ = host_tx.send(blazer_core::protocol::HostMessage::RuntimeContext {
                    text: runtime_context.to_string(),
                });
            }
            // Which of the three kinds this is: Enter's queue, Ctrl+Enter's
            // «ya», or Ctrl+Shift+Enter's redirect. `steer` is what a client
            // from before the three kinds sends, and it still means the third.
            let plan = injection_plan(delivery, steer);
            let sent = if let Some(id) = client_id.filter(|id| !id.trim().is_empty()) {
                // The web's queue: the message waits in the injection box,
                // where it can still be edited, held or withdrawn, and its
                // delivery is reported by this id.
                let (images, note) =
                    mid_turn_attachments(state, &session_id, &handle, &attachment_ids).await?;
                handle
                    .injection_box
                    .push(blazer_core::injection_box::PendingInjection {
                        id,
                        text: content.clone(),
                        note,
                        images,
                        images_stored: true,
                        locked: false,
                        after_turn: plan.after_turn,
                        steer: plan.steer,
                    });
                if plan.hurry {
                    hurry_live_agent(&handle);
                }
                Ok(())
            } else {
                let injected_content = mid_turn_text_for_live_agent(
                    state,
                    &session_id,
                    &handle,
                    &content,
                    &attachment_ids,
                )
                .await?;
                // Without a client id there is no queue to wait in: the text
                // goes down the host channel, and only a redirect cuts the call
                // — a queued message with no id would have nowhere to wait.
                match handle.host_tx.as_ref().filter(|_| plan.steer) {
                    Some(host_tx) => host_tx
                        .send(blazer_core::protocol::HostMessage::Steer {
                            text: injected_content,
                        })
                        .map_err(|e| e.to_string()),
                    None => handle
                        .injection_tx
                        .send(injected_content)
                        .map_err(|e| e.to_string()),
                }
            };
            if let Err(e) = sent {
                warn!("Failed to send injection: {}", e);
                let _ = tx.send(no_agent(session_id.clone())?);
            } else {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::UserMessageInjected {
                        session_id,
                        content,
                    })?
                    .into(),
                ));
            }
        }

        // The web's queue of messages sent mid-turn (see `InjectionBox`). A
        // message that already left — delivered, or the turn ended — is simply
        // not found: the client learns that from `user_message_delivered` or
        // from the turn's end, so these stay quiet.
        ClientMessage::EditQueuedMessage {
            session_id,
            id,
            content,
        } => {
            if let Some(handle) = state.session_manager.get(&session_id).await {
                handle.injection_box.edit(&id, content);
            }
        }

        ClientMessage::LockQueuedMessage {
            session_id,
            id,
            locked,
        } => {
            if let Some(handle) = state.session_manager.get(&session_id).await {
                handle.injection_box.set_locked(&id, locked);
            }
        }

        ClientMessage::RemoveQueuedMessage { session_id, id } => {
            if let Some(handle) = state.session_manager.get(&session_id).await {
                handle.injection_box.remove(&id);
            }
        }

        ClientMessage::SteerQueuedMessage { session_id, id } => {
            if let Some(handle) = state.session_manager.get(&session_id).await {
                // Released first: "send now" on a message being edited means
                // the edit is done.
                handle.injection_box.set_locked(&id, false);
                // And it is a redirect from now on (lote 192): the person asked
                // for the text to be read as a change of direction, not as one
                // more note beside the work in flight.
                handle.injection_box.set_steer(&id, true);
                hurry_live_agent(&handle);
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
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: format!("Invalid session id '{}'", session_id),
                        session_id: String::new(),
                        code: None,
                    })?
                    .into(),
                ));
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
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: format!("Revert falló: {}", msg),
                        session_id: session_id.clone(),
                        code: None,
                    })?
                    .into(),
                ));
            } else {
                if let Ok(mut store) = SessionStore::new_in_dir(&dir, &session_id) {
                    let _ = store.truncate_user_assistant(up_to);
                }

                // Reply with the reloaded session so the client can swap
                // chat history atomically.
                if let Ok(Some((session, messages))) =
                    load_protocol_session_with_index_workspace(&dir, &session_id)
                {
                    let _ = tx.send(WsMessage::Text(
                        serde_json::to_string(&ServerMessage::SessionLoaded { session, messages })?
                            .into(),
                    ));
                }
            }
        }

        ClientMessage::AnswerSkillProposal {
            session_id,
            id,
            accept,
            surface,
        } => {
            if !blazer_core::is_safe_session_id(&session_id) {
                return Ok(());
            }
            let text = answer_skill_proposal(
                &sessions_dir_for_surface(&state.config, surface),
                &session_id,
                &id,
                accept,
                &blazer_core::blazer_dir(),
            );
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::SkillNotice { text, session_id })?.into(),
            ));
        }

        ClientMessage::AnswerUserQuestion {
            session_id,
            id: _id,
            answer,
            selected,
        } => {
            if let Some(handle) = state.session_manager.get(&session_id).await {
                if let Some(ref tx) = handle.host_tx {
                    // The choices travel when the question offered them: a
                    // question of the multi-question form is answered with
                    // what the person ticked, the way the TUI sends it.
                    let message = if selected.is_empty() {
                        blazer_core::protocol::HostMessage::UserInputResponse(answer)
                    } else {
                        blazer_core::protocol::HostMessage::UserInputSelection {
                            selected,
                            text: answer,
                        }
                    };
                    if let Err(e) = tx.send(message) {
                        warn!("Failed to send user answer to agent: {}", e);
                    }
                }
            }
        }

        ClientMessage::ApproveToolExecution { id, payload } => {
            // Find the active session — the id here is the tool_id, not a session_id.
            // We broadcast to all active sessions; only the one awaiting this tool_id will act.
            // A payload (batch approval: chosen swarm_spawn members) rides along as
            // ApproveToolWithPayload; without one, a plain approve-all ApproveTool.
            let active_ids = state.session_manager.active_ids().await;
            for session_id in active_ids {
                if let Some(handle) = state.session_manager.get(&session_id).await {
                    if let Some(tx) = &handle.host_tx {
                        let msg = match &payload {
                            Some(p) => blazer_core::protocol::HostMessage::ApproveToolWithPayload {
                                tool_id: id.clone(),
                                payload: p.clone(),
                            },
                            None => blazer_core::protocol::HostMessage::ApproveTool {
                                tool_id: id.clone(),
                            },
                        };
                        let _ = tx.send(msg);
                    }
                }
            }
        }

        ClientMessage::RejectToolExecution { id, reason } => {
            let active_ids = state.session_manager.active_ids().await;
            for session_id in active_ids {
                if let Some(handle) = state.session_manager.get(&session_id).await {
                    if let Some(tx) = &handle.host_tx {
                        let _ = tx.send(blazer_core::protocol::HostMessage::RejectTool {
                            tool_id: id.clone(),
                            reason: reason.clone(),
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
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::GithubDeviceCode {
                        user_code: res.user_code,
                        verification_uri: res.verification_uri,
                        expires_in: res.expires_in,
                    })?
                    .into(),
                ));

                let state_c = Arc::clone(state);
                let tx_c = tx.clone();
                tokio::spawn(async move {
                    match github::poll_for_token(&res.device_code, res.interval).await {
                        Ok(token_res) => {
                            if let Some(token) = token_res.access_token {
                                if let Ok(user) = github::fetch_user(&token).await {
                                    let creds = github::GithubCredentials {
                                        login: user.login.clone(),
                                        id: Some(user.id),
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
                                        .unwrap()
                                        .into(),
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
                                .unwrap_or_default()
                                .into(),
                            ));
                        }
                    }
                });
            }
            Err(e) => {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: e.to_string(),
                        session_id: String::new(),
                        code: None,
                    })?
                    .into(),
                ));
            }
        },

        ClientMessage::GitHubDisconnect { login } => {
            let _ = state.github.write().await.remove_account(&login);
            let _ = tx.send(WsMessage::Text(
                serde_json::to_string(&ServerMessage::GithubLogout { login })?.into(),
            ));
        }

        ClientMessage::GitHubListRepos { login } => {
            let github = state.github.read().await;
            if let Some(creds) = github.accounts.get(&login) {
                match github::fetch_user_repos(&creds.access_token).await {
                    Ok(repos) => {
                        let _ = tx.send(WsMessage::Text(
                            serde_json::to_string(&ServerMessage::RepoList { login, repos })?
                                .into(),
                        ));
                    }
                    Err(e) => {
                        let _ = tx.send(WsMessage::Text(
                            serde_json::to_string(&ServerMessage::Error {
                                message: e.to_string(),
                                session_id: String::new(),
                                code: None,
                            })?
                            .into(),
                        ));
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
            project,
        } => {
            if !blazer_core::is_safe_session_id(&session_id) {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&coder_launch_refusal(
                        &session_id,
                        format!("Invalid session id '{}'", session_id),
                    ))?
                    .into(),
                ));
                return Ok(());
            }

            let coder_session_dir =
                sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
            let mut coder_store = SessionStore::new_in_dir(&coder_session_dir, &session_id)?;
            let _ = coder_store.append_metadata(None, None, Some("coder"));

            let github = state.github.read().await;
            // The account that owns the repo clones it, and it is the one the
            // commits credit as co-author: the token and the co-author must be
            // the same person, so this picks the account the same way the
            // web chat's clone does.
            let token = github
                .account_for_repo(&format!("https://github.com/{repo}.git"))
                .map(|c| c.access_token.clone());
            drop(github);

            let Some(token) = token else {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&coder_no_github_refusal(&session_id))?.into(),
                ));
                return Ok(());
            };

            // Resolve attached spec documents and convert to markdown
            let task_prompt = prompt.clone();
            let mut enriched_prompt = prompt;
            if !attachment_ids.is_empty() {
                let worktrees_root = PathBuf::from(&state.config.storage.worktrees_dir);
                for attachment_id in &attachment_ids {
                    if let Ok(record) = files::load_session_file(
                        &worktrees_root,
                        &session_id,
                        crate::runner::project_scope_for_session(&state.config, &session_id)
                            .as_deref(),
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
                                                    warn!(
                                                        "OCR failed for coder spec {}: {}",
                                                        record.original_name, e
                                                    );
                                                }
                                            }
                                            // Clean up the staged PDF (it only needs to
                                            // exist during the OCR call).
                                            let _ = tokio::fs::remove_file(&staged).await;
                                        }
                                        Err(e) => {
                                            warn!(
                                                "Failed to stage PDF for coder OCR {}: {}",
                                                record.original_name, e
                                            );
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

            // Build the provider override the SAME way chat does — via the
            // configured provider HANDLE, which resolves the API key from
            // auth.json/namespaces (and model/effort/vision per active model).
            // The old path built this from load_direct_provider_catalog and
            // read entry.api_key, but server-configured providers (e.g.
            // opencode-go) keep their key in auth.json, NOT the direct catalog
            // → the job failed with HTTP 401 "Missing API key" even though
            // chat through the same provider worked. (live repro 2026-07-09)
            let provider_override =
                match coder_provider_override(&state, provider_id.as_deref(), model.as_deref())
                    .await
                {
                    Ok(choice) => choice,
                    Err(e) => {
                        // A provider the form named that is not here stops the
                        // launch, in the session that asked for it: falling back
                        // to the server default would run the job on something
                        // nobody chose (2026-11-30, §4.2).
                        let _ = tx.send(WsMessage::Text(
                            serde_json::to_string(&e.refusal(&session_id))?
                            .into(),
                        ));
                        return Ok(());
                    }
                };

            match coder::launch_coder_job(
                Arc::clone(state),
                session_id.clone(),
                repo,
                base_branch,
                task_prompt,
                enriched_prompt,
                token,
                project,
                provider_override,
                account.map(|a| a.username.clone()),
            )
            .await
            {
                Ok((job_id, progress_rx)) => {
                    // Get agent_branch from the freshly created job
                    let agent_branch = state
                        .coder_manager
                        .jobs
                        .read()
                        .await
                        .get(&job_id)
                        .map(|j| j.agent_branch.clone())
                        .unwrap_or_default();

                    let _ = tx.send(WsMessage::Text(
                        serde_json::to_string(&ServerMessage::CoderJobStarted {
                            session_id: session_id.clone(),
                            job_id: job_id.clone(),
                            branch: agent_branch.clone(),
                        })?
                        .into(),
                    ));

                    // Relay the job's feed to this tab: the same forwarder a
                    // resume uses (lote 193).
                    spawn_coder_progress_forwarder(
                        tx.clone(),
                        Arc::clone(state),
                        job_id.clone(),
                        session_id.clone(),
                        agent_branch,
                        progress_rx,
                    );
                }
                Err(e) => {
                    let _ = tx.send(WsMessage::Text(
                        serde_json::to_string(&coder_launch_refusal(&session_id, e.to_string()))?
                            .into(),
                    ));
                }
            }
        }

        ClientMessage::ResumeCoderJob { job_id } => {
            // A stopped job goes on (lote 193): its own branch, its own
            // workspace, its own conversation. Refused with a key the tab can
            // show on the job — `error` frames tagged with a session that is not
            // open are dropped, and the one this matters for ("the workspace is
            // gone") is exactly what changes the offer on screen.
            match coder::resume_coder_job(Arc::clone(state), &job_id).await {
                Ok(progress_rx) => {
                    let job = state
                        .coder_manager
                        .jobs
                        .read()
                        .await
                        .get(&job_id)
                        .cloned();
                    let (session_id, branch) = job
                        .map(|job| (job.session_id, job.agent_branch))
                        .unwrap_or_default();
                    let _ = tx.send(WsMessage::Text(
                        serde_json::to_string(&ServerMessage::CoderJobResumed {
                            session_id: session_id.clone(),
                            job_id: job_id.clone(),
                            branch: branch.clone(),
                        })?
                        .into(),
                    ));
                    spawn_coder_progress_forwarder(
                        tx.clone(),
                        Arc::clone(state),
                        job_id,
                        session_id,
                        branch,
                        progress_rx,
                    );
                }
                Err(refusal) => {
                    let _ = tx.send(WsMessage::Text(
                        serde_json::to_string(&ServerMessage::CoderJobResumeRefused {
                            job_id,
                            code: refusal.code.to_string(),
                            message: refusal.message,
                        })?
                        .into(),
                    ));
                }
            }
        }

        ClientMessage::CancelCoderJob { job_id } => {
            // Hard stop: actually signal the running agent loop (the old code only
            // painted the status, leaving the loop running). The pipeline confirms
            // CoderJobStatus::Cancelled when it observes the cancel and leaves the
            // worktree on disk (no commit/push). By job id: two jobs can share a
            // session, and the order must land on the one that was stopped.
            let mut jobs = state.coder_manager.jobs.write().await;
            if let Some(j) = jobs.get_mut(&job_id) {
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
            drop(jobs);
            if let Err(e) = state.coder_manager.persist_snapshot().await {
                warn!("failed to persist coder jobs after websocket cancel: {e}");
            }
        }
        ClientMessage::SteerCoderJob { job_id, text } => {
            // Clarification while running — injected as a user turn at the agent's
            // next iteration boundary, without interrupting the current step.
            let jobs = state.coder_manager.jobs.read().await;
            if let Some(j) = jobs.get(&job_id) {
                if let Some(tx) = &j.injection_tx {
                    let _ = tx.send(text);
                }
            }
        }
        ClientMessage::AnswerCoderQuestion { job_id, answer } => {
            // The user answered the agent's AskUserQuestion → unblock the job
            // that asked, and only that one.
            let answered = {
                let jobs = state.coder_manager.jobs.read().await;
                jobs.get(&job_id).map(|j| {
                    if let Some(tx) = &j.host_tx {
                        let _ = tx.send(blazer_core::protocol::HostMessage::UserInputResponse(
                            answer,
                        ));
                    }
                })
            };
            // Answered is not waiting: forgetting it here is what turns the
            // input box back into a clarification box, in every tab.
            if answered.is_some() {
                state
                    .coder_manager
                    .set_pending_question(&job_id, None)
                    .await;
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
            config_designer,
            project,
            agent_slug,
            reasoning_effort,
            deep_research,
            compact,
        } => {
            // A compaction borrows a turn's setup and nothing else: it needs
            // the session it compacts, and it must not walk over a reply that
            // is being written (`/compact` waits its turn in the TUI too).
            let compact_session = session_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty());
            let session_is_busy = match compact_session {
                Some(id) => state.session_manager.get(id).await.is_some(),
                None => false,
            };
            if let Err(refusal) = chat_order(compact, compact_session, session_is_busy) {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: refusal.fallback().to_string(),
                        session_id: compact_session.unwrap_or_default().to_string(),
                        code: Some(refusal.code().to_string()),
                    })?
                    .into(),
                ));
                return Ok(());
            }
            // A turn with no words and no attachment asks nothing. The web's
            // composer already disables Send for it; this is the door that
            // costs a model call (18:59:59, five minutes for an empty message).
            if is_empty_turn(&content, &attachment_ids, &attachments, compact) {
                let _ = tx.send(WsMessage::Text(
                    serde_json::to_string(&ServerMessage::Error {
                        message: "Empty message: write something or attach a file.".to_string(),
                        session_id: session_id.clone().unwrap_or_default(),
                        code: Some("empty_message".to_string()),
                    })?
                    .into(),
                ));
                return Ok(());
            }
            let resolved_surface = surface.unwrap_or(state.config.agent.default_surface);
            let resolved_workload = workload.unwrap_or(state.config.agent.default_workload);
            // A turn that carries no project still belongs to the one its
            // session is recorded under; every project-scoped lookup below
            // (memory, knowledge, plans) reads this value.
            let project = resolve_turn_project(
                state,
                &sessions_dir_for_surface(&state.config, Some(resolved_surface)),
                session_id.as_deref(),
                project,
            );
            // Deep Research: per-turn methodology toggle (spec §B2). Web chat
            // only — other surfaces ignore the flag. The flag wins over
            // plan/build: a research turn always runs the `research` agent.
            // «Añadir con ayuda» (lote 40): a session of its own, like the
            // agent designer's, that changes configuration instead of an agent.
            // It decides the prompt, the five tools, the desk and what happens
            // to a key the person pastes into the chat.
            let config_designer_mode = config_designer && resolved_surface == ClientSurface::Web;
            let research_turn = deep_research.unwrap_or(false)
                && resolved_surface == ClientSurface::Web
                && resolved_workload == PromptWorkload::Chat
                && !builder_mode
                && !config_designer_mode;
            let resolved_mode = if research_turn {
                "research".to_string()
            } else {
                normalize_client_mode(mode.as_deref())
            };
            // Whether the person named a mode for this turn (the composer's
            // chip, `/mode`, or the tab's remembered choice) rather than the
            // frame merely arriving without one. It is what the conversation
            // records, so another device reads back the mode the person chose;
            // it does not decide who wins — that is the profile's, when the
            // agent file names one (decided 13-12-2026, see
            // `profile_overrides_turn_mode`).
            let client_named_mode = mode
                .as_deref()
                .map(str::trim)
                .is_some_and(|named| !named.is_empty());

            let (agent_tx, mut agent_rx) = mpsc::channel::<AgentMessage>(64);
            let backend_routes = state.backend.route_handles().await?;

            // Project for THIS chat turn: the session's project slug (server is
            // per-session — `agentes-phase3-knowledge-rag.md`: knowledge_search
            // resolves from "the session's current project"). A turn with no
            // project has none: no prompt block, no project `AGENTS.md`, no
            // project connectors. The folder the server was started in is its
            // configuration's, never a conversation's (107 report §6.4).
            let turn_project_root =
                project_root_for_slug(&agentes::projects_root(&state), project.as_deref());
            // The agent of a whole conversation, not of one message (P15). The
            // web names the agent when it opens the chat and then stops sending
            // it, so every turn after the first used to fall back to the
            // project's default — or, with two specialists, to the generic
            // prompt. The session's own record is what holds it.
            let session_store_dir_for_agent =
                sessions_dir_for_surface(&state.config, Some(resolved_surface));
            let agent_slug = {
                let recorded = session_id
                    .as_deref()
                    .and_then(|id| agentes::recorded_agent_slug(&session_store_dir_for_agent, id));
                agentes::turn_agent_slug(agent_slug.as_deref(), recorded.as_deref())
            };
            let project_agent = turn_project_root
                .as_ref()
                .and_then(|p| agentes::load_project_agent_by_slug(p, agent_slug.as_deref()));

            let client_has_specified_model = (provider_id.is_some()
                && !provider_id.as_ref().unwrap().trim().is_empty())
                || (model.is_some() && !model.as_ref().unwrap().trim().is_empty());

            let active_backend = if client_has_specified_model {
                // The pair the client named, as a pair. A model-only message
                // must resolve by model — not by asking for provider "" and
                // silently landing on the active provider.
                state
                    .backend
                    .provider_handle_for_request(provider_id.as_deref(), model.as_deref())
                    .await
                    .map_err(|error| {
                        anyhow::anyhow!("requested model/provider did not resolve: {error}")
                    })?
            } else if builder_mode || config_designer_mode {
                // Both designers are a workload of their own: the route is
                // `designer_provider`, else the configured provider that serves
                // Inkling, else the active provider — which is what the builder
                // chat used before the route existed, and what it still gets if
                // the route cannot be resolved.
                match state.backend.designer_provider_handle().await {
                    Ok(handle) => handle,
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "designer route unresolved; using the active provider"
                        );
                        backend_routes.agent.clone()
                    }
                }
            } else if let Some(ref agent) = project_agent {
                if let Some(ref rec_model) = agent.recommended_model {
                    // recommended_model is a free-text MODEL name (the agent
                    // builder writes it as text). Resolve it the same way the
                    // relay resolves a request's model: "provider_id/model" or
                    // "provider_id", else a bare model name matched against the
                    // providers' model lists. The old code passed it straight to
                    // provider_handle_for as a provider_id, so a real model name
                    // never resolved and every session silently fell back to the
                    // active provider (ornith) — the "recomendado: ornith" bug.
                    let (pid, model_override) = match rec_model.split_once('/') {
                        Some((p, rest)) if !rest.is_empty() => (p, Some(rest)),
                        _ => (rec_model.as_str(), None),
                    };
                    let resolved =
                        match state.backend.provider_handle_for(pid, model_override).await {
                            Ok(h) => Ok(h),
                            Err(_) => state.backend.provider_handle_for_model(rec_model).await,
                        };
                    match resolved {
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
                // No pair from the client, and no server-side route that owns
                // one (a designer, a project agent). The SESSION's own record
                // is the only honest source: the server's active provider is
                // whatever another session touched last, and choosing it is how
                // a turn was answered by the local model while the caller's bar
                // said `gpt-6.2-sol`. A session with no pair is an error that
                // says so, not a silent choice.
                let pair = session_id
                    .as_deref()
                    .map(|id| {
                        blazer_core::load_session_model_pair_in_dir(
                            &sessions_dir_for_surface(&state.config, Some(resolved_surface)),
                            id,
                        )
                    })
                    .unwrap_or_default();
                if pair.is_empty() {
                    anyhow::bail!(crate::relay::NO_PAIR_NOTICE);
                }
                state
                    .backend
                    .provider_handle_for_request(
                        pair.provider_id.as_deref(),
                        pair.model.as_deref(),
                    )
                    .await?
            };
            // A provider that reserved llama-server slots pins each request to
            // one, through the manager's scheduler: a conversation comes back
            // to the slot its KV cache is in, and a busy pair of slots makes the
            // next turn wait instead of evicting it. With no slots declared this
            // is the same client, untouched.
            let provider = match state
                .backend
                .slot_scheduler(&active_backend.id, &active_backend.config)
                .await
            {
                Some(scheduler) => crate::slots::pinned_provider(
                    Arc::clone(&active_backend.client),
                    scheduler,
                    &active_backend.config.base_url,
                    active_backend.config.resolved_api_key(),
                )
                .map(|pinned| pinned as Arc<dyn blazer_common::llm::LlmProvider>)
                .unwrap_or_else(|| Arc::clone(&active_backend.client)),
                None => Arc::clone(&active_backend.client),
            };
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
                let mut store = open_session_store_for_turn(
                    &session_store_dir,
                    &generated,
                    valid_existing_project_slug(state, project.as_deref()).as_deref(),
                )?;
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
                            agent_slug.as_deref(),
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
                if let Some((session, _)) =
                    load_protocol_session_with_index_workspace(&session_store_dir, &generated)?
                {
                    if !session.ephemeral {
                        let _ = tx.send(WsMessage::Text(
                            serde_json::to_string(&ServerMessage::SessionCreated { session })?
                                .into(),
                        ));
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

            // Deep Research run directory (spec §B3): created per research
            // turn; pages/evidence/log/state land here and are swept past the
            // retention TTL. Creation failure degrades the run (pages fall
            // back to web_cache), never the turn itself.
            let research_run_id = if research_turn {
                // Resume the session's most recent run while it is still inside
                // the retention window, rather than starting from an empty
                // evidence store. Without this, a follow-up question renumbered
                // the citations from [1] and could not refer to anything the
                // previous turn had found — "retomar con cambios" was the
                // explicit ask and it simply did not happen.
                let retention = state.research_config.read().await.retention_hours;
                match research::latest_live_run(&session_store_dir, &session_id, retention) {
                    Some(run_id) => {
                        tracing::info!(target: "blazer::research", run_id = %run_id, "resuming the session's live research run");
                        Some(run_id)
                    }
                    None => {
                        match research::create_run(&session_store_dir, &session_id) {
                            Ok(run_id) => Some(run_id),
                            Err(error) => {
                                tracing::warn!("research run dir creation failed ({}); continuing without run dir", error);
                                None
                            }
                        }
                    }
                }
            } else {
                None
            };

            // A turn arriving for a session that already has a live agent is a
            // steer, not a second conversation. The web already decides this
            // client-side and sends `inject_user_message` instead — but that
            // decision rests on `isGenerating`, which a reload, a second tab or
            // a dropped socket resets while the agent keeps running on the
            // server. Trusting it meant two agents on one session, both
            // appending to the same JSONL and streaming to the same socket.
            //
            // Deciding here instead of at the client makes the outcome a
            // property of the session rather than of one browser's state.
            // The handle is removed when a turn ends (see the forwarding task),
            // so its presence with an uncancelled token means a turn is actually
            // in flight right now.
            if let Some(live) = state.session_manager.get(&session_id).await {
                if blazer_core::session_manager::is_agent_live(&live) {
                    // Its uploads go with it: this path used to forward the
                    // text alone, so a picture sent from a tab that thought the
                    // agent was idle vanished without even a note.
                    let injected = mid_turn_text_for_live_agent(
                        state,
                        &session_id,
                        &live,
                        &content,
                        &attachment_ids,
                    )
                    .await?;
                    match live.injection_tx.send(injected) {
                        Ok(()) => {
                            info!(
                                session_id = %session_id,
                                "message for a session with a live agent: injected as a steer"
                            );
                            let _ = tx.send(WsMessage::Text(
                                serde_json::to_string(&ServerMessage::UserMessageInjected {
                                    session_id,
                                    content,
                                })?
                                .into(),
                            ));
                            return Ok(());
                        }
                        // The turn ended between the check and the send. Drop the
                        // stale handle and start a fresh agent below rather than
                        // losing the message.
                        Err(_) => {
                            state.session_manager.remove(&session_id).await;
                        }
                    }
                }
            }

            let mut store = open_session_store_for_turn(
                &session_store_dir,
                &session_id,
                valid_existing_project_slug(state, project.as_deref()).as_deref(),
            )?;
            // What this turn says about how the conversation is held. The web
            // writes it the moment a chip changes (`/api/sessions/:id/prefs`);
            // a client that only speaks turns — an older tab, or one that never
            // opens the selector — still leaves the conversation knowing its
            // pair and its mode, which is what the next device reads.
            if !ephemeral {
                let named = blazer_core::session::SessionPrefs {
                    provider_id: provider_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_string),
                    model: model
                        .as_deref()
                        .map(str::trim)
                        .filter(|model| !model.is_empty())
                        .map(str::to_string),
                    // The turn's own mode, not the resolved one: a research turn
                    // runs as `research`, which is a workload the chat's mode
                    // chip cannot send back.
                    mode: client_named_mode
                        .then(|| normalize_client_mode(mode.as_deref())),
                };
                let _ = store.append_prefs(&named);
            }
            if ephemeral {
                let _ = store.append_ephemeral_metadata(true);
                let _ =
                    blazer_core::remove_from_session_index_in_dir(&session_store_dir, &session_id);
            } else if let Some(slug) = valid_existing_project_slug(state, project.as_deref()) {
                // The web client often creates the session UUID before the first
                // turn, so the server does not enter the "generated session id"
                // branch above. Bind the resolved session id here as the common
                // path so F5/reconnect still groups it under the project — and
                // record its agent, which is what makes P15's fix hold: the next
                // turn reads it back from here when the message carries none.
                let _ = blazer_core::update_session_index_in_dir(
                    &session_store_dir,
                    &session_id,
                    Some(&slug),
                    None,
                    None,
                    agent_slug.as_deref(),
                );
            }
            let session_worktree_dir = worktrees_root.join("sessions").join(&session_id);
            if !session_worktree_dir.exists() {
                let _ = std::fs::create_dir_all(&session_worktree_dir);
            }

            // What this turn's model takes inside the message. Decided before
            // the agent is built so every uploaded file is routed once, and on
            // the pair the conversation runs on — not on the provider's default
            // model, which may be a text one.
            let turn_media = TurnMediaInputs::for_turn(&active_backend.config);

            let mut effective_attachment_ids = Vec::new();
            // Files the model receives natively: the bytes ride in the first
            // user message (an image, an audio clip, a video), which is what
            // makes it see them instead of reading their name.
            let mut native_media: Vec<blazer_common::llm::ImageAttachment> = Vec::new();
            for attachment_id in attachment_ids {
                let mut promoted_to_native = false;
                if turn_media.image || turn_media.audio || turn_media.video {
                    if let Ok(record) = load_session_file(
                        &worktrees_root,
                        &session_id,
                        crate::runner::project_scope_for_session(&state.config, &session_id)
                            .as_deref(),
                        &attachment_id,
                    )
                    .await
                    {
                        if turn_media.accepts(&record.kind) {
                            native_media.push(blazer_common::llm::ImageAttachment {
                                path: record.absolute_path,
                                mime_type: record.mime_type,
                            });
                            promoted_to_native = true;
                        }
                    }
                }
                if !promoted_to_native {
                    effective_attachment_ids.push(attachment_id);
                }
            }
            if !attachments.is_empty() {
                let upload_res = save_base64_uploads(
                    &worktrees_root,
                    &session_id,
                    crate::runner::project_scope_for_session(&state.config, &session_id).as_deref(),
                    attachments,
                )
                .await?;
                for att in upload_res.files {
                    if turn_media.accepts(&att.kind) {
                        // Embed directly in the LLM message; skip the attachment_context_note path.
                        native_media.push(blazer_common::llm::ImageAttachment {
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
                // A coder job clones, branches and pushes. With no project there
                // is no repository to do that in, and the folder the server was
                // started in is not an answer: the job is refused, in words the
                // web says in the reader's language.
                let Some(project_root) = turn_project_root.as_deref() else {
                    let _ = tx.send(WsMessage::Text(
                        serde_json::to_string(&coder_no_project_refusal(&session_id))?.into(),
                    ));
                    return Ok(());
                };
                ensure_autonomous_repo_context(
                    &state.config,
                    project_root,
                    &session_id,
                    &content,
                )
                .await?
            } else {
                None
            };

            let session_workspace_root =
                crate::files::session_workspace_dir(&worktrees_root, &session_id);
            // Ensure workspace subdirectories (attachments, artifacts, scratch, logs) exist
            let _ = crate::files::ensure_session_workspace(
                &worktrees_root,
                &session_id,
                crate::runner::project_scope_for_session(&state.config, &session_id).as_deref(),
            )
            .await;
            let restrict_web_chat = matches!(resolved_surface, ClientSurface::Web)
                && matches!(resolved_workload, PromptWorkload::Chat)
                && !config_designer_mode;
            let prompt_workspace_root = if restrict_web_chat {
                Some(session_workspace_root.as_path())
            } else {
                autonomous_repo_context
                    .as_ref()
                    .map(|ctx| ctx.repo_dir.as_path())
                    .or(turn_project_root.as_deref())
            };

            let (base_prompt, memory_prompt) = prompt_for(
                &state.config,
                resolved_surface,
                resolved_workload,
                PromptExecutionMode::Server,
                prompt_workspace_root,
                !restrict_web_chat,
            );
            let system_prompt = append_runtime_context(
                base_prompt,
                canvas_runtime_context(client_context.as_ref()),
            );
            // The agent's own words, then what the project has to read. In one
            // function because the trial run («Probar», `test_agent`) must send
            // this same prompt, or the person tests an agent they do not have.
            // Not for the agent designer: its turn carries no project, and it
            // has no knowledge tool to read a document with (P23).
            let mut system_prompt = if builder_mode || config_designer_mode {
                system_prompt
            } else {
                agentes::compose_agent_system_prompt(
                    system_prompt,
                    project_agent.as_ref(),
                    turn_project_root.as_deref(),
                )
            };

            if config_designer_mode {
                // Its own prompt (prompts/designer/config-designer.md) and
                // nothing else, for the same reason the agent designer has one:
                // the web chat's prompt advertises canvas, files and a sandbox
                // this session does not have, and the draft is a file it reads
                // with its tools, so nothing here changes between turns.
                system_prompt = blazer_core::agent::config_designer::system_prompt();
            } else if builder_mode {
                // The designer's own prompt (prompts/designer/agent-designer.md)
                // and NOTHING else. Not the web chat's: that one advertises
                // canvas, files and a sandbox the designer does not have, and
                // needed a section at the end telling it to ignore all of it
                // (P1). No skill is read from disk any more: the `agent-builder`
                // seed is gone. And no draft: it used to ride here, so the
                // prompt changed with it in almost every turn and the model
                // server re-read the whole conversation behind it (P2). The
                // draft is a file now, read with `get_agent_draft`.
                system_prompt = blazer_core::agent::designer::system_prompt();
            }

            // 06-12: where this conversation goes, said by the prompt and only
            // when it goes nowhere. A model of the person's own keeps the chat
            // and its logs on their server, and a model told nothing about that
            // reads a key in the conversation as one already leaked.
            if let Some(note) = local_provider_privacy_note(
                resolved_surface,
                resolved_workload,
                builder_mode || config_designer_mode,
                &active_backend.config.source,
            ) {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(note);
            }

            // Web chat: ensure an isolated runner workspace for this session (if a
            // runner is configured) so workspace_exec runs in the sidecar's jail.
            // Profile hint: if the (first) user message looks like document/PDF
            // work, create or re-profile the workspace as `docs` so md2pdf and
            // the docs guidance are available from the start.
            // ...but not for the agent designer: same surface, own workload, and
            // no workspace tool to use a jail with. A designer session used to
            // open one and leave it empty (P4).
            let runner_workspace = if turn_owns_workspace(
                resolved_surface,
                resolved_workload,
                builder_mode || config_designer_mode,
            ) {
                let bindings_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
                let profile_hint = runner::profile_hint_for_message(&content);
                runner::ensure_workspace_for_session(&session_id, &bindings_dir, profile_hint).await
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
                let atts = list_session_files(
                    &worktrees_dir,
                    &session_id,
                    crate::runner::project_scope_for_session(&state.config, &session_id).as_deref(),
                )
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
            // The manifest needs the run dir (owned) — build it here so the
            // borrows at the call site stay simple.
            let research_manifest_run = research_run_id.as_deref().map(|run_id| {
                (
                    run_id.to_string(),
                    research::run_dir(&session_store_dir, &session_id, run_id),
                )
            });
            let host_capabilities_manifest = if config_designer_mode {
                // Five tools and no more: read a page, probe the endpoint for
                // real, and write the draft three ways. Nothing here saves.
                blazer_core::agent::config_designer::manifest()
            } else if builder_mode {
                // A web session under the `designer` workload with exactly the
                // two draft tools: its own runtime is what keeps the generic
                // hint from reading it as a local agent (P5), and it is what
                // keeps both tools in the prompt (system_prompt.rs).
                blazer_core::agent::designer::manifest()
            } else {
                build_host_capabilities_manifest(
                    &state.config,
                    &backend_routes,
                    resolved_surface,
                    resolved_workload,
                    Some(&session_id),
                    // The project the client says this turn belongs to. An
                    // ephemeral session is not in the index, so without this a
                    // temporary chat inside a project was handed the generic
                    // workspace memory and told the user it had nothing saved.
                    valid_existing_project_slug(state, project.as_deref()).as_deref(),
                    runner_workspace
                        .as_ref()
                        .map(|r| (r.base_url.as_str(), r.workspace_id.as_str())),
                    runner_doc.as_deref(),
                    runner_consolidation.as_deref(),
                    attachments_catalog,
                    blocked_tools,
                    research_turn,
                    research_manifest_run
                        .as_ref()
                        .map(|(run_id, dir)| (run_id.as_str(), dir.as_path())),
                )
            };
            let host_capabilities_prompt_hint =
                build_host_capabilities_prompt_hint(&host_capabilities_manifest);
            let host_manifest_str = serde_json::to_string_pretty(&host_capabilities_manifest)?;
            // Compare two turns of a session in the log to find which part
            // broke the model server's prompt cache (29-11).
            tracing::info!(
                session = %session_id,
                parts = %crate::host_capabilities::prompt_fingerprint(&[
                    ("system", &system_prompt),
                    ("hint", &host_capabilities_prompt_hint),
                    ("manifest", &host_manifest_str),
                    ("memory", memory_prompt.as_deref().unwrap_or("")),
                ]),
                "web turn prompt parts"
            );

            let (injection_tx, injection_rx) = mpsc::unbounded_channel::<String>();
            // Messages the web queues mid-turn; shared by this turn's agent and
            // its handle, through which the web edits, holds or withdraws them.
            let injection_box = Arc::new(blazer_core::injection_box::InjectionBox::default());
            let (host_tx, host_rx) =
                mpsc::unbounded_channel::<blazer_core::protocol::HostMessage>();
            // The compaction waits for its own trigger on this channel, as the
            // TUI's `SubmitKind::Compact` does; the handle keeps the original.
            let host_tx_for_compaction = host_tx.clone();
            let workspace_dir = if restrict_web_chat {
                Some(session_workspace_root.clone())
            } else {
                autonomous_repo_context
                    .as_ref()
                    .map(|ctx| ctx.repo_dir.clone())
                    .or_else(|| turn_project_root.clone())
            };

            // The designer's draft lives here now, not in the browser: the tools
            // that change it run on this side, so `update_agent_draft` really
            // changes the agent, `get_agent_draft` reads the same copy back, and
            // the prompt no longer carries it (P2, P7, P17).
            let designer_desk: Option<std::sync::Arc<dyn blazer_core::tools::DesignerDesk>> =
                if builder_mode {
                    // Built with the three catalogues only the server has: the
                    // models it serves, the project's documents, and the agents
                    // the project already saved. Without them the designer
                    // guesses names, which is what it used to do (P6, P23).
                    let mut catalog = agent_draft::DesignerCatalog::default();
                    if let Ok(snapshot) = state.backend.snapshot().await {
                        catalog.models = agent_draft::catalog_models(&snapshot);
                    }
                    if let Some(slug) = project.as_deref() {
                        let project_dir = agentes::project_dir(state, slug);
                        catalog.documents = agent_draft::catalog_documents(&project_dir);
                        catalog.agents = agent_draft::catalog_agents(&project_dir);
                    }
                    Some(std::sync::Arc::new(
                        agent_draft::ServerDesignerDesk::new(
                            session_store_dir.clone(),
                            session_id.clone(),
                            state.live_sinks.clone(),
                        )
                        .with_catalog(catalog)
                        // `test_agent` runs the draft agent here, on the live
                        // server: it is the only place with the models, the
                        // project's knowledge and the tool list (DA3).
                        .with_probe(std::sync::Arc::new(agent_probe::ProbeSite {
                            state: std::sync::Arc::clone(&state),
                            project_slug: project.clone(),
                        })),
                    ))
                } else {
                    None
                };

            // The configuration designer's workbench: the two real files, this
            // session's draft folder, and the key the panel's secret field is
            // holding. `None` outside a config-designer turn, and the tools then
            // answer that this runtime has no configuration to change.
            let config_desk: Option<
                std::sync::Arc<blazer_core::agent::config_designer::Desk>,
            > = if config_designer_mode {
                config_designer::desk(&state, &session_id).map(std::sync::Arc::new)
            } else {
                None
            };

            // What the person typed by hand in «Configurar» reaches the designer
            // as a line at the END of this message, once, and never in the system
            // prompt: the prompt is the one thing the model server caches from
            // turn to turn (P2, DA2 task 5).
            let content = if config_designer_mode {
                // A key pasted into this chat is not the model's business: it
                // is taken out before the message is composed, and the hole
                // says where it belongs (lote 40, design §2). The session log
                // keeps the same text, so the repository has no second copy.
                config_designer::message_for_the_model(&content)
            } else if builder_mode {
                let note = match designer_desk.as_ref() {
                    Some(desk) => desk.take_manual_note().await.ok().flatten(),
                    None => None,
                };
                blazer_core::agent::draft::with_manual_note(&content, note.as_deref())
            } else {
                content
            };

            let mut builder = AgentBuilder::new()
                .main_provider(provider)
                // Every call this turn makes is the account's spend, so the book
                // can show each person their own.
                .account(account.map(|a| a.username.clone()))
                // The window the bar paints, through the one chain both share:
                // the person's per-model figure, a local endpoint's real
                // ceiling, models.dev, and the flat figure last. Reading the
                // declared pair alone compacted a 1M session at 90% of 262k
                // (live, 15-12).
                .context_window_tokens(
                    active_backend
                        .config
                        .context_window_tokens_for_active_model(&active_backend.id),
                )
                .output_reserve_tokens(
                    // Compaction RESERVE, not the output cap: when no output
                    // limit is declared anywhere (None = request omits
                    // max_tokens), the budget still reserves a concrete
                    // default so the trigger threshold stays well-defined.
                    active_backend
                        .config
                        .max_output_tokens_for_active_model()
                        .unwrap_or(blazer_common::llm::DEFAULT_MAX_OUTPUT_TOKENS)
                        as usize,
                )
                .session_store_dir(session_store_dir.clone())
                .workspace_root(crate::files::workspace_root_dir(&worktrees_root))
                // The file tools keep the shared root; plans and todos do not.
                .plans_scope(plans_scope_for_project(state, project.as_deref()))
                .tool_runtime_hint(host_capabilities_prompt_hint)
                .host_capabilities_manifest(host_manifest_str)
                .system_prompt(system_prompt)
                .session_id(session_id.clone())
                .with_ask_user_tool_enabled(true)
                // The web tab paints both shapes: a text drawing in a
                // fixed-width column and an HTML page inside an isolated
                // frame (decision 10.3).
                .with_ask_previews(vec![
                    blazer_common::ask::AskPreviewKind::Text,
                    blazer_common::ask::AskPreviewKind::Html,
                ])
                .search_keys(
                    state.backend.resolve_search_keys(
                        &state.config.tools,
                        &*state.search_tiers.read().await,
                    ),
                )
                .injection_receiver(injection_rx)
                .injection_box(Arc::clone(&injection_box))
                .injection_sender(injection_tx.clone())
                .host_message_receiver(host_rx)
                .permission_mode(permission_mode_for_client_mode(&resolved_mode))
                .user_generation(state.config.agent.generation.clone())
                // Every configured provider that is on, not only the ones some
                // profile happens to name. A profile that pins a model without
                // naming a provider resolves against the parent's own entry, and
                // a profile added while the server is running has one to find.
                // A provider switched off is not here (lote 163).
                .provider_catalog(state.config.agent_provider_catalog())
                // Lote 135d: donde `read_config` y `set_config` leen y escriben
                // los ajustes del servidor — `providers.json`, los tres stores y
                // `mcp.json`. Solo el chat de la web tiene uno: es la superficie
                // donde hay una persona delante para contestar la pregunta, y la
                // que corre sus herramientas aquí. Un trabajo del coder no lo
                // lleva, y por eso no ofrece las dos herramientas.
                .config_keys_desk(std::sync::Arc::new(config_desk::ServerDesk::new(
                    std::sync::Arc::clone(&state),
                )));
            if let Some(memory_prompt) = memory_prompt {
                builder = builder.memory_prompt(memory_prompt);
            }
            builder = match resolved_mode.as_str() {
                "auto" => builder.use_builtin_agent("build"),
                "plan" => builder.use_builtin_agent("plan"),
                "research" => {
                    // Substitute the hard budgets into the methodology prompt
                    // (`prompts/modes/deep_research.md` carries {max_tool_calls}).
                    // Settings are live-editable from the Deep Research tab.
                    let research_cfg = state.research_config.read().await.clone();
                    let settings = research::ResearchSettings::from_research(&research_cfg);
                    let definition =
                        blazer_core::builtin_agent_definition("research").map(|mut definition| {
                            definition.system_prompt = definition
                                .system_prompt
                                .replace("{max_tool_calls}", &settings.max_tool_calls.to_string());
                            definition
                        });
                    match definition {
                        Some(definition) => builder.agent_definition(definition),
                        None => builder.use_builtin_agent("research"),
                    }
                }
                "edit" => builder.permission_mode(PermissionMode::AcceptEdits),
                "ask" => builder.permission_mode(PermissionMode::Ask),
                _ => builder,
            };
            if let Some(ref agent) = project_agent {
                // The agent's own mode is the last word (decided 13-12-2026,
                // tanda A4): «perfil siempre overridea… hay una jerarquía de
                // mando». The chat's chip speaks before the factory default and
                // after the profile, so this line comes after the mode the
                // client named and after the builtin agent that matched it. A
                // profile that names no mode (`default`) leaves the chip in
                // charge, which is what `auto` means when nobody has chosen.
                if let Some(mode) = crate::profile_overrides_turn_mode(Some(agent)) {
                    builder = builder.permission_mode(mode);
                }
                builder = builder.profile_generation_override(agent.generation.clone());
                // P12: «Máx. pasos» was saved and never applied. The agent's own
                // ceiling now reaches the loop, after the mode's profile so the
                // agent's file is what wins. Two numbers from one: the batch cap
                // (what the builder always offered) and the turn's own ceiling,
                // which is the one that can keep the promise, because the batch
                // cap is refilled by the outer loop while the context has room.
                if let Some(steps) = agentes::agent_step_ceiling(Some(agent)) {
                    builder = builder.max_iterations(steps).turn_call_ceiling(Some(steps));
                }
            }
            // Applied after the agent profile so the turn wins: effort used to be
            // a property of the model shared by every surface, which meant the
            // web changing it also changed it for the TUI and for every
            // sub-agent. `None` leaves the model-wide setting untouched.
            if let Some(effort) = reasoning_effort
                .as_deref()
                .map(str::trim)
                .filter(|effort| !effort.is_empty())
            {
                builder = builder.profile_generation_override(
                    blazer_core::agent_profile::GenerationConfig {
                        reasoning_effort: Some(effort.to_string()),
                        ..Default::default()
                    },
                );
            }
            // Wire model/provider metadata for JSONL persistence
            if let Some(ref mn) = active_backend.config.model_name {
                builder = builder.model_name(mn.clone());
            }
            builder = builder.provider_id(active_backend.id.clone());
            // Tool-calling mode resolved for (active provider, active model):
            // catalog per-model override > TOML default > Auto+catalog flag > text.
            builder = builder.tool_mode(active_backend.config.tool_mode_for_active_model());
            // The designer's two draft tools run here from now on. Everything
            // else keeps the DA1 answer, which is all a runtime with no project
            // and no catalogue can honestly say.
            if let Some(desk) = designer_desk.clone() {
                builder = builder.designer_desk(desk);
            }
            // The configuration designer's four tools (the fifth, `web_fetch`,
            // is the server's already) run against the two files and the key in
            // the panel's field.
            if let Some(desk) = config_desk.clone() {
                builder = builder.config_desk(desk);
            }
            // Enable ImageAnalysis only when the vision route explicitly supports vision
            // AND the main agent model does NOT have native vision (or a dedicated vision
            // provider is configured). If the agent already handles images natively there
            // is no need for the separate tool endpoint. One condition, shared with
            // the attachment note (files.rs) so the two can never disagree.
            if backend_routes.image_analysis_available() {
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
            // The LIVE switch, not `state.config.agent.skills_enabled`: the
            // settings modal writes it, and the agent is built per turn, so
            // reading it here is what makes the toggle land on the next turn.
            builder = builder.skills_enabled(if builder_mode || config_designer_mode {
                false
            } else {
                *state.skills_enabled.read().await
            });
            // The same switch, live: the prompt an already-started conversation
            // carries is frozen at its first build, and this is what decides
            // whether a load is refused now (decided 11-12-2026).
            builder = builder.skills_allowed(if builder_mode || config_designer_mode {
                false
            } else {
                *state.skills_enabled.read().await
            });
            // Independent of skills_enabled (and NOT forced off in builder
            // mode): this only gates the read-only Claude Code source.
            builder =
                builder.claude_code_skills_enabled(state.config.agent.claude_code_skills_enabled);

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
            // The MCP servers of this turn: the server's own, plus what the
            // session's project brings (lote 4 of the 01-12 design, task 4). A
            // name both sides have is the project's: it is the one the person
            // working there is looking at.
            let project_mcp: Option<Arc<dyn blazer_core::agent::McpToolExecutor>> = match
                turn_project_root.as_deref()
            {
                Some(root) => state
                    .project_mcp
                    .for_project(root)
                    .await
                    .map(|manager| manager as Arc<dyn blazer_core::agent::McpToolExecutor>),
                None => None,
            };
            let server_mcp: Option<Arc<dyn blazer_core::agent::McpToolExecutor>> =
                state.mcp_manager.read().await.clone().map(|manager| {
                    manager as Arc<dyn blazer_core::agent::McpToolExecutor>
                });
            if let Some(executor) =
                blazer_core::agent::CompositeMcpExecutor::of(project_mcp, server_mcp)
            {
                builder = builder.mcp_executor(executor.clone());
                // The agent of a web session is rebuilt on every turn, so its
                // prompt already names the servers it was built with: the
                // hook starts from "already told" and only reports changes
                // (lote 148).
                builder = builder.with_hook(Arc::new(McpDetectionHook::already_told(executor)));
            }

            let resolved_context_window = active_backend
                .config
                .context_window_tokens_for_active_model(&active_backend.id);
            let requested_key = (
                active_backend.id.clone(),
                active_backend.config.model_name.clone().unwrap_or_default(),
                resolved_context_window,
            );
            if let Some(existing) = state.session_manager.get(&session_id).await {
                if blazer_core::session_manager::should_rebuild_agent(
                    (
                        &existing.built_with.0,
                        &existing.built_with.1,
                        existing.built_with.2,
                    ),
                    (&requested_key.0, &requested_key.1, requested_key.2),
                ) {
                    existing.cancel.cancel();
                    state.session_manager.remove(&session_id).await;
                }
            }

            let agent_cancel = CancellationToken::new();
            let displaced = state
                .session_manager
                .insert(AgentHandle {
                    injection_tx: injection_tx.clone(),
                    injection_box: Arc::clone(&injection_box),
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
                        resolved_context_window,
                    ),
                })
                .await;
            // Registering this handle cancelled the previous one (see
            // `SessionManager::insert`): one conversation, one generation, even
            // if something reconnected or double-sent. A handle that is still
            // registered when a turn ends is removed by the forwarding task, so
            // one coming back here means a turn arrived for a session that was
            // still answering — worth a line, since until 30-11 it left both
            // running on the provider and neither was cancelled.
            if let Some(previous) = displaced {
                tracing::warn!(
                    session_id = %previous.session_id,
                    "a turn was registered while the previous generation was still live; it has been cancelled"
                );
            }
            // Server-hosted core: give knowledge_search direct RAG access for this project.
            if let Some(engine) = crate::agentes::rag_engine_for(&state).await {
                builder = builder.knowledge_search(std::sync::Arc::new(
                    crate::knowledge_search_impl::ServerKnowledgeSearch::new(
                        engine,
                        crate::agentes::projects_root(&state),
                    ),
                ));
            }
            if let Some(ref proj_root) = turn_project_root {
                let slug = proj_root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("default")
                    .to_string();
                builder = builder.project_slug(slug);
            }
            // P4: in `auto`, High-risk actions are judged by the cheap decision
            // model behind the `decision` route. No route configured means no
            // injection at all — the person is asked exactly as before.
            let mut builder = builder.cancel_token(agent_cancel);
            if let Some(reviewer) =
                decision_handlers::DecisionReviewer::for_backend(&state.backend).await
            {
                builder = builder.action_reviewer(reviewer);
            }
            let agent = builder.build(agent_tx)?;
            // The host's own mid-turn notes (Deep Research's reviewer, its stop
            // notice, its query plan) go on the RUNTIME's channel, not on the
            // one the human's mid-turn messages use. Same delivery; what
            // changes is that the session records who wrote the turn, so a
            // client stops painting the reviewer with the user's name.
            let runtime_injection_tx = agent.runtime_injection_sender();
            // `display_content` is the user's own text — what the transcript shows.
            // `full_content` may additionally carry the (invisible) attachment context
            // note that only the model should see. Keep them separate so the injected
            // text never lands in the visible/persisted user turn (any surface).
            let display_content = content.clone();
            let research_question = content.clone();
            let mut full_content = content;
            if !effective_attachment_ids.is_empty() {
                if let Some(note) = attachment_context_note(
                    &worktrees_root,
                    &session_id,
                    crate::runner::project_scope_for_session(&state.config, &session_id).as_deref(),
                    &effective_attachment_ids,
                    runner_workspace.is_some(),
                    backend_routes.image_analysis_available(),
                    &state.config.pdf,
                )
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

            if compact {
                // The agent is built exactly as a turn's, so the summary is
                // asked of the session's own model (or of the compaction slot,
                // when the builder resolved one) on the conversation's own
                // prefix — the same call the automatic rung makes. Then the
                // manual compaction runs instead of a turn, and nothing of it
                // is written as a message from the person.
                let session_mgr = Arc::clone(&state.session_manager);
                let sid = session_id.clone();
                tokio::spawn(async move {
                    let mut agent = agent;
                    let _ = host_tx_for_compaction
                        .send(blazer_core::protocol::HostMessage::Compact);
                    if let Err(error) = agent.run_manual_compaction().await {
                        warn!(%error, "manual compaction failed");
                    }
                    session_mgr.remove(&sid).await;
                });
            } else {
                let session_mgr = Arc::clone(&state.session_manager);
                let sid = session_id.clone();
                // Lote 147: a turn whose loop returns an error used to end with
                // one line in the log and NOTHING on screen — no answer, no
                // frame, and the tab kept waiting. The error is delivered to
                // whoever watches the session, with a key the chat translates,
                // so the message can be sent again.
                let sinks = state.live_sinks.clone();
                let error_tx = tx.clone();
                tokio::spawn(async move {
                    let mut agent = agent;
                    // The turn's own task is watched (21.3). A panic inside it
                    // used to take the task down with NOTHING on the wire — no
                    // end and no error — so the tab kept the reply open and
                    // could not tell whether the turn was still going. It is
                    // caught here: the tab gets a failed turn it can resend,
                    // worded by its own `code`.
                    let turn = std::panic::AssertUnwindSafe(async {
                        if native_media.is_empty() {
                            agent
                                .run_autonomous_loop_with_display(full_content, display_content)
                                .await
                        } else {
                            agent
                                .run_with_images_with_display(
                                    full_content,
                                    display_content,
                                    native_media,
                                    // The upload handler already wrote the entry.
                                    blazer_core::agent::AttachmentRecord::AlreadyWritten,
                                )
                                .await
                        }
                    });
                    match watched_turn(turn).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => {
                            warn!("Agent execution failed: {}", e);
                            let frame = ServerMessage::Error {
                                message: format!("The turn could not be completed: {e}"),
                                session_id: sid.clone(),
                                code: Some("turn_failed".to_string()),
                            };
                            let _ = sinks.deliver(&sid, &frame, &error_tx).await;
                        }
                        Err(detail) => {
                            // A log line, not the person's answer: the tab is
                            // told the turn was cut by an internal fault, in
                            // its own words (`turn_crashed`).
                            tracing::error!(%detail, session_id = %sid, "the turn's task panicked");
                            let frame = turn_crashed_frame(&sid, &detail);
                            let _ = sinks.deliver(&sid, &frame, &error_tx).await;
                        }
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
            // Deep Research run tracker: owns the card lifecycle (plan gate →
            // running phases → done + report.md) from the agent's tool traffic.
            let research_settings = {
                let research_cfg = state.research_config.read().await.clone();
                research::ResearchSettings::from_research(&research_cfg)
            };
            let research_tracker = research_run_id.as_ref().map(|run_id| {
                let mut tracker = research::RunTracker::new(
                    run_id.clone(),
                    research::run_dir(&session_store_dir, &session_id, run_id),
                    research_settings.clone(),
                );
                // The user's question is the reviewer's `{question}` (spec §B9).
                tracker.set_question(&research_question);
                tracker
            });

            // This connection owns the session's stream until another claims it.
            state.live_sinks.bind(&session_id, tx.clone()).await;

            // When this turn started: how long it took is what «tarea larga»
            // means, and only the notices of decision 6.4 care (lote 211).
            let turn_started = std::time::Instant::now();

            tokio::spawn(async move {
                let mut research_tracker = research_tracker;
                'turn: while let Some(agent_msg) = agent_rx.recv().await {
                    let sid = session_id_c.clone();
                    // Resolved per message, never captured: the tab watching
                    // this run may not be the tab that started it.
                    let tx_c = state_c
                        .live_sinks
                        .sender_for(&sid)
                        .await
                        .unwrap_or_else(|| tx_c.clone());
                    // Deep Research: status events derived from the run's tool
                    // traffic (no extra model cost), plus the plan-gate ask
                    // reshaping (accept/reject — spec §B5.2).
                    let mut research_events: Vec<ServerMessage> = Vec::new();
                    let mut gate_options: Option<Vec<String>> = None;
                    if let Some(tracker) = research_tracker.as_mut() {
                        match &agent_msg {
                            AgentMessage::ToolRequest {
                                tool_id,
                                tool_name,
                                args,
                                ..
                            } => {
                                research_events = tracker.on_tool_request(tool_id, tool_name, args)
                            }
                            AgentMessage::ToolCompleted { tool_id, result, .. } => {
                                research_events = tracker.on_tool_completed(tool_id, &result.output)
                            }
                            AgentMessage::ResponseChunk(content) => tracker.on_chunk(content),
                            AgentMessage::ThinkingChunk(content) => tracker.on_thinking(content),
                            AgentMessage::NewGeneration {
                                discards_previous, ..
                            } => tracker.on_new_generation(*discards_previous),
                            AgentMessage::ResponseComplete { .. } => tracker.on_response_complete(),
                            AgentMessage::AskUserQuestion {
                                question, options, ..
                            } => {
                                // The ask carries no tool id, so the tracker
                                // names the call it is blocking on: only
                                // `propose_plan` is the gate.
                                let asking = tracker.asking_tool().to_string();
                                let (reshaped, events) = tracker.on_ask(&asking, question, options);
                                gate_options = Some(reshaped);
                                research_events.extend(events);
                            }
                            _ => {}
                        }

                        // Reviewer at gap-check (spec §B9): a round of searches
                        // completed. Fired exactly once per round; every failure
                        // degrades to a logged warning and the run continues.
                        if tracker.reviewer_due() {
                            tracker.mark_review_fired();
                            let backend = state_c.backend.clone();
                            let settings = tracker.settings.clone();
                            let session_handle = active_backend.clone();
                            let (question, plan, run_dir) = {
                                let (q, p, d) = tracker.reviewer_input();
                                (q.to_string(), p.to_string(), d.to_path_buf())
                            };
                            let injection = runtime_injection_tx.clone();
                            tokio::spawn(async move {
                                match research::run_reviewer(
                                    &backend,
                                    &settings,
                                    &session_handle,
                                    &question,
                                    &plan,
                                    &run_dir,
                                )
                                .await
                                {
                                    Some(feedback) => {
                                        let note = format!(
                                            "[feedback del revisor]\n{feedback}\n\nEl revisor señala lagunas de cobertura — trátalas como órdenes para la siguiente ronda."
                                        );
                                        let _ = injection.send(note);
                                    }
                                    None => {}
                                }
                            });
                        }

                        // A round that searched and registered no new citation
                        // has stopped learning: more of the same will not help.
                        // Injected as a nudge rather than a hard stop — the
                        // agent may still have reading to do on what it found.
                        if tracker.round_added_nothing() {
                            let _ = runtime_injection_tx.send(
                                "[parada] La última ronda de búsquedas no aportó ninguna fuente nueva. \
                                 Deja de buscar: escribe el informe con lo que tienes y di claramente \
                                 qué preguntas no se pueden responder con fuentes públicas."
                                    .to_string(),
                            );
                        }

                        // Query planning by the searcher specialist. Short,
                        // single-job prompts beat one long instruction that
                        // does everything passably — and this one can point at
                        // a cheap model. Failure is silent: the orchestrator
                        // plans its own queries, so a helper that cannot be
                        // reached slows the research without stopping it.
                        if tracker.searcher_due() {
                            tracker.mark_searcher_fired();
                            let backend = state_c.backend.clone();
                            let settings = tracker.settings.clone();
                            let session_handle = active_backend.clone();
                            let (question, plan, _dir) = {
                                let (q, p, d) = tracker.reviewer_input();
                                (q.to_string(), p.to_string(), d.to_path_buf())
                            };
                            let injection = runtime_injection_tx.clone();
                            tokio::spawn(async move {
                                if let Some(batches) = research::run_searcher(
                                    &backend,
                                    &settings,
                                    &session_handle,
                                    &question,
                                    &plan,
                                )
                                .await
                                {
                                    let rendered = batches
                                        .iter()
                                        .enumerate()
                                        .map(|(i, batch)| {
                                            format!("Tanda {}: {}", i + 1, batch.join(" · "))
                                        })
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    let _ = injection.send(format!(
                                        "[plan de búsqueda]\n{rendered}\n\nUsa estas consultas en \
                                         `web_search` (puedes pasar varias a la vez en `queries`), \
                                         de arriba abajo."
                                    ));
                                }
                            });
                        }

                        // Snapshot compaction when the budget runs out (spec §B8):
                        // the curator organizes findings+evidence into state.md.
                        if tracker.snapshot_due() {
                            tracker.mark_snapshot_fired();
                            let backend = state_c.backend.clone();
                            let settings = tracker.settings.clone();
                            let session_handle = active_backend.clone();
                            let (plan, run_dir) = {
                                let (_q, p, d) = tracker.reviewer_input();
                                (p.to_string(), d.to_path_buf())
                            };
                            let injection = runtime_injection_tx.clone();
                            tokio::spawn(async move {
                                match research::run_curator_snapshot(
                                    &backend,
                                    &settings,
                                    &session_handle,
                                    &plan,
                                    &run_dir,
                                )
                                .await
                                {
                                    Some(_state) => {
                                        let _ = injection.send(
                                            "El curador ha compactado los hallazgos en state.md — continúa desde ese estado."
                                                .to_string(),
                                        );
                                    }
                                    None => {}
                                }
                            });
                        }
                    }
                    // Whether this surface runs tools is a property of the
                    // session, not of the message, so it is asked once and
                    // handed to the translation.
                    let client_runs = state_c
                        .session_manager
                        .get(&sid)
                        .await
                        .as_ref()
                        .map_or(false, |handle| handle.client_executes_tools);
                    // A call that surface runs itself goes out before this
                    // run's own side events, and is not written again below.
                    let client_runs_this = matches!(
                        &agent_msg,
                        AgentMessage::ToolRequest { tool_name, .. }
                            if client_runs && !blazer_core::wire::is_server_side_tool(tool_name)
                    );
                    let mut steps = blazer_core::wire::translate_agent_message(
                        &blazer_core::wire::WireContext {
                            session_id: &sid,
                            client_runs_tools: client_runs,
                            ask_id: None,
                            ask_options: gate_options.take(),
                        },
                        agent_msg,
                    );
                    // A sentence the chat has words of its own for (`/compact`
                    // with nothing to shrink) travels with its key, so the tab
                    // says it in the reader's language instead of showing the
                    // core's English.
                    for step in &mut steps {
                        if let ServerMessage::Error { message, code, .. } = step {
                            if let Some(key) = chat_error_code(message) {
                                *code = Some(key.to_string());
                            }
                        }
                    }
                    // A step that needs the person, or that ends the turn, is
                    // also worth a notice on the devices that are not this tab
                    // — if the person asked for it and if it is one of the
                    // three categories of decision 6.4. The presence check
                    // keeps it quiet where the session is already on screen,
                    // and a failed push never reaches here.
                    for step in &steps {
                        let Some(reason) = push_reason_for_step(step) else {
                            continue;
                        };
                        let notifier = state_c.push.notifier();
                        let config = state_c.config.clone();
                        let session = session_id_c.clone();
                        let surface = resolved_surface;
                        let long = turn_started.elapsed()
                            >= std::time::Duration::from_secs(notifier.long_task_seconds().await as u64);
                        tokio::spawn(async move {
                            let title = session_title_for_notice(&config, surface, &session);
                            let mut event = crate::push::PushEvent::chat(&session, &title, reason);
                            if long {
                                event = event.long();
                            }
                            // A permission or a question waits 15 s with nobody
                            // in front of it before it is worth a notice, and
                            // an ask answered in the meantime is never sent.
                            if matches!(
                                event.reason,
                                crate::push::PushReason::Permission { .. }
                                    | crate::push::PushReason::Answer
                            ) {
                                notifier.notify_after(event, crate::push::ASK_GRACE);
                            } else {
                                notifier.notify_in_background(event);
                            }
                        });
                    }
                    if client_runs_this {
                        for step in steps.drain(..) {
                            match serde_json::to_string(&step) {
                                Ok(json) => {
                                    let _ = tx_c.send(WsMessage::Text(json.into()));
                                }
                                Err(e) => {
                                    warn!("Failed to serialize ToolRequest: {}", e);
                                    break 'turn;
                                }
                            }
                        }
                    }

                    // Deep Research card events ride ahead of the event that
                    // produced them (the plan card precedes its gate ask). Every
                    // device watching this conversation gets them, not only the
                    // one that started the turn: the card is the run's state,
                    // and the machine that opened the chat mid-run drew nothing.
                    for mut event in research_events {
                        if let ServerMessage::ResearchCard(card) = &mut event {
                            card.session_id = session_id_c.clone();
                        }
                        if let Err(e) = state_c
                            .live_sinks
                            .broadcast(&session_id_c, &event, &tx_c)
                            .await
                        {
                            warn!("Failed to serialize a research event: {}", e);
                        }
                    }

                    for m in steps {
                        // A chat started as temporary may have been saved while
                        // this turn ran, so ask the transcript, not the flag
                        // the turn began with.
                        let should_refresh_session_metadata =
                            matches!(m, ServerMessage::Done { .. })
                                && (!ephemeral
                                    || !session_is_ephemeral(
                                        &sessions_dir_for_surface(
                                            &state_c.config,
                                            Some(resolved_surface),
                                        ),
                                        &session_id_c,
                                    ));
                        // NOTE: do NOT break on Done. The post-turn skill reflection is
                        // spawned and may emit a SkillNotice AFTER Done; it keeps a clone
                        // of the agent's event_tx, so agent_rx stays open until it finishes,
                        // then closes and ends this loop. `should_refresh_session_metadata`
                        // still fires on Done (below). Only a hard Error abandons the stream.
                        let is_terminal = matches!(m, ServerMessage::Error { .. });
                        // One call: whoever watches and what has been written
                        // are read together, so a tab that reloads right now is
                        // caught up on this step or receives it as a chunk —
                        // never both, never neither.
                        if let Err(e) = state_c.live_sinks.deliver(&session_id_c, &m, &tx_c).await
                        {
                            warn!("Failed to serialize agent message: {}", e);
                            break 'turn;
                        }

                        // The done card follows the Done message: report.md is
                        // persisted first, then the client flips the card.
                        if should_refresh_session_metadata {
                            if let Some(tracker) = research_tracker.as_mut() {
                                for mut event in tracker.on_done(&session_id_c) {
                                    if let ServerMessage::ResearchCard(card) = &mut event {
                                        card.session_id = session_id_c.clone();
                                    }
                                    if let Ok(json) = serde_json::to_string(&event) {
                                        let _ = tx_c.send(WsMessage::Text(json.into()));
                                    }
                                }
                            }
                        }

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
                                if let Ok(Some((session, _))) =
                                    load_protocol_session_with_index_workspace(
                                        &sessions_dir_for_surface(
                                            &inner_state.config,
                                            Some(resolved_surface),
                                        ),
                                        &inner_sid,
                                    )
                                {
                                    // To every device watching: the title is the
                                    // same news in all of them.
                                    let _ = inner_state
                                        .live_sinks
                                        .broadcast(
                                            &inner_sid,
                                            &ServerMessage::SessionUpdated { session },
                                            &inner_tx,
                                        )
                                        .await;
                                }
                            });
                        }
                        if is_terminal {
                            break 'turn;
                        }
                    }
                }
                // The run is over: nothing more will be sent for this session,
                // so there is nothing left to catch up on — the transcript has
                // the reply. Whoever is still watching stays watching, or the
                // next turn started from another device would reach only that
                // device.
                state_c.live_sinks.settle(&session_id_c).await;
                state_c.session_manager.remove(&session_id_c).await;
            });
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
                                    id: Some(user.id),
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

/// Relay one job's progress feed to the tab that asked for it, and say how it
/// ended: `[ask:…]` also wakes the person's other tabs, and the last frame is
/// the terminal state (done, error, or stopped).
///
/// Shared by the launch and the resume (lote 193): the two differ in what starts
/// the job, not in what the tab watching it needs to hear.
fn spawn_coder_progress_forwarder(
    tx: tokio::sync::mpsc::UnboundedSender<WsMessage>,
    state: Arc<AppState>,
    job_id: String,
    session_id: String,
    agent_branch: String,
    mut progress_rx: tokio::sync::broadcast::Receiver<String>,
) {
    tokio::spawn(async move {
        loop {
            match progress_rx.recv().await {
                Ok(message) => {
                    // An agent that stops to ask is waiting on its person: tell
                    // the tabs that are not looking at this job.
                    if message.starts_with("[ask:") {
                        let job = state
                            .coder_manager
                            .jobs
                            .read()
                            .await
                            .get(&job_id)
                            .cloned();
                        if let Some(job) = job {
                            let title = if job.task.trim().is_empty() {
                                job.repo.clone()
                            } else {
                                job.task.clone()
                            };
                            state.push.notifier().notify_in_background(
                                crate::push::PushEvent::coder(
                                    &job.id,
                                    &title,
                                    crate::push::PushReason::Answer,
                                ),
                            );
                        }
                    }
                    let _ = tx.send(WsMessage::Text(
                        serde_json::to_string(&ServerMessage::CoderJobProgress {
                            session_id: session_id.clone(),
                            job_id: job_id.clone(),
                            step: String::new(),
                            message,
                        })
                        .unwrap_or_default()
                        .into(),
                    ));
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    // Job task finished — read final status
                    let job = state
                        .coder_manager
                        .jobs
                        .read()
                        .await
                        .get(&job_id)
                        .cloned();
                    let status = job.as_ref().map(|j| j.status.clone());
                    if matches!(&status, Some(coder::CoderJobStatus::Done { .. })) {
                        if let Some(job) = &job {
                            let title = if job.task.trim().is_empty() {
                                job.repo.clone()
                            } else {
                                job.task.clone()
                            };
                            state.push.notifier().notify_in_background(
                                crate::push::PushEvent::coder(
                                    &job.id,
                                    &title,
                                    crate::push::PushReason::Done,
                                ),
                            );
                        }
                    }
                    match status {
                        Some(coder::CoderJobStatus::Done { pr_url }) => {
                            let _ = tx.send(WsMessage::Text(
                                serde_json::to_string(&ServerMessage::CoderJobDone {
                                    session_id,
                                    job_id,
                                    pr_url,
                                    branch: agent_branch,
                                })
                                .unwrap_or_default()
                                .into(),
                            ));
                        }
                        Some(coder::CoderJobStatus::Error { message, code }) => {
                            let _ = tx.send(WsMessage::Text(
                                serde_json::to_string(&ServerMessage::CoderJobError {
                                    session_id,
                                    job_id,
                                    message,
                                    code,
                                })
                                .unwrap_or_default()
                                .into(),
                            ));
                        }
                        Some(coder::CoderJobStatus::Cancelled) => {
                            // User stopped it. Terminal but not an error and not
                            // a PR — flip the UI out of "running" (the
                            // "[stopped]" progress line already explained what
                            // happened).
                            let _ = tx.send(WsMessage::Text(
                                serde_json::to_string(&ServerMessage::CoderJobDone {
                                    session_id,
                                    job_id,
                                    pr_url: None,
                                    branch: agent_branch,
                                })
                                .unwrap_or_default()
                                .into(),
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

async fn list_coder_jobs_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let jobs = state.coder_manager.jobs.read().await;
    let session_dir = sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
    let mut jobs_list: Vec<_> = jobs.values().cloned().collect();
    jobs_list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let list: Vec<_> = jobs_list
        .into_iter()
        .map(|job| coder_job_api_value(job, &session_dir))
        .collect();
    axum::Json(serde_json::json!({ "jobs": list }))
}

/// `GET /api/research/{session_id}/cards` — the finished research cards of
/// one conversation, oldest first (`[]` when there are none).
///
/// The id arrives from a client, so it passes the same gate
/// `run_dir_for_client_ids` applies before it ever becomes a path. The
/// sessions dir resolves per surface exactly like the one the turn used when
/// it created the run: these runs belong to the web chat.
async fn research_cards_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let dir = sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
    match research::saved_cards_for_client(&dir, session_id.trim()) {
        Some(cards) => axum::Json(cards).into_response(),
        None => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "invalid session id" })),
        )
            .into_response(),
    }
}

async fn get_coder_job_handler(
    axum::extract::Path(id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let jobs = state.coder_manager.jobs.read().await;
    match jobs.get(&id) {
        Some(job) => {
            let session_dir = sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
            axum::Json(coder_job_api_value(job.clone(), &session_dir)).into_response()
        }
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
        drop(jobs);
        if let Err(e) = state.coder_manager.persist_snapshot().await {
            warn!("failed to persist coder jobs after cancel: {e}");
        }
        StatusCode::OK.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn delete_coder_job_handler(
    axum::extract::Path(id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.coder_manager.delete_job(&id).await {
        Ok(true) => StatusCode::OK.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// `POST /api/coder/jobs/{id}/resume`: continue a stopped job on its own branch,
/// workspace and conversation (lote 193).
///
/// A resume that cannot start is a `409` with the key of what went wrong — the
/// workspace is gone, the job is not stopped — because the caller's next move
/// depends on which of the two it is.
async fn resume_coder_job_handler(
    axum::extract::Path(id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match coder::resume_coder_job(Arc::clone(&state), &id).await {
        Ok(_progress_rx) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "resumed": id })),
        )
            .into_response(),
        Err(refusal) => (
            if refusal.code == coder::CODER_JOB_NOT_FOUND {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::CONFLICT
            },
            axum::Json(serde_json::json!({
                "error": refusal.message,
                "code": refusal.code,
            })),
        )
            .into_response(),
    }
}

fn coder_job_api_value(job: coder::CoderJob, session_dir: &std::path::Path) -> serde_json::Value {
    let mut value = serde_json::to_value(&job).unwrap_or_else(|_| serde_json::json!({}));
    // The question the job is blocked on, in the spelling the surface reads
    // (like `agentMessages` next to it). A tab that reloads has no memory of
    // it; without it the answer went out as a clarification and the agent kept
    // waiting (2026-11-30, capture 21).
    let pending_question = job.pending_question.clone();
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "agentMessages".to_string(),
            serde_json::json!(coder_agent_messages_from_session(
                session_dir,
                &job.session_id
            )),
        );
        object.insert(
            "pendingQuestion".to_string(),
            serde_json::json!(pending_question),
        );
    }
    value
}

fn coder_agent_messages_from_session(
    session_dir: &std::path::Path,
    session_id: &str,
) -> Vec<String> {
    let Ok(entries) = blazer_core::load_session_chain(session_dir, session_id) else {
        return Vec::new();
    };
    let mut messages = Vec::new();
    for entry in entries {
        match entry {
            blazer_core::SessionEntry::Assistant {
                content, thinking, ..
            } => {
                if let Some(thinking) = thinking
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                {
                    messages.push(format!("<think>{thinking}</think>"));
                }
                let content = content.trim();
                if !content.is_empty() {
                    messages.push(content.to_string());
                }
            }
            blazer_core::SessionEntry::ToolCall { name, args, .. } => {
                // Carry the raw call args along so the frontend can render the
                // same rich "description — detail" summary the main chat shows
                // (see web/src/lib/toolArgs.ts::formatToolArgsSummary). Omit the
                // suffix entirely when there's nothing meaningful to show, so we
                // don't ship a bare "null"/"{}" that the client would have to
                // special-case.
                let args_str = match &args {
                    serde_json::Value::Null => String::new(),
                    serde_json::Value::Object(map) if map.is_empty() => String::new(),
                    other => serde_json::to_string(other).unwrap_or_default(),
                };
                if args_str.is_empty() {
                    messages.push(format!("[tool:{name}]"));
                } else {
                    messages.push(format!("[tool:{name}] {args_str}"));
                }
            }
            // Reload counterpart of the live `[compacted:...]` the drain
            // loop in coder.rs sends while a job runs (design point E) — a
            // finished job's log, re-read from disk, must show the same
            // marker instead of silently dropping it as this arm used to.
            // Legacy entries with no report have no rung to name, so they
            // are skipped rather than guessed at.
            blazer_core::SessionEntry::Compaction {
                report: Some(report),
                ..
            } => {
                let rung = match report.rung {
                    blazer_core::CompactionLevel::Auto => "auto",
                    blazer_core::CompactionLevel::Micro => "micro",
                    blazer_core::CompactionLevel::Emergency => "emergency",
                };
                messages.push(format!(
                    "[compacted:{}:{}:{}]",
                    rung, report.tokens_before, report.tokens_after
                ));
            }
            _ => {}
        }
    }
    messages
}

/// ONE env-var lock for this binary's tests.
///
/// The binary and the library are separate test executables, so they cannot
/// share a lock (process env never crosses processes) — but every module of
/// THIS binary can, and must: `BLAZER_ROUTES_FILE`, `BLAZER_AUTH_FILE` and
/// `BLAZER_PROVIDERS_FILE` are process-global, and a lock per module looks like
/// serialization while serializing nothing. `lib.rs`'s `backend::tests` own the
/// equivalent for the library's own tests.
#[cfg(test)]
pub(crate) mod test_env {
    use std::sync::{Mutex, OnceLock};

    pub(crate) fn env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }
}

#[cfg(test)]
mod injection_plan_tests {
    use super::{injection_plan, InjectionPlan};
    use blazer_common::protocol::InjectionDelivery;

    // Lote 192: the three kinds the TUI has, and what the server does with
    // each. Enter's queue waits for the end of the turn and cuts nothing; «ya»
    // is read at the next safe point and cuts nothing; the redirect cuts the
    // call in flight and its text is read as a direction change.
    #[test]
    fn each_of_the_three_kinds_asks_for_its_own_delivery() {
        assert_eq!(
            injection_plan(Some(InjectionDelivery::Queue), false),
            InjectionPlan {
                after_turn: true,
                steer: false,
                hurry: false
            }
        );
        assert_eq!(
            injection_plan(Some(InjectionDelivery::Now), false),
            InjectionPlan {
                after_turn: false,
                steer: false,
                hurry: false
            }
        );
        assert_eq!(
            injection_plan(Some(InjectionDelivery::Steer), false),
            InjectionPlan {
                after_turn: false,
                steer: true,
                hurry: true
            }
        );
    }

    // A client from before the three kinds only sends `steer`, and it means
    // exactly what it meant: the third one.
    #[test]
    fn an_old_client_keeps_its_meaning() {
        assert_eq!(
            injection_plan(None, true),
            injection_plan(Some(InjectionDelivery::Steer), false)
        );
        assert_eq!(
            injection_plan(None, false),
            injection_plan(Some(InjectionDelivery::Now), false)
        );
    }

    // The kind named in the frame wins over the old switch: a web that sends
    // both (`steer: false` with `delivery: "queue"`) is asking for the queue.
    #[test]
    fn the_named_kind_wins_over_the_old_switch() {
        assert!(injection_plan(Some(InjectionDelivery::Queue), true).after_turn);
        assert!(!injection_plan(Some(InjectionDelivery::Now), true).steer);
    }
}

#[cfg(test)]
mod client_mode_tests {
    use super::{normalize_client_mode, permission_mode_for_client_mode};
    use blazer_core::PermissionMode;

    /// 11-12-2026 (10.1): a conversation that has just started runs in `auto`
    /// on every surface. A turn that names no mode — the first one of a chat,
    /// or any turn from a client that never touched the chip — used to fall to
    /// `chat`, so the factory mode of the server was the old one.
    #[test]
    fn a_turn_that_names_no_mode_starts_the_conversation_in_auto() {
        assert_eq!(normalize_client_mode(None), "auto");
        assert_eq!(normalize_client_mode(Some("")), "auto");
        assert_eq!(normalize_client_mode(Some("   ")), "auto");
        assert_eq!(
            permission_mode_for_client_mode(&normalize_client_mode(None)),
            PermissionMode::BypassPermissions
        );
    }

    /// What a client does name is still read as itself, and a name nobody
    /// knows keeps folding into `chat`, the mode that asks the most.
    #[test]
    fn a_named_mode_is_read_as_itself_and_a_typo_is_chat() {
        assert_eq!(normalize_client_mode(Some("plan")), "plan");
        assert_eq!(normalize_client_mode(Some(" QUESTION ")), "chat");
        assert_eq!(normalize_client_mode(Some("yol")), "chat");
    }

    /// Decided 13-12-2026 (tanda A4): «perfil siempre overridea… hay una
    /// jerarquía de mando». A profile that names a mode wins over the chip —
    /// which is what the chip then paints — and a profile that names none
    /// (`default`) leaves the chip in charge, `auto` when nobody chose.
    #[test]
    fn the_profiles_mode_wins_over_the_persons_selector() {
        use super::profile_overrides_turn_mode;
        use blazer_core::agent_profile::AgentDefinition;
        use blazer_core::GenerationConfig;

        let profile = |mode: PermissionMode| AgentDefinition {
            name: "revisor".into(),
            description: String::new(),
            system_prompt: String::new(),
            permission_mode: mode,
            max_iterations: None,
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        };

        // The chip says `auto`; the file says `ask`. The file runs the turn.
        assert_eq!(
            profile_overrides_turn_mode(Some(&profile(PermissionMode::Ask))),
            Some(PermissionMode::Ask)
        );
        assert_eq!(
            profile_overrides_turn_mode(Some(&profile(PermissionMode::Plan))),
            Some(PermissionMode::Plan)
        );
        // No mode in the file: nothing to override, the chip is the answer.
        assert_eq!(
            profile_overrides_turn_mode(Some(&profile(PermissionMode::Default))),
            None
        );
        // And a turn with no agent at all is the chip's, as it always was.
        assert_eq!(profile_overrides_turn_mode(None), None);
    }
}

#[cfg(test)]
mod turn_workspace_tests {
    use super::turn_owns_workspace;
    use blazer_common::{ClientSurface, PromptWorkload};

    /// 30-11 (DA1): a designer turn is a web turn with the chat workload, so it
    /// was indistinguishable from a web chat here and opened a runner workspace
    /// on every session — a jail with no tool to use it (P4).
    #[test]
    fn the_agent_designer_gets_no_runner_workspace() {
        assert!(!turn_owns_workspace(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true
        ));
    }

    /// Lote 40: the configuration designer is a designer too. It has no
    /// workspace tool, so a session that opened one left an empty jail behind —
    /// the same half the agent designer paid for in DA1 (P4).
    #[test]
    fn the_config_designer_gets_no_runner_workspace_either() {
        assert!(!turn_owns_workspace(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true
        ));
        // The control: a plain web chat still owns its workspace.
        assert!(turn_owns_workspace(
            ClientSurface::Web,
            PromptWorkload::Chat,
            false
        ));
    }

    /// The web chat keeps its workspace, and nothing else gains one.
    #[test]
    fn the_web_chat_keeps_its_workspace_and_the_tui_never_had_one() {
        assert!(turn_owns_workspace(
            ClientSurface::Web,
            PromptWorkload::Chat,
            false
        ));
        assert!(!turn_owns_workspace(
            ClientSurface::Tui,
            PromptWorkload::Coding,
            false
        ));
        assert!(!turn_owns_workspace(
            ClientSurface::Web,
            PromptWorkload::Autonomous,
            false
        ));
    }
}

#[cfg(test)]
mod turn_media_tests {
    use super::TurnMediaInputs;

    /// 08-12: a `.wav` attached to a conversation on Ember — audio «yes» in its
    /// Routing card — reached the model as a note with the file's path and id,
    /// and it answered «primero bajo el audio al espacio de trabajo». Only
    /// images were ever promoted, so audio took the document path.
    #[test]
    fn an_audio_attachment_rides_inside_the_turn_when_the_model_takes_audio() {
        let inputs = TurnMediaInputs {
            image: false,
            audio: true,
            video: false,
        };
        assert!(inputs.accepts("audio"), "a model with audio has to hear it");
        // And what the model does NOT take still travels as the note.
        assert!(!inputs.accepts("image"));
        assert!(!inputs.accepts("video"));
        assert!(!inputs.accepts("document"));
        assert!(!inputs.accepts("pdf"));
    }

    /// A model without audio keeps getting the workspace note: no `input_audio`
    /// is invented for a provider that would refuse it.
    #[test]
    fn a_model_without_audio_still_gets_the_workspace_note() {
        assert!(!TurnMediaInputs::default().accepts("audio"));
    }

    #[test]
    fn image_and_video_follow_their_own_flags() {
        let inputs = TurnMediaInputs {
            image: true,
            audio: false,
            video: true,
        };
        assert!(inputs.accepts("image"));
        assert!(inputs.accepts("video"));
        assert!(!inputs.accepts("audio"));
    }
}

#[cfg(test)]
mod project_root_tests {
    use super::{project_root_for_slug, RemoteToolExecuteRequest};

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

    fn coder_job(status: crate::coder::CoderJobStatus, question: Option<&str>) -> crate::coder::CoderJob {
        crate::coder::CoderJob {
            id: "job-1".into(),
            session_id: "sess-coder-1".into(),
            project_slug: None,
            repo: "owner/repo".into(),
            base_branch: "main".into(),
            agent_branch: "blazer-auto-x".into(),
            task: "do the thing".into(),
            status,
            created_at: chrono::Utc::now(),
            pending_question: question.map(ToOwned::to_owned),
            workspace_id: None,
            provider_id: None,
            model: None,
            account: None,
            progress_tx: None,
            cancel: None,
            injection_tx: None,
            host_tx: None,
        }
    }

    /// A tab that reloads has no memory of the question it was asked: it asks
    /// `GET /api/coder/jobs`, and the job has to carry it there. Without this
    /// the input box said "clarification", the answer reached the agent as a
    /// nudge, and a job blocked on an answer stayed blocked for ever
    /// (2026-11-30, capture 21).
    #[test]
    fn the_coder_jobs_api_carries_the_question_the_job_is_waiting_on() {
        let sessions = tempfile::tempdir().unwrap();
        let waiting = coder_job(
            crate::coder::CoderJobStatus::Running,
            Some("¿Keep a Changelog?\n\nOpciones: Keep a Changelog · Formato libre"),
        );

        let value = super::coder_job_api_value(waiting, sessions.path());

        assert_eq!(
            value["pendingQuestion"],
            serde_json::json!("¿Keep a Changelog?\n\nOpciones: Keep a Changelog · Formato libre"),
            "the web reads `pendingQuestion`, like `agentMessages`"
        );
    }

    #[test]
    fn a_job_that_is_not_waiting_for_an_answer_says_so_with_nothing() {
        let sessions = tempfile::tempdir().unwrap();
        let done = coder_job(crate::coder::CoderJobStatus::Done { pr_url: None }, None);

        let value = super::coder_job_api_value(done, sessions.path());

        assert!(
            value["pendingQuestion"].is_null(),
            "no question is null, not an empty string: {value}"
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

    #[test]
    fn remote_tool_execute_request_accepts_snake_case_tool_name() {
        let request: RemoteToolExecuteRequest = serde_json::from_str(
            r#"{"tool_name":"artifact_publish","args":{"source_path":"artifacts/hello.html"}}"#,
        )
        .unwrap();
        assert_eq!(request.tool_name, "artifact_publish");
    }

    #[test]
    fn remote_tool_execute_request_accepts_camel_case_tool_name() {
        let request: RemoteToolExecuteRequest = serde_json::from_str(
            r#"{"toolName":"artifact_publish","args":{"source_path":"artifacts/hello.html"}}"#,
        )
        .unwrap();
        assert_eq!(request.tool_name, "artifact_publish");
    }

    /// Minimal `AppState` for tests that only need `state.config.storage.worktrees_dir`
    /// to point at a given directory — mirrors `agentes.rs`'s `test_state_with_worktrees_dir`.
    /// `pub(crate)` so another module's tests (`audio`) can mount a route over it.
    pub(crate) fn test_state_with_worktrees_dir(worktrees_dir: &std::path::Path) -> crate::AppState {
        // Closed, which is what `Config::default()` says: a backend that may not
        // go out. A test about reaching a connector over the network asks for
        // the open one.
        test_state_with_outbound(worktrees_dir, false)
    }

    /// The same, with the closed mode as the test needs it (`backend.allow_outbound_api`).
    pub(crate) fn test_state_with_outbound(
        worktrees_dir: &std::path::Path,
        allow_outbound: bool,
    ) -> crate::AppState {
        use tokio::sync::RwLock;

        let mut config = crate::config::Config::default();
        config.backend.allow_outbound_api = allow_outbound;
        config.storage.worktrees_dir = worktrees_dir.to_string_lossy().into_owned();
        // Sessions too: a test that writes one (a remote copy, an import) must
        // not land in `./data/sessions` under the crate, where the next test
        // can see it.
        config.storage.sessions_dir = worktrees_dir
            .join("sessions")
            .to_string_lossy()
            .into_owned();
        config
            .providers
            .insert("default".into(), crate::config::LlmConfig::default());
        let config = std::sync::Arc::new(config);

        // Same reason as `agentes.rs`'s helper: the state owns its routes
        // store, and the manager is handed it instead of resolving
        // `BLAZER_ROUTES_FILE` (one variable for the whole process) or the
        // person's own `~/.blazer/routes.json`.
        let routes_path = worktrees_dir.join("routes.json");
        let backend = std::sync::Arc::new(
            crate::backend::BackendManager::new_with_routes_path(&config, Some(routes_path))
                .unwrap(),
        );

        crate::AppState {
            config: config.clone(),
            backend,
            mcp_manager: std::sync::Arc::new(RwLock::new(None)),
            project_mcp: std::sync::Arc::new(Default::default()),
            github: std::sync::Arc::new(RwLock::new(crate::github::GithubState::new(
                worktrees_dir.join("github_accounts.json"),
            ))),
            coder_manager: std::sync::Arc::new(crate::coder::CoderManager::new(
                worktrees_dir.join("coder_jobs").join("index.json"),
            )),
            session_manager: std::sync::Arc::new(crate::session_manager::SessionManager::new()),
            relay_turns: std::sync::Arc::new(crate::relay::RelayTurns::new()),
            accounts: std::sync::Arc::new(RwLock::new(
                blazer_common::accounts::AccountStore::default(),
            )),
            accounts_path: std::sync::Arc::new(worktrees_dir.join("accounts.json")),
            chatgpt_login: Default::default(),
            live_sinks: Default::default(),
            research_config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::config::ResearchConfig::default(),
            )),
            search_tiers: std::sync::Arc::new(tokio::sync::RwLock::new(Default::default())),
            tools_web_config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::config::ToolsWebConfig::default(),
            )),
            skills_enabled: std::sync::Arc::new(tokio::sync::RwLock::new(true)),
            coauthor: std::sync::Arc::new(tokio::sync::RwLock::new(true)),
            // Off, like the factory: a test server announces nothing.
            notify: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::notify_settings::NotifySettings::default(),
            )),
            events: std::sync::Arc::new(crate::events::EventStore::open(
                worktrees_dir.join("events.jsonl"),
            )),
            pieces: std::sync::Arc::new(crate::pieces::PieceRegistry::new()),
            remote: crate::remote::RemoteSessions::new(),
            push: crate::push::PushService::open(&config, std::sync::Arc::new(
                tokio::sync::RwLock::new(crate::notify_settings::NotifySettings::default()),
            )),
            login_limit: Default::default(),
            audio: std::sync::Arc::new(crate::audio::AudioEar::new(
                crate::audio::AudioSettings::from_lookup(&|_| None),
            )),
        }
    }

    #[test]
    fn plans_scope_follows_the_project_or_the_session() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = test_state_with_worktrees_dir(worktrees.path());
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(projects_root.join("stream-deck")).unwrap();
        std::fs::create_dir_all(projects_root.join("cocina")).unwrap();

        let deck = super::plans_scope_for_project(&state, Some("stream-deck"));
        let cocina = super::plans_scope_for_project(&state, Some("cocina"));
        match (&deck, &cocina) {
            (blazer_core::PlansScope::Dir(a), blazer_core::PlansScope::Dir(b)) => {
                assert!(a.starts_with(projects_root.join("stream-deck")));
                assert!(b.starts_with(projects_root.join("cocina")));
                assert_ne!(a, b);
            }
            other => panic!("projects must get a directory each: {other:?}"),
        }
        // No project, an unknown one, or a path pretending to be one: the session.
        for project in [None, Some("no-existe"), Some("../etc"), Some("")] {
            assert_eq!(
                super::plans_scope_for_project(&state, project),
                blazer_core::PlansScope::Session,
                "{project:?}"
            );
        }
    }

    fn seed_chat(
        dir: &std::path::Path,
        id: &str,
        project: Option<&str>,
    ) -> blazer_core::SessionStore {
        let mut store = super::open_session_store_for_turn(dir, id, project).unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "hola. tienes todo claro?".into(),
                ts: "2026-09-28T10:00:00Z".into(),
                kind: None,
            })
            .unwrap();
        store
            .append(&blazer_core::SessionEntry::Assistant {
                content: "Si, todo claro.".into(),
                thinking: None,
                ts: "2026-09-28T10:00:05Z".into(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();
        store
    }

    fn state_with_project(slug: &str) -> (tempfile::TempDir, crate::AppState) {
        let worktrees = tempfile::tempdir().unwrap();
        let state = test_state_with_worktrees_dir(worktrees.path());
        std::fs::create_dir_all(worktrees.path().join("projects").join(slug)).unwrap();
        (worktrees, state)
    }

    #[test]
    fn a_turn_without_project_falls_back_to_the_one_the_session_index_records() {
        let (_keep, state) = state_with_project("stream-deck");
        std::fs::create_dir_all(_keep.path().join("projects").join("cocina")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        blazer_core::update_session_index_in_dir(
            dir.path(),
            "s1",
            Some("stream-deck"),
            None,
            None,
            None,
        )
        .unwrap();

        let resolve = |sid: Option<&str>, client: Option<&str>| {
            super::resolve_turn_project(&state, dir.path(), sid, client.map(str::to_string))
        };
        assert_eq!(resolve(Some("s1"), None).as_deref(), Some("stream-deck"));
        assert_eq!(
            resolve(Some("s1"), Some("")).as_deref(),
            Some("stream-deck")
        );
        assert_eq!(
            resolve(Some("s1"), Some("  ")).as_deref(),
            Some("stream-deck")
        );
        // What the client says wins when it says something.
        assert_eq!(
            resolve(Some("s1"), Some("cocina")).as_deref(),
            Some("cocina")
        );
        // Nothing to fall back to.
        assert_eq!(resolve(Some("otra"), None), None);
        assert_eq!(resolve(None, None), None);
    }

    #[test]
    fn the_fallback_never_returns_a_project_that_no_longer_exists() {
        let (_keep, state) = state_with_project("stream-deck");
        let dir = tempfile::tempdir().unwrap();
        blazer_core::update_session_index_in_dir(
            dir.path(),
            "s1",
            Some("borrado"),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            super::resolve_turn_project(&state, dir.path(), Some("s1"), None),
            None
        );
    }

    /// The 2026-11-15 note said moving a session to another project changed
    /// the sidebar index and nothing else: a live agent kept working in the old
    /// project's folder, and reopening the chat opened it there. This is the
    /// check, on the two things that can be seen from the server: the project
    /// the next turn resolves, and the project a reload brings back.
    #[test]
    fn a_moved_session_takes_its_next_turn_and_its_reopen_to_the_new_project() {
        let (keep, state) = state_with_project("viejo");
        std::fs::create_dir_all(keep.path().join("projects").join("nuevo")).unwrap();
        let dir = tempfile::tempdir().unwrap();

        // A saved chat born in "viejo", recorded both on its first line and in
        // the index, the way a turn leaves it.
        seed_chat(dir.path(), "s1", Some("viejo"));
        blazer_core::update_session_index_in_dir(
            dir.path(),
            "s1",
            Some("viejo"),
            None,
            None,
            None,
        )
        .unwrap();
        let (before, _) = super::load_protocol_session_with_index_workspace(dir.path(), "s1")
            .unwrap()
            .expect("the chat is there");
        assert_eq!(before.workspace, "viejo");
        // Where it is until it moves: the old project, its folder, and the old
        // project on a reopen. This is the state each assertion below has to
        // leave behind, so a move that does nothing cannot pass.
        assert_eq!(
            super::resolve_turn_project(&state, dir.path(), Some("s1"), None).as_deref(),
            Some("viejo")
        );

        // The person moves it. Exactly what `MoveSessionToProject` does.
        blazer_core::update_session_index_in_dir(
            dir.path(),
            "s1",
            Some("nuevo"),
            None,
            None,
            None,
        )
        .unwrap();

        // (a) The next turn belongs to the new project, even when the client
        //     says nothing: the transcript's own first line still says "viejo".
        let next_project = super::resolve_turn_project(&state, dir.path(), Some("s1"), None);
        assert_eq!(
            next_project.as_deref(),
            Some("nuevo"),
            "the next turn must work in the new project"
        );
        // ... and its folder is the new project's, which is the `cwd` a turn
        // hands the tools when the surface is not the sandboxed web chat.
        let turn_folder = super::project_root_for_slug(
            &crate::agentes::projects_root(&state),
            next_project.as_deref(),
        )
        .expect("the new project has a folder");
        assert!(
            turn_folder.ends_with("projects/nuevo"),
            "the turn would work in the old folder: {}",
            turn_folder.display()
        );
        // (b) Reopening the chat shows the new project.
        let (after, _) = super::load_protocol_session_with_index_workspace(dir.path(), "s1")
            .unwrap()
            .expect("the chat is there");
        assert_eq!(
            after.workspace, "nuevo",
            "a reopened chat must open in the project it was moved to"
        );
    }

    // Design 2026-10-31: accepting a proposal from the web saves it as
    // written; dropping it leaves it listed in the session, never saved.
    #[test]
    fn a_skill_proposal_answered_from_the_web_is_saved_or_dropped() {
        let sessions = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let store = blazer_core::skill_proposals::SkillProposals::in_state_dir(
            &blazer_core::session_state_dir(sessions.path(), "s1"),
        );
        store
            .add(
                "deploy-server",
                "ops",
                "Push the server.",
                "## Steps\n1. push",
            )
            .unwrap();
        store
            .add("probe-gpu", "ops", "Probe the GPU.", "## Steps\n1. probe")
            .unwrap();

        let saved = super::answer_skill_proposal(sessions.path(), "s1", "P1", true, library.path());
        assert!(saved.contains("deploy-server"), "{saved}");
        assert!(library
            .path()
            .join("skills/ops/deploy-server/SKILL.md")
            .is_file());

        super::answer_skill_proposal(sessions.path(), "s1", "P2", false, library.path());
        assert!(!library.path().join("skills/ops/probe-gpu").exists());
        assert_eq!(
            store.find("P2").unwrap().status,
            blazer_core::skill_proposals::ProposalStatus::Rejected
        );
    }

    #[test]
    fn an_unanswered_skill_proposal_is_offered_again_when_the_session_reopens() {
        let sessions = tempfile::tempdir().unwrap();
        assert!(super::reopened_skill_proposal(sessions.path(), "s1").is_none());
        blazer_core::skill_proposals::SkillProposals::in_state_dir(
            &blazer_core::session_state_dir(sessions.path(), "s1"),
        )
        .add("deploy-server", "ops", "Push.", "## Steps\n1. push")
        .unwrap();
        match super::reopened_skill_proposal(sessions.path(), "s1") {
            Some(blazer_common::protocol::ServerMessage::SkillProposal { id, name, .. }) => {
                assert_eq!((id.as_str(), name.as_str()), ("P1", "deploy-server"));
            }
            other => panic!("expected the proposal again, got {other:?}"),
        }
    }

    // 2026-10-31: a page refresh closed the socket and the server cancelled a
    // temporary chat mid-work and deleted it. It now outlives its connection
    // and goes after a day without activity.
    #[test]
    fn a_temporary_chat_is_swept_only_after_a_day_idle() {
        let dir = tempfile::tempdir().unwrap();
        let mut temp = seed_chat(dir.path(), "temp", None);
        temp.append_ephemeral_metadata(true).unwrap();
        seed_chat(dir.path(), "saved", None);
        let (session, _) = super::load_protocol_session(dir.path(), "temp")
            .unwrap()
            .unwrap();
        let after = |hours| session.updated_at + chrono::Duration::hours(hours);

        assert!(
            super::stale_ephemeral_sessions(dir.path(), after(23)).is_empty(),
            "23 hours idle: still there"
        );
        assert_eq!(
            super::stale_ephemeral_sessions(dir.path(), after(25)),
            vec!["temp".to_string()],
            "a saved chat is never swept"
        );
    }

    #[test]
    fn a_temporary_chat_keeps_its_project_after_being_saved() {
        let (_keep, state) = state_with_project("stream-deck");
        let dir = tempfile::tempdir().unwrap();
        let mut store = seed_chat(dir.path(), "s1", Some("stream-deck"));
        store.append_ephemeral_metadata(true).unwrap();
        blazer_core::remove_from_session_index_in_dir(dir.path(), "s1").unwrap();

        // While temporary the session is not in the index, but a turn with no
        // project must still land in the project.
        assert_eq!(
            super::resolve_turn_project(&state, dir.path(), Some("s1"), None).as_deref(),
            Some("stream-deck")
        );

        let outcome = super::promote_ephemeral_session(&state, dir.path(), "s1")
            .unwrap()
            .unwrap();
        let index = blazer_core::load_session_index_in_dir(dir.path()).unwrap();
        let entry = index.iter().find(|e| e.id == "s1").unwrap();
        assert_eq!(entry.project_dir.as_deref(), Some("stream-deck"));
        let (session, _) = super::load_protocol_session_with_index_workspace(dir.path(), "s1")
            .unwrap()
            .unwrap();
        assert_eq!(session.workspace, "stream-deck");
        assert!(!session.ephemeral);
        // The title is still the first user message: a real one is due.
        assert!(outcome.needs_title);
    }

    #[test]
    fn saving_a_chat_that_already_has_a_real_title_asks_for_no_new_one() {
        let (_keep, state) = state_with_project("stream-deck");
        let dir = tempfile::tempdir().unwrap();
        let mut store = seed_chat(dir.path(), "s1", None);
        store
            .append_metadata(
                Some("Revision del Stream Deck"),
                Some("Todo claro, seguimos."),
                None,
            )
            .unwrap();
        store.append_ephemeral_metadata(true).unwrap();
        let outcome = super::promote_ephemeral_session(&state, dir.path(), "s1")
            .unwrap()
            .unwrap();
        assert!(!outcome.needs_title);
    }

    #[test]
    fn valid_existing_project_slug_rejects_a_self_referential_workspace_path() {
        // Reported live 2026-07-06: the ephemeral->permanent promotion path
        // (main.rs's UpdateSessionMetadata handler) reads session.workspace —
        // a DIFFERENT concept (the session's own per-session scratch/worktree
        // directory) — and used to pass it straight through as project_dir
        // with no validation. That path looks like
        // ".../worktrees/workspaces/.../sessions/<uuid>", which must be
        // rejected as "not a real project" so it can never silently clobber
        // an actual project assignment (e.g. one just set via
        // MoveSessionToProject) on the next unrelated session update.
        let worktrees = tempfile::tempdir().unwrap();
        let state = test_state_with_worktrees_dir(worktrees.path());

        let bogus_workspace = worktrees
            .path()
            .join("workspaces")
            .join("opt-blazer")
            .join("sessions")
            .join("d1b11b07-e3eb-4db5-944d-4f3f39fdc488")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            super::valid_existing_project_slug(&state, Some(&bogus_workspace)),
            None,
            "a filesystem path must never be accepted as a project slug"
        );

        // A real, existing project slug still resolves correctly.
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(projects_root.join("zorro").join(".blazer")).unwrap();
        assert_eq!(
            super::valid_existing_project_slug(&state, Some("zorro")),
            Some("zorro".to_string())
        );
    }
}

#[cfg(test)]
mod meta_parser_tests {
    use super::{extract_labeled_line, extract_meta_tag, infill_url_from_base, looks_like_title};
    use crate::backend_handlers::WorkloadCapability;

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
            error: None,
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

#[cfg(test)]
mod human_turn_tests {
    use super::is_human_turn_for_entry;

    // Verified live, entry 18 of a real research session: the reviewer's
    // critique is persisted with the plain user role. Titling read it as "the
    // last thing the user said" and named a Spanish session in English.
    #[test]
    fn an_injected_turn_is_not_a_human_turn() {
        assert!(!is_human_turn_for_entry(
            Some("injected"),
            "[Injected] [feedback del revisor] SEARCHABLE — …"
        ));
    }

    #[test]
    fn a_typed_turn_is_a_human_turn() {
        assert!(is_human_turn_for_entry(
            None,
            "hola, ¿puedes buscarme alternativas al Molex Mega-Fit?"
        ));
    }

    // The kind is the mechanism. A runtime turn that stops carrying the
    // display prefix is still the runtime.
    #[test]
    fn the_kind_decides_when_it_is_there() {
        assert!(!is_human_turn_for_entry(Some("injected"), "sin prefijo"));
        assert!(is_human_turn_for_entry(
            Some("research_report"),
            "some other kind is not an injection"
        ));
    }

    // Every session on disk before this change has `kind: None` on its
    // injected turns, so the prefix stays as the compatibility path — not as
    // the mechanism.
    #[test]
    fn a_session_written_before_the_kind_falls_back_to_the_prefix() {
        assert!(!is_human_turn_for_entry(
            None,
            "[Injected] [feedback del revisor] SEARCHABLE — …"
        ));
    }
}

#[cfg(test)]
mod cors_tests {
    use super::cors_layer;
    use axum::{
        body::Body,
        http::{header, Request, StatusCode},
        routing::get,
        Router,
    };
    use tower::ServiceExt;

    fn app(origins: &[&str]) -> Router {
        let origins: Vec<String> = origins.iter().map(|o| (*o).to_string()).collect();
        let router = Router::new().route("/api/x", get(|| async { "ok" }));
        match cors_layer(&origins) {
            Some(cors) => router.layer(cors),
            None => router,
        }
    }

    async fn headers_from(router: Router, origin: &str) -> (StatusCode, axum::http::HeaderMap) {
        let request = Request::builder()
            .uri("/api/x")
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap();
        let response = router.oneshot(request).await.unwrap();
        (response.status(), response.headers().clone())
    }

    /// The whole point: a page on another origin must not be allowed to read
    /// this API with the visitor's token. With the list empty (the default) no
    /// origin gets the headers, and the request still works for same-origin
    /// callers and for anything that is not a browser.
    #[tokio::test]
    async fn an_origin_outside_the_list_gets_no_cors_headers() {
        for origins in [vec![], vec!["http://localhost:5173"]] {
            let (status, headers) = headers_from(app(&origins), "https://evil.example").await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
                None,
                "origins {origins:?} must not vouch for an unlisted origin"
            );
        }
    }

    /// The Vite dev server is the reason the list exists.
    #[tokio::test]
    async fn a_listed_origin_gets_cors_headers() {
        let origins = ["http://localhost:5173"];
        let (status, headers) = headers_from(app(&origins), origins[0]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some(origins[0])
        );
    }

    /// A preflight from an unlisted origin must not be told it may proceed.
    #[tokio::test]
    async fn a_preflight_from_an_unlisted_origin_is_not_allowed() {
        let request = Request::builder()
            .method("OPTIONS")
            .uri("/api/x")
            .header(header::ORIGIN, "https://evil.example")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .body(Body::empty())
            .unwrap();
        let response = app(&[]).oneshot(request).await.unwrap();
        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            None
        );
    }
}

#[cfg(test)]
mod web_answers_tests {
    //! What answers a request the API's routes did not claim.
    //!
    //! A view has an address now (`/chat/<id>`, `/ajustes/<sección>`,
    //! `/coder/<id>`, lote 157), so the server has to hand the app's page back
    //! for a path that is not a file — with 200, because the old
    //! `not_found_service` answered 404-with-the-page and that is what made a
    //! deep link look broken in the deployment. What must not change is the API's
    //! answer: a caller parsing JSON is never handed the page.

    use super::{browser_routes, web_routes};
    use axum::{
        body::Body,
        http::{header, Request, StatusCode},
        Router,
    };
    use tower::ServiceExt;

    /// A web build with the page in it and a real file beside it.
    fn web_build() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("index.html"),
            "<!doctype html><html><title>Blazer</title></html>",
        )
        .unwrap();
        std::fs::write(dir.path().join("favicon.svg"), "<svg/>").unwrap();
        std::fs::create_dir_all(dir.path().join("_app/immutable")).unwrap();
        std::fs::write(dir.path().join("_app/immutable/app.js"), "console.log(1)").unwrap();
        dir
    }

    struct Answer {
        status: StatusCode,
        content_type: String,
        body: String,
    }

    async fn ask(app: Router, path: &str) -> Answer {
        let response = app
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        Answer {
            status,
            content_type,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn ask_web(path: &str) -> Answer {
        let build = web_build();
        ask(web_routes(build.path().to_path_buf()), path).await
    }

    /// A view is a page, and the browser has to be told so: 200, `text/html`,
    /// and the page itself. Every address the web claims is in here.
    #[tokio::test]
    async fn a_view_is_the_apps_page_with_200() {
        for path in [
            "/",
            "/chat",
            "/chat/5f0c1d2e",
            "/ajustes",
            "/ajustes/capabilities",
            "/coder",
            "/coder/job-17",
            "/coder/remote/abcd-1234",
            // The address that was probed in the deployment before this lot
            // and 404'd (`/settings`, 07-12).
            "/settings",
        ] {
            let answer = ask_web(path).await;
            assert_eq!(answer.status, StatusCode::OK, "{path} must be the page");
            assert!(
                answer.content_type.starts_with("text/html"),
                "{path} is a page, not {:?}",
                answer.content_type
            );
            assert!(
                answer.body.contains("<title>Blazer</title>"),
                "{path} must answer with index.html, got {:?}",
                answer.body
            );
        }
    }

    /// A coded answer is revalidated: a redeploy renames every chunk, and a
    /// cached page is a tab pointing at files that are gone.
    #[tokio::test]
    async fn the_page_is_not_cached_forever() {
        let build = web_build();
        let response = web_routes(build.path().to_path_buf())
            .oneshot(Request::get("/chat/x").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-cache")
        );
    }

    /// The real files are still the real files, with the type they have.
    #[tokio::test]
    async fn a_real_file_is_served_as_it_is() {
        let build = web_build();
        let app = web_routes(build.path().to_path_buf());

        let icon = ask(app.clone(), "/favicon.svg").await;
        assert_eq!(icon.status, StatusCode::OK);
        assert_eq!(icon.body, "<svg/>");
        assert!(icon.content_type.contains("svg"), "{}", icon.content_type);

        let chunk = ask(app, "/_app/immutable/app.js").await;
        assert_eq!(chunk.status, StatusCode::OK);
        assert_eq!(chunk.body, "console.log(1)");
    }

    /// A path that names a file that is not there is a 404, not the page: a
    /// dead chunk has to fail as a dead chunk (the tab reloads on it).
    #[tokio::test]
    async fn a_missing_file_is_a_404_and_not_the_page() {
        let build = web_build();
        let app = web_routes(build.path().to_path_buf());
        for path in ["/favicon-old.svg", "/_app/immutable/gone.js", "/x.css"] {
            let answer = ask(app.clone(), path).await;
            assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
            assert!(
                !answer.body.contains("<title>Blazer</title>"),
                "{path} is not a view: it must not get the page"
            );
        }
    }

    /// The API keeps its own answer: 404 and JSON, never the page.
    #[tokio::test]
    async fn an_api_path_nobody_serves_is_a_json_404() {
        let build = web_build();
        let app = web_routes(build.path().to_path_buf());
        for path in ["/api/no-existe", "/v1/nada", "/ws/nada"] {
            let answer = ask(app.clone(), path).await;
            assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
            assert!(
                answer.content_type.starts_with("application/json"),
                "{path} answers {} and a caller parsing JSON needs JSON",
                answer.content_type
            );
            let parsed: serde_json::Value = serde_json::from_str(&answer.body)
                .unwrap_or_else(|_| panic!("{path} must answer JSON, got {:?}", answer.body));
            assert!(parsed.get("error").is_some(), "{path}: {parsed:?}");
        }
    }

    /// Around the real routes: what the API does answer keeps answering, and
    /// what it does not is the JSON 404 — the page never gets in the way.
    #[tokio::test]
    async fn the_api_still_wins_over_the_page() {
        let build = web_build();
        let worktrees = tempfile::tempdir().unwrap();
        let state = std::sync::Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            worktrees.path(),
        ));
        let app = browser_routes()
            .fallback_service(web_routes(build.path().to_path_buf()))
            .with_state(state);

        let health = ask(app.clone(), "/health").await;
        assert_eq!(health.status, StatusCode::OK);

        let missing = ask(app.clone(), "/api/coder/no-existe").await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
        assert!(missing.content_type.starts_with("application/json"));

        let page = ask(app, "/ajustes/capabilities").await;
        assert_eq!(page.status, StatusCode::OK);
        assert!(page.body.contains("<title>Blazer</title>"));
    }

    /// A server without a web build says so with a 404, not with a panic: the
    /// API is still a server on its own.
    #[tokio::test]
    async fn no_build_is_a_404_and_not_a_crash() {
        let empty = tempfile::tempdir().unwrap();
        let answer = ask(web_routes(empty.path().to_path_buf()), "/chat/x").await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND);
    }
}

#[cfg(test)]
mod reopen_catchup_tests {
    use super::{open_session_store_for_turn, send_session_snapshot};
    use crate::project_root_tests::test_state_with_worktrees_dir;
    use axum::extract::ws::Message as WsMessage;
    use blazer_common::{ClientSurface, ServerMessage};
    use tokio::sync::mpsc;

    fn frame(rx: &mut mpsc::UnboundedReceiver<WsMessage>) -> serde_json::Value {
        match rx.try_recv().expect("a frame answering the reload") {
            WsMessage::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
            other => panic!("expected a text frame, got {other:?}"),
        }
    }

    /// A chat whose first turn is still running, as a reloading tab finds it.
    async fn state_with_a_live_turn() -> (tempfile::TempDir, std::sync::Arc<super::AppState>) {
        let worktrees = tempfile::tempdir().unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));
        let dir = super::sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
        let mut store = open_session_store_for_turn(&dir, "s1", None).unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "mira el fichero".into(),
                ts: "2026-12-01T10:00:00Z".into(),
                kind: None,
            })
            .unwrap();
        drop(store);
        (worktrees, state)
    }

    /// F5 while the answer is being written: the page comes back to a run that
    /// never stopped, so the transcript on disk — which carries no reply yet —
    /// is not enough. The words already written have to follow it, in that
    /// order (a chunk ahead of the snapshot would be wiped by the reload it
    /// triggers), or the bubble starts blank until the turn ends.
    #[tokio::test]
    async fn a_reloaded_tab_gets_the_transcript_and_then_the_answer_so_far() {
        let (_worktrees, state) = state_with_a_live_turn().await;

        // The run is live and has written a sentence and its reasoning.
        let (turn_tx, _turn_rx) = mpsc::unbounded_channel();
        state.live_sinks.bind("s1", turn_tx.clone()).await;
        state
            .live_sinks
            .deliver(
                "s1",
                &ServerMessage::Thinking {
                    content: "miro el fichero".into(),
                    session_id: "s1".into(),
                },
                &turn_tx,
            )
            .await
            .unwrap();
        state
            .live_sinks
            .deliver(
                "s1",
                &ServerMessage::Chunk {
                    content: "Hola, est".into(),
                    session_id: "s1".into(),
                },
                &turn_tx,
            )
            .await
            .unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(
            send_session_snapshot(&state, "s1", Some(ClientSurface::Web), &tx)
                .await
                .unwrap()
        );

        assert_eq!(frame(&mut rx)["type"], "session_loaded");
        let catchup = frame(&mut rx);
        assert_eq!(catchup["type"], "stream_catchup");
        assert_eq!(catchup["text"], "Hola, est");
        assert_eq!(catchup["thinking"], "miro el fichero");
    }

    /// An idle chat gets its transcript and nothing else: there is no reply in
    /// flight to catch the connection up on.
    #[tokio::test]
    async fn an_idle_chat_is_answered_with_its_transcript_alone() {
        let (_worktrees, state) = state_with_a_live_turn().await;

        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(
            send_session_snapshot(&state, "s1", Some(ClientSurface::Web), &tx)
                .await
                .unwrap()
        );

        assert_eq!(frame(&mut rx)["type"], "session_loaded");
        assert!(rx.try_recv().is_err(), "nothing to catch up on");
    }

    /// Reopening a session is not a new turn. It moves the run's stream to the
    /// new connection (`live_sinks`) and has to leave the generation alone:
    /// cancelling it here would make every F5 kill the answer it came back for.
    #[tokio::test]
    async fn reopening_a_session_leaves_its_live_turn_running() {
        let (_worktrees, state) = state_with_a_live_turn().await;
        let (injection_tx, _injection_rx) = mpsc::unbounded_channel();
        let cancel = tokio_util::sync::CancellationToken::new();
        state
            .session_manager
            .insert(blazer_core::session_manager::AgentHandle {
                injection_tx,
                cancel: cancel.clone(),
                session_id: "s1".into(),
                host_tx: None,
                client_executes_tools: false,
                forward_tool_tx: None,
                built_with: (String::new(), String::new(), 0),
                injection_box: Default::default(),
            })
            .await;

        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(
            send_session_snapshot(&state, "s1", Some(ClientSurface::Web), &tx)
                .await
                .unwrap()
        );

        assert_eq!(frame(&mut rx)["type"], "session_loaded");
        assert!(
            !cancel.is_cancelled(),
            "reopening the session cancelled the run it reopened"
        );
    }
}

#[cfg(test)]
mod coder_launch_path_tests {
    use super::handle_client_message;
    use crate::project_root_tests::test_state_with_worktrees_dir;
    use axum::extract::ws::Message as WsMessage;
    use blazer_common::ClientMessage;
    use std::sync::Arc;
    use tokio::sync::mpsc;

    fn frame(rx: &mut mpsc::UnboundedReceiver<WsMessage>) -> serde_json::Value {
        match rx.try_recv().expect("an answer to the launch") {
            WsMessage::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
            other => panic!("expected a text frame, got {other:?}"),
        }
    }

    /// The launch path itself, not the frame builder.
    ///
    /// `coder_launch_refusal` has its own test; what the form depends on is that
    /// the arm actually uses it — a refusal built somewhere else, or with an
    /// empty tag, leaves the reason unowned and the form waiting. This walks the
    /// order the form sends with no GitHub account connected, which is the
    /// refusal people meet first, and checks the frame that comes back.
    #[tokio::test]
    async fn a_launch_with_no_github_account_answers_the_form_that_asked() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(worktrees.path()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut client_executes_tools = false;
        let (forward_tool_tx, _forward_tool_rx) = mpsc::unbounded_channel();

        handle_client_message(
            &state,
            ClientMessage::LaunchCoderJob {
                session_id: "draft-1".into(),
                repo: "owner/repo".into(),
                base_branch: "main".into(),
                prompt: "arregla la suma".into(),
                attachment_ids: vec![],
                provider_id: None,
                model: None,
                project: None,
            },
            &tx,
            &mut client_executes_tools,
            &forward_tool_tx,
            None,
        )
        .await
        .expect("a refused launch is an answer, not a failure");

        let answer = frame(&mut rx);
        assert_eq!(answer["type"], "error");
        assert_eq!(
            answer["session_id"], "draft-1",
            "the form can only claim a refusal that names its draft session"
        );
        assert!(
            answer["message"]
                .as_str()
                .unwrap_or_default()
                .contains("GitHub"),
            "and it says what is missing: {answer}"
        );
        assert!(
            rx.try_recv().is_err(),
            "one answer: a second frame would overwrite the first in the form"
        );
    }
}

#[cfg(test)]
mod coder_launch_refusal_tests {
    use super::{coder_launch_refusal, coder_no_github_refusal, ServerMessage};

    /// A refused launch is addressed to the draft session the form used; without
    /// the tag the form cannot tell the error is its own and the message is lost.
    #[test]
    fn a_refused_launch_keeps_the_session_the_form_asked_with() {
        match coder_launch_refusal("draft-1", "No GitHub account connected.") {
            ServerMessage::Error {
                message,
                session_id,
                code,
            } => {
                assert_eq!(session_id, "draft-1");
                assert_eq!(message, "No GitHub account connected.");
                assert_eq!(code, None);
            }
            other => panic!("expected an error frame, got {other:?}"),
        }
    }

    /// The one refusal people read on its own: it travels with its key, so a
    /// Spanish web says it in Spanish. The sentence stays as the fallback for a
    /// client that does not know the key.
    #[test]
    fn the_missing_github_account_refusal_carries_its_key() {
        match coder_no_github_refusal("draft-1") {
            ServerMessage::Error {
                message,
                session_id,
                code,
            } => {
                assert_eq!(session_id, "draft-1");
                assert_eq!(code.as_deref(), Some("coder_no_github_account"));
                assert_eq!(message, "No GitHub account connected. Connect GitHub first.");
            }
            other => panic!("expected an error frame, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod coder_provider_tests {
    use super::{coder_provider_override, Arc};
    use crate::project_root_tests::test_state_with_worktrees_dir;

    fn state() -> (tempfile::TempDir, Arc<crate::AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(dir.path()));
        (dir, state)
    }

    /// 2026-11-30, §4.2: a provider id the form sent that this server does not
    /// have used to be dropped in silence and the job ran on the server
    /// default instead. That is how a job "ran" on a provider nobody chose, and
    /// a 401 from it had no way to be explained afterwards.
    #[tokio::test]
    async fn a_provider_the_server_does_not_have_stops_the_launch_with_its_name() {
        let (_keep, state) = state();

        let err = coder_provider_override(&state, Some("moonshot"), None)
            .await
            .expect_err("an unknown provider is an error, not a silent fallback");

        let message = err.to_string();
        assert!(
            message.contains("moonshot"),
            "the error names the provider that is missing: {message}"
        );
        assert!(
            message.contains("does not exist"),
            "and says what is wrong with it: {message}"
        );
    }

    /// The refusal reaches the form in the reader's language: it carries the
    /// key the web translates and the draft session the form claims, like the
    /// GitHub refusal. Merging lote 14 into 13b left it English-only.
    #[tokio::test]
    async fn the_unknown_provider_refusal_carries_its_key_for_the_form() {
        let (_keep, state) = state();

        let err = coder_provider_override(&state, Some("moonshot"), None)
            .await
            .expect_err("an unknown provider is an error");

        match err.refusal("draft-1") {
            crate::ServerMessage::Error {
                message,
                session_id,
                code,
            } => {
                assert_eq!(session_id, "draft-1");
                assert_eq!(code.as_deref(), Some("coder_unknown_provider"));
                assert!(message.contains("moonshot"), "the fallback names it: {message}");
            }
            other => panic!("expected an error frame, got {other:?}"),
        }
    }

    /// A provider the server has but cannot build is a real diagnostic, not
    /// copy: it goes out as it came, with no key.
    #[test]
    fn an_unresolvable_provider_refusal_is_a_diagnostic() {
        let err = super::CoderProviderError::Unresolved {
            provider: "moonshot".into(),
            reason: "no api key".into(),
        };
        match err.refusal("draft-1") {
            crate::ServerMessage::Error { message, code, .. } => {
                assert_eq!(code, None);
                assert!(message.contains("no api key"), "{message}");
            }
            other => panic!("expected an error frame, got {other:?}"),
        }
    }

    /// The form's "server default" is not a provider id. No id means the
    /// active provider, and that has never been an error.
    #[tokio::test]
    async fn leaving_the_provider_on_the_server_default_is_not_an_error() {
        let (_keep, state) = state();

        let choice = coder_provider_override(&state, None, None)
            .await
            .expect("the server default is a valid choice");

        assert!(choice.is_none(), "the coder resolves it, not the form");
    }

    /// A provider the server does have still resolves, with its own key and
    /// model — the error above must not swallow the working path.
    #[tokio::test]
    async fn a_provider_the_server_has_still_resolves() {
        let (_keep, state) = state();

        let choice = coder_provider_override(&state, Some("default"), None)
            .await
            .expect("a configured provider resolves");

        let (id, config) = choice.expect("and the coder gets it");
        assert_eq!(id, "default", "the ledger books it under the id the form chose");
        assert_eq!(config.model_name, state.backend.providers_snapshot().await["default"].model_name);
    }
}

#[cfg(test)]
mod coder_control_tests {
    use super::{handle_client_message, mpsc, Arc, ClientMessage};
    use crate::project_root_tests::test_state_with_worktrees_dir;

    /// One job's control handles, kept on this side of the manager so a test can
    /// see which job an order actually reached.
    struct Handles {
        cancel: tokio_util::sync::CancellationToken,
        injections: mpsc::UnboundedReceiver<String>,
        host: mpsc::UnboundedReceiver<blazer_core::protocol::HostMessage>,
    }

    async fn add_job(state: &Arc<crate::AppState>, id: &str, session_id: &str) -> Handles {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (injection_tx, injections) = mpsc::unbounded_channel::<String>();
        let (host_tx, host) = mpsc::unbounded_channel();
        let (progress_tx, _) = tokio::sync::broadcast::channel::<String>(8);
        let job = crate::coder::CoderJob {
            id: id.into(),
            session_id: session_id.into(),
            project_slug: None,
            repo: "owner/repo".into(),
            base_branch: "main".into(),
            agent_branch: "blazer-auto-x".into(),
            task: "do the thing".into(),
            status: crate::coder::CoderJobStatus::Running,
            created_at: chrono::Utc::now(),
            pending_question: Some("¿Keep a Changelog?".into()),
            workspace_id: None,
            provider_id: None,
            model: None,
            account: None,
            progress_tx: Some(progress_tx),
            cancel: Some(cancel.clone()),
            injection_tx: Some(injection_tx),
            host_tx: Some(host_tx),
        };
        state.coder_manager.jobs.write().await.insert(id.into(), job);
        Handles {
            cancel,
            injections,
            host,
        }
    }

    async fn send(state: &Arc<crate::AppState>, message: ClientMessage) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (tool_tx, _tool_rx) = mpsc::unbounded_channel();
        let mut client_executes_tools = false;
        handle_client_message(
            state,
            message,
            &tx,
            &mut client_executes_tools,
            &tool_tx,
            None,
        )
        .await
        .expect("the order is handled");
        // Nothing in these orders answers the socket; drain in case one does.
        while rx.try_recv().is_ok() {}
    }

    async fn status(state: &Arc<crate::AppState>, id: &str) -> crate::coder::CoderJobStatus {
        state
            .coder_manager
            .jobs
            .read()
            .await
            .get(id)
            .expect("the job is there")
            .status
            .clone()
    }

    /// 2026-11-30, §4.1 step 6: stop, clarify and answer all found the job by
    /// `session_id`, `values().find(…)` — the first job of that session wins,
    /// whatever the tab was looking at. Two jobs in one session is exactly what
    /// a second launch in the same conversation is, and the order could land on
    /// the other one. The order names the job now.
    #[tokio::test]
    async fn stopping_names_the_job_and_leaves_its_neighbour_running() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(dir.path()));
        let first = add_job(&state, "job-a", "sess-1").await;
        let second = add_job(&state, "job-b", "sess-1").await;

        send(
            &state,
            ClientMessage::CancelCoderJob {
                job_id: "job-b".into(),
            },
        )
        .await;

        assert!(second.cancel.is_cancelled(), "the job that was named stops");
        assert!(!first.cancel.is_cancelled(), "and its neighbour keeps going");
        assert_eq!(status(&state, "job-b").await, crate::coder::CoderJobStatus::Cancelled);
        assert_eq!(status(&state, "job-a").await, crate::coder::CoderJobStatus::Running);
    }

    #[tokio::test]
    async fn a_clarification_reaches_the_job_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(dir.path()));
        let mut first = add_job(&state, "job-a", "sess-1").await;
        let mut second = add_job(&state, "job-b", "sess-1").await;

        send(
            &state,
            ClientMessage::SteerCoderJob {
                job_id: "job-b".into(),
                text: "hazlo con tests antes".into(),
            },
        )
        .await;

        assert_eq!(second.injections.try_recv().unwrap(), "hazlo con tests antes");
        assert!(
            first.injections.try_recv().is_err(),
            "the other job must not hear it"
        );
    }

    /// An answer goes to the job that asked, and only that one stops waiting.
    #[tokio::test]
    async fn an_answer_reaches_the_job_that_asked() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(dir.path()));
        let mut first = add_job(&state, "job-a", "sess-1").await;
        let mut second = add_job(&state, "job-b", "sess-1").await;

        send(
            &state,
            ClientMessage::AnswerCoderQuestion {
                job_id: "job-b".into(),
                answer: "Keep a Changelog".into(),
            },
        )
        .await;

        match second.host.try_recv().unwrap() {
            blazer_core::protocol::HostMessage::UserInputResponse(answer) => {
                assert_eq!(answer, "Keep a Changelog")
            }
            other => panic!("the agent wanted an answer, got {other:?}"),
        }
        assert!(
            first.host.try_recv().is_err(),
            "the job that did not ask hears nothing"
        );

        let jobs = state.coder_manager.jobs.read().await;
        assert_eq!(
            jobs["job-b"].pending_question, None,
            "answered is not waiting"
        );
        assert!(
            jobs["job-a"].pending_question.is_some(),
            "the job still waiting keeps its question"
        );
    }

    /// Lote 193: resume is an order about a job, like the other three, and the
    /// answer names that job. A job that cannot continue says why in a frame the
    /// tab can put on the job it was looking at — the chat has no conversation to
    /// show it in, and `error` frames tagged with a session that is not open are
    /// dropped.
    #[tokio::test]
    async fn resuming_names_the_job_and_hears_why_it_cannot_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(dir.path()));
        add_job(&state, "job-a", "sess-1").await; // running, as a launch leaves it

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (tool_tx, _tool_rx) = mpsc::unbounded_channel();
        let mut client_executes_tools = false;
        handle_client_message(
            &state,
            ClientMessage::ResumeCoderJob {
                job_id: "job-a".into(),
            },
            &tx,
            &mut client_executes_tools,
            &tool_tx,
            None,
        )
        .await
        .expect("a refused resume is an answer, not a failure");

        let frame = resize_to_json(rx.try_recv().expect("the tab is told"));
        assert_eq!(frame["type"], "coder_job_resume_refused");
        assert_eq!(
            frame["job_id"], "job-a",
            "the job the tab asked about is the one the refusal names"
        );
        assert_eq!(frame["code"], "coder_not_stopped");
        assert_eq!(
            status(&state, "job-a").await,
            crate::coder::CoderJobStatus::Running,
            "and the job it refused is still the one that was running"
        );
    }

    fn resize_to_json(message: axum::extract::ws::Message) -> serde_json::Value {
        match message {
            axum::extract::ws::Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
            other => panic!("expected a text frame, got {other:?}"),
        }
    }
}

/// `POST /api/coder/jobs/{id}/resume`: the same resume the tab asks for over the
/// socket, for an API client, answering with the key of what went wrong.
#[cfg(test)]
mod coder_resume_route_tests {
    use super::{resume_coder_job_handler, Arc, State, StatusCode};
    use crate::project_root_tests::test_state_with_worktrees_dir;
    use axum::response::IntoResponse;

    async fn answer_for(
        job_status: crate::coder::CoderJobStatus,
        workspace_id: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(dir.path()));
        let job = crate::coder::CoderJob {
            id: "job-1".into(),
            session_id: "sess-coder-1".into(),
            project_slug: None,
            repo: "owner/repo".into(),
            base_branch: "main".into(),
            agent_branch: "blazer-auto-x".into(),
            task: "do the thing".into(),
            status: job_status,
            created_at: chrono::Utc::now(),
            pending_question: None,
            workspace_id: workspace_id.map(str::to_string),
            provider_id: None,
            model: None,
            account: None,
            progress_tx: None,
            cancel: None,
            injection_tx: None,
            host_tx: None,
        };
        state
            .coder_manager
            .jobs
            .write()
            .await
            .insert("job-1".into(), job);

        let response = resume_coder_job_handler(
            axum::extract::Path("job-1".to_string()),
            State(Arc::clone(&state)),
        )
        .await
        .into_response();
        let code = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            code,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    /// The workspace the job was stopped in was cleaned up: 409 with the key the
    /// web words ("this job's workspace is gone"), and the job stays stopped.
    #[tokio::test]
    async fn a_job_whose_workspace_is_gone_answers_409_with_its_key() {
        let (status, body) =
            answer_for(crate::coder::CoderJobStatus::Cancelled, None).await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "coder_workspace_gone");
        assert!(
            body["error"]
                .as_str()
                .unwrap_or_default()
                .contains("workspace"),
            "the sentence says what is missing: {body}"
        );
    }

    #[tokio::test]
    async fn resuming_a_job_that_is_not_stopped_answers_409() {
        let (status, body) =
            answer_for(crate::coder::CoderJobStatus::Running, Some("ws-1")).await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "coder_not_stopped");
    }

    #[tokio::test]
    async fn resuming_a_job_nothing_knows_answers_404() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(dir.path()));
        let response = resume_coder_job_handler(
            axum::extract::Path("no-existe".to_string()),
            State(Arc::clone(&state)),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

/// `/compact` from the web chat: the order it travels as, what is refused, and
/// the compaction the server runs on the session's own transcript.
#[cfg(test)]
mod compact_order_tests {
    use super::*;

    #[test]
    fn a_message_without_the_flag_is_a_turn() {
        assert_eq!(chat_order(false, None, false), Ok(ChatOrder::Turn));
        assert_eq!(
            chat_order(false, Some("s1"), true),
            Ok(ChatOrder::Turn),
            "a turn while another answers is the cancel-and-replace path, not a refusal"
        );
    }

    #[test]
    fn a_compaction_names_the_session_it_compacts() {
        assert_eq!(
            chat_order(true, None, false),
            Err(OrderRefusal::CompactNeedsSession)
        );
        assert_eq!(
            chat_order(true, Some("   "), false),
            Err(OrderRefusal::CompactNeedsSession),
            "a blank id is no session either"
        );
        assert_eq!(
            chat_order(true, Some("s1"), false),
            Ok(ChatOrder::Compact)
        );
    }

    #[test]
    fn a_compaction_refuses_a_session_that_is_answering() {
        assert_eq!(
            chat_order(true, Some("s1"), true),
            Err(OrderRefusal::CompactBusy)
        );
        assert_eq!(OrderRefusal::CompactBusy.code(), "compact_busy");
        assert_eq!(
            OrderRefusal::CompactNeedsSession.code(),
            "compact_needs_session"
        );
    }

    #[test]
    fn nothing_to_compact_travels_with_the_key_the_chat_translates() {
        assert_eq!(
            chat_error_code("Nothing to compact yet — not enough conversation history."),
            Some("compact_nothing")
        );
        // Review lote 35, point 2.9: a session another window holds is a key
        // too, so the chat does not show the core's English.
        assert_eq!(
            chat_error_code(
                "session 6f1c2b7a is open in another window (pid 4242, since 09:12)"
            ),
            Some("session_open_elsewhere")
        );
        assert_eq!(chat_error_code("the provider said no"), None);
    }
}

/// A turn with nothing in it: the web chat accepted one (18:59:59) and spent a
/// model turn on it. The refusal happens before the session is touched, and it
/// travels with the key the chat translates.
#[cfg(test)]
mod empty_turn_tests {
    use super::*;
    use crate::project_root_tests::test_state_with_worktrees_dir;
    use axum::extract::ws::Message as WsMessage;

    fn message(content: &str, attachment_ids: Vec<String>, compact: bool) -> ClientMessage {
        ClientMessage::Message {
            content: content.into(),
            session_id: Some("s-empty".into()),
            mode: None,
            attachments: Vec::new(),
            attachment_ids,
            surface: None,
            workload: None,
            ephemeral: false,
            client_context: None,
            provider_id: None,
            model: None,
            builder_mode: false,
            config_designer: false,
            project: None,
            agent_slug: None,
            reasoning_effort: None,
            deep_research: None,
            compact,
        }
    }

    #[test]
    fn nothing_typed_and_nothing_attached_is_no_turn() {
        assert!(is_empty_turn("", &[], &[], false));
        assert!(is_empty_turn("  \n\t ", &[], &[], false));
    }

    #[test]
    fn an_attachment_is_a_turn_of_its_own() {
        assert!(!is_empty_turn("", &["f1".into()], &[], false));
        assert!(!is_empty_turn(
            "",
            &[],
            &["data:image/png;base64,AA".into()],
            false
        ));
    }

    #[test]
    fn words_are_a_turn() {
        assert!(!is_empty_turn("hola", &[], &[], false));
    }

    #[test]
    fn a_compaction_carries_no_message_and_is_not_refused() {
        assert!(!is_empty_turn("", &[], &[], true));
    }

    #[test]
    fn a_handler_error_is_answered_in_the_session_that_asked() {
        let frame = r#"{"type":"message","content":"hola","session_id":"s-9"}"#;
        let (session_id, message) =
            order_failed_frame(frame, "the provider is not configured").expect("an answer");
        assert_eq!(session_id, "s-9");
        match message {
            ServerMessage::Error {
                session_id,
                code,
                message,
            } => {
                assert_eq!(session_id, "s-9");
                assert_eq!(code.as_deref(), Some("turn_failed"));
                assert!(
                    message.contains("the provider is not configured"),
                    "{message}"
                );
            }
            other => panic!("not an error frame: {other:?}"),
        }
        // Nothing to address, nothing to answer: a frame with no session is
        // not silently redirected to whichever chat is open.
        assert!(order_failed_frame(r#"{"type":"list_sessions"}"#, "boom").is_none());
        assert!(order_failed_frame(r#"{"type":"message","session_id":"  "}"#, "boom").is_none());
        assert!(order_failed_frame("not json", "boom").is_none());
    }

    #[tokio::test]
    async fn the_empty_turn_is_refused_with_the_key_the_chat_translates() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(test_state_with_worktrees_dir(dir.path()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (tool_tx, _tool_rx) = mpsc::unbounded_channel();
        let mut client_executes_tools = false;
        handle_client_message(
            &state,
            message("   ", Vec::new(), false),
            &tx,
            &mut client_executes_tools,
            &tool_tx,
            None,
        )
        .await
        .expect("the order is handled");

        let frame = rx.try_recv().expect("the refusal answers the socket");
        let WsMessage::Text(text) = frame else {
            panic!("not a text frame: {frame:?}");
        };
        let value: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(value["type"], "error");
        assert_eq!(value["code"], "empty_message");
        assert_eq!(value["session_id"], "s-empty");
    }
}

/// The compaction itself, end to end: a real agent, a real transcript and a
/// provider that answers the summary. What the card then shows is `/status`'s
/// business, and both read `compute_context_window_metrics`.
#[cfg(test)]
mod compact_compaction_tests {
    use blazer_core::context_metrics::{compute_context_window_metrics, AUTO_PCT};
    use blazer_core::session::now_ts;
    use blazer_core::SessionEntry;
    use blazer_common::llm::{ChatInput, LlmHealth, LlmProvider, StreamEvent};
    use std::future::Future;
    use std::pin::Pin;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    /// Answers the summary request with the XML the compaction asks for. The
    /// only model call a manual compaction makes.
    struct SummaryProvider;

    impl LlmProvider for SummaryProvider {
        fn health(
            &self,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            _input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            let (tx, rx) = mpsc::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamEvent::Token {
                        content: "<COMPACTION><BRIEF>Se habló de pantallas y de una placa.</BRIEF></COMPACTION>"
                            .to_string(),
                    })
                    .await;
                let _ = tx
                    .send(StreamEvent::Done {
                        tokens_predicted: 12,
                        tokens_evaluated: 10,
                        duration_ms: 1,
                        finish_reason: None,
                    })
                    .await;
            });
            rx
        }
    }

    const SESSION: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn long_session(dir: &std::path::Path) {
        let mut store =
            blazer_core::SessionStore::new_in_dir(dir, SESSION).expect("a session store");
        store
            .append(&SessionEntry::SessionStart {
                session_id: SESSION.to_string(),
                project_dir: None,
                ts: now_ts(),
            })
            .expect("a start");
        store
            .append(&SessionEntry::SessionMeta {
                title: None,
                preview: None,
                mode: Some("chat".into()),
                ephemeral: None,
                title_locked: None,
                model: None,
                provider_id: None,
                ts: now_ts(),
            })
            .expect("metadata");
        for turn in 0..8 {
            let text = "x".repeat(6_000);
            store
                .append(&SessionEntry::User {
                    content: format!("{turn} {text}"),
                    ts: now_ts(),
                    kind: None,
                })
                .expect("a message");
            store
                .append(&SessionEntry::Assistant {
                    content: format!("{turn} {text}"),
                    thinking: None,
                    ts: now_ts(),
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                    provider: None,
                    kind: None,
                })
                .expect("an answer");
        }
    }

    fn conversation(entries: &[SessionEntry]) -> usize {
        entries
            .iter()
            .filter(|entry| matches!(entry, SessionEntry::User { .. } | SessionEntry::Assistant { .. }))
            .count()
    }

    #[tokio::test]
    async fn a_compaction_shortens_the_conversation_and_the_session_carries_on() {
        let dir = tempfile::tempdir().expect("tempdir");
        long_session(dir.path());
        let path = blazer_core::session::session_file_path(dir.path(), SESSION);
        let before = blazer_core::session::load_entries_from_path(&path).expect("a transcript");
        let before_tokens = compute_context_window_metrics(&before, 32_768, None, None, AUTO_PCT, None)
            .estimated_context_tokens;
        let before_messages = conversation(&before);

        let (event_tx, _event_rx) = mpsc::channel(64);
        let (host_tx, host_rx) = mpsc::unbounded_channel();
        let mut agent = blazer_core::AgentBuilder::new()
            .main_provider(std::sync::Arc::new(SummaryProvider))
            .session_store_dir(dir.path().to_path_buf())
            .session_id(SESSION.to_string())
            .context_window_tokens(32_768)
            .output_reserve_tokens(1_024)
            .host_message_receiver(host_rx)
            .build(event_tx)
            .expect("an agent");
        // The trigger a `/compact` sends: the same one the TUI's
        // `SubmitKind::Compact` uses.
        let _ = host_tx.send(blazer_core::protocol::HostMessage::Compact);
        agent
            .run_manual_compaction()
            .await
            .expect("the compaction runs");

        let after = blazer_core::session::load_entries_from_path(&path).expect("a transcript");
        assert!(
            after
                .iter()
                .any(|entry| matches!(entry, SessionEntry::Compaction { .. })),
            "the marker that says the summary stands in for the old turns"
        );
        assert_eq!(
            conversation(&after),
            before_messages,
            "the file is append-only: nothing the person said is lost, it is only no longer sent"
        );
        let after_tokens = compute_context_window_metrics(&after, 32_768, None, None, AUTO_PCT, None)
            .estimated_context_tokens;
        assert!(
            after_tokens < before_tokens,
            "the context must come down: {before_tokens} → {after_tokens}"
        );
    }
}

/// `/recap` in the web chat: what the prompt is built from, and what the chat
/// gets when there is nothing to recap.
#[cfg(test)]
mod recap_http_tests {
    use super::*;
    use blazer_common::{ChatMessage, MessageRole};

    fn message(role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            id: "m".into(),
            role,
            content: content.into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        }
    }

    #[test]
    fn the_prompt_is_the_visible_conversation_oldest_first() {
        let messages = vec![
            message(MessageRole::User, "arréglame el login"),
            message(MessageRole::System, "aviso del anfitrión"),
            message(MessageRole::Assistant, "voy a mirar el token"),
        ];
        let prompt = recap_prompt_for(&messages, blazer_core::recap::RECAP_TRANSCRIPT_BUDGET)
            .expect("two messages are a story");
        assert_eq!(
            prompt,
            "user: arréglame el login\n\nassistant: voy a mirar el token"
        );
    }

    #[test]
    fn one_message_is_not_a_story_and_the_chat_is_told_why() {
        let messages = vec![message(MessageRole::User, "hola")];
        assert_eq!(
            recap_prompt_for(&messages, 7_500),
            Err(RecapSkip::TooShort)
        );
        assert_eq!(RecapSkip::TooShort.reason(), "too_short");
    }

    #[test]
    fn a_skip_carries_only_its_key_so_the_chat_words_it_itself() {
        let reply = RecapReply::skipped("too_short");
        assert_eq!(reply.summary, None);
        assert_eq!(reply.reason.as_deref(), Some("too_short"));
        assert_eq!(
            serde_json::to_value(&reply).unwrap(),
            serde_json::json!({ "reason": "too_short" })
        );
    }
}

/// Lote 156: the person's own instructions reach the prompt of every surface
/// the server builds — the web chat's turn and a coder job, which are the two
/// profiles this process constructs.
///
/// One test writes the store and reads both, because the store is one file in
/// the process's own Blazer directory: two tests racing over it would be one
/// test deleting what the other is about to read.
#[cfg(test)]
mod the_person_is_in_every_prompt {
    use super::*;
    use blazer_common::personalization::Personalization;

    const WORDS: &str = "Always answer in Spanish.";

    fn written_store() -> Personalization {
        Personalization {
            instructions: Some(WORDS.to_string()),
            nickname: Some("Alex".to_string()),
            ..Personalization::default()
        }
    }

    fn a_config() -> Config {
        let mut config = Config::default();
        config.storage.worktrees_dir = tempfile::tempdir().unwrap().path().display().to_string();
        config
    }

    #[test]
    fn the_chat_and_the_coder_carry_the_persons_words() {
        let _guard = crate::personalization::STORE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let path = Personalization::store_path().expect("a Blazer directory");
        written_store().save_store_at(&path).expect("the store");

        let config = a_config();
        let (chat, _) = prompt_for(
            &config,
            ClientSurface::Web,
            PromptWorkload::Chat,
            PromptExecutionMode::Server,
            None,
            false,
        );
        assert!(chat.contains(WORDS), "the web chat has no person:\n{chat}");
        assert!(chat.contains("## The person's instructions"), "{chat}");

        // The coder's profile is built by its own function, so a job carries
        // the same words — the surface a person may never see running.
        let job = crate::coder::job_prompt_profile(
            &config,
            ClientSurface::Web,
            PromptWorkload::Autonomous,
        );
        let job_prompt = blazer_common::build_system_prompt_with_options(&job, None, false);
        assert!(
            job_prompt.contains(WORDS),
            "a coder job has no person:\n{job_prompt}"
        );

        // And with nothing written, the prompt is the one this lote found.
        let _ = std::fs::remove_file(&path);
        let (bare, _) = prompt_for(
            &config,
            ClientSurface::Web,
            PromptWorkload::Chat,
            PromptExecutionMode::Server,
            None,
            false,
        );
        assert!(!bare.contains("The person's instructions"), "{bare}");
    }
}

/// The server's own folder is never a session's folder.
///
/// A turn that arrives with no project (a chat outside any project, an old
/// client that sends nothing) used to take the prompt's project block — and its
/// `AGENTS.md` — from wherever the server was started. The server is one
/// process for every conversation: its folder is its configuration's, not the
/// agent's (109, from the 107 report §6.4).
#[cfg(test)]
mod the_server_never_guesses_a_project {
    use super::*;

    /// The folder the old fallback would have used: the process's, resolved to
    /// its project root as `current_dir()`-based code did.
    fn the_servers_own_folder() -> PathBuf {
        let cwd = std::env::current_dir().expect("the test process has a folder");
        blazer_core::find_project_root(Some(&cwd)).unwrap_or(cwd)
    }

    fn a_config_with_a_temporary_storage() -> (Config, tempfile::TempDir) {
        let storage = tempfile::tempdir().expect("a temporary worktrees root");
        let mut config = Config::default();
        config.storage.worktrees_dir = storage.path().display().to_string();
        (config, storage)
    }

    #[test]
    fn a_turn_with_no_project_carries_no_project_block() {
        let (config, _storage) = a_config_with_a_temporary_storage();
        let (prompt, memory) = prompt_for(
            &config,
            ClientSurface::Web,
            PromptWorkload::Chat,
            PromptExecutionMode::Server,
            None,
            true,
        );
        let servers_folder = the_servers_own_folder().display().to_string();
        assert!(
            !prompt.contains(&servers_folder),
            "the prompt names the server's folder:\n{prompt}"
        );
        let memory = memory.unwrap_or_default();
        assert!(
            !memory.contains(&servers_folder),
            "the project block came from the server's folder:\n{memory}"
        );
    }

    /// The other half: a turn that DOES bring a project still gets its block, so
    /// the fix is not "never include one".
    #[test]
    fn a_turn_with_a_project_still_carries_its_block() {
        let (config, _storage) = a_config_with_a_temporary_storage();
        let project = tempfile::tempdir().expect("a project folder");
        std::fs::write(
            project.path().join("AGENTS.md"),
            "Este proyecto se llama ZORRO-109.\n",
        )
        .expect("the project's instructions");
        let (_, memory) = prompt_for(
            &config,
            ClientSurface::Web,
            PromptWorkload::Chat,
            PromptExecutionMode::Server,
            Some(project.path()),
            true,
        );
        let memory = memory.expect("a project with AGENTS.md has a block");
        assert!(
            memory.contains("ZORRO-109"),
            "the project's own instructions never arrived:\n{memory}"
        );
    }

    /// The coder half: no project, no job. The refusal carries a key, not a
    /// sentence, because the words belong to whoever is reading — and both
    /// sides have to agree on the key, which is what this checks.
    #[test]
    fn an_autonomous_job_with_no_project_is_refused_with_a_key_the_web_knows() {
        let refusal = coder_no_project_refusal("sess-coder-109");
        let ServerMessage::Error {
            message,
            session_id,
            code,
        } = refusal
        else {
            panic!("a launch refusal is an error frame");
        };
        assert_eq!(session_id, "sess-coder-109");
        assert_eq!(
            code.as_deref(),
            Some(CODER_NO_PROJECT),
            "the frame has to say which refusal it is"
        );
        assert!(
            message.to_lowercase().contains("project"),
            "the fallback sentence has to name the missing thing: {message}"
        );

        // The web says it in the reader's language: the code is mapped, and the
        // sentence exists twice (Spanish and English). Read at run time, not
        // `include_str!`: a build without `web/` must still compile.
        let web = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src/lib");
        let map = std::fs::read_to_string(web.join("serverText.ts"))
            .expect("the web's server-text map");
        assert!(
            map.contains(&format!("{CODER_NO_PROJECT}:")),
            "the web does not know the key {CODER_NO_PROJECT}"
        );
        let words = std::fs::read_to_string(web.join("i18n.ts")).expect("the web's words");
        assert_eq!(
            words.matches("serverCoderNoProject:").count(),
            2,
            "serverCoderNoProject must exist in both languages"
        );
    }
}

/// `/btw` in the web chat: what the margin inherits, and what the chat gets
/// when there is no answer.
#[cfg(test)]
mod btw_http_tests {
    use super::*;
    use blazer_common::{ChatMessage, MessageRole};

    fn message(role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            id: "m".into(),
            role,
            content: content.into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        }
    }

    /// The order is the whole answer: a margin that reads the conversation
    /// backwards answers about the wrong end of it.
    #[test]
    fn a_margin_inherits_the_conversation_oldest_first_and_without_notices() {
        let messages = vec![
            message(MessageRole::User, "arréglame el login"),
            message(MessageRole::System, "aviso del anfitrión"),
            message(MessageRole::Assistant, "voy a mirar el token"),
        ];
        let wire = btw_inherited_messages(&messages, 1_000);
        assert_eq!(wire.len(), 2, "the host's notice is not a turn");
        assert_eq!(wire[0].role, "user");
        assert_eq!(wire[0].content, "arréglame el login");
        assert_eq!(wire[1].role, "assistant");
        assert_eq!(wire[1].content, "voy a mirar el token");
    }

    /// A long conversation is cut from the end: the last thing said is what a
    /// question about it is about.
    #[test]
    fn a_long_conversation_keeps_its_end_and_drops_its_beginning() {
        let messages = vec![
            message(MessageRole::User, &"a".repeat(100)),
            message(MessageRole::Assistant, &"b".repeat(100)),
            message(MessageRole::User, "y ahora la pregunta"),
        ];
        let wire = btw_inherited_messages(&messages, 130);
        assert_eq!(wire.len(), 2, "the newest two fit");
        assert_eq!(wire[1].content, "y ahora la pregunta");
    }

    /// The instruction goes in the system prompt, in the conversation's
    /// language, and it is the core's text — the same one the TUI appends.
    #[test]
    fn the_hidden_instruction_travels_in_the_system_prompt_of_both_languages() {
        let es = btw_system_prompt("es");
        assert!(es.contains(blazer_core::btw::BTW_POLICY_ES));
        assert!(es.contains("Blazer"));
        let en = btw_system_prompt("en");
        assert!(en.contains(blazer_core::btw::BTW_POLICY_EN));
        assert!(!en.contains(blazer_core::btw::BTW_POLICY_ES));
    }

    /// The panel words the failures itself: the server only names the key.
    #[test]
    fn a_skip_carries_only_its_key_and_an_answer_only_its_text() {
        assert_eq!(
            serde_json::to_value(BtwReply::skipped("empty")).unwrap(),
            serde_json::json!({ "reason": "empty" })
        );
        let reply = BtwReply {
            answer: Some("sí".into()),
            reason: None,
        };
        assert_eq!(
            serde_json::to_value(reply).unwrap(),
            serde_json::json!({ "answer": "sí" })
        );
    }

    fn manifest_with(ids: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "schema": "blazer.host_capabilities/v1",
            "tools": { "available": ids
                .iter()
                .map(|id| serde_json::json!({ "id": id, "summary": "…" }))
                .collect::<Vec<_>>() },
        })
    }

    fn ids_of(manifest: &serde_json::Value) -> Vec<String> {
        manifest["tools"]["available"]
            .as_array()
            .expect("the tool list")
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .map(str::to_string)
            .collect()
    }

    /// Lote 221: the margin reads and does not change. The manifest is both the
    /// list the model is offered and the list the executor allows, so this is
    /// the whole of the permission.
    #[test]
    fn the_margin_keeps_the_tools_that_only_look() {
        let manifest = margin_read_only_manifest(manifest_with(&[
            "read_file",
            "write_file",
            "edit_file",
            "grep",
            "workspace_exec",
            "web_search",
            "memory_read",
            "memory_save",
            "set_config",
            "artifact_publish",
            "ask_user",
        ]));
        assert_eq!(
            ids_of(&manifest),
            vec!["read_file", "grep", "web_search", "memory_read"]
        );
    }

    /// `ask_user` is classified as a read and is not one here: the panel has no
    /// question to show, so the call would wait for an answer nobody can give.
    #[test]
    fn the_margin_does_not_offer_a_question_nobody_can_answer() {
        let manifest = margin_read_only_manifest(manifest_with(&["ask_user", "read_file"]));
        assert_eq!(ids_of(&manifest), vec!["read_file"]);
    }

    /// A manifest with no tool list is left as it came: the filter is not the
    /// place to invent one.
    #[test]
    fn a_manifest_without_a_tool_list_survives_the_filter() {
        let bare = serde_json::json!({ "schema": "blazer.host_capabilities/v1" });
        assert_eq!(margin_read_only_manifest(bare.clone()), bare);
    }

    /// What the panel reads is `text/event-stream`: one frame, then the end.
    #[tokio::test]
    async fn a_reason_is_one_frame_of_the_stream() {
        let response = margin_one_frame(BtwReply::skipped("no_model"));
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default(),
            "text/event-stream"
        );
        let body = axum::body::to_bytes(response.into_body(), 4_096)
            .await
            .expect("the body");
        assert_eq!(
            String::from_utf8_lossy(&body),
            "data: {\"reason\":\"no_model\"}\n\n"
        );
    }
}

#[cfg(test)]
mod privacy_note_tests {
    use super::{local_provider_privacy_note, LOCAL_PROVIDER_PRIVACY_NOTE};
    use crate::config::ProviderSource;
    use blazer_common::{ClientSurface, PromptWorkload};

    /// 06-12: a key that only passed through the chat was treated as
    /// «burned». With the model on their own server it never left the house, and
    /// the chat now says so.
    #[test]
    fn a_web_chat_on_the_persons_own_model_says_where_it_stays() {
        for source in [ProviderSource::Local, ProviderSource::Lan] {
            let note = local_provider_privacy_note(
                ClientSurface::Web,
                PromptWorkload::Chat,
                false,
                &source,
            );
            assert_eq!(
                note,
                Some(LOCAL_PROVIDER_PRIVACY_NOTE),
                "{source:?} is the person's own: the chat keeps it"
            );
        }
        // What the note has to say, in one place, so a rewrite cannot quietly
        // drop the half that matters: the conversation stays, the delivery does
        // not.
        assert!(LOCAL_PROVIDER_PRIVACY_NOTE.contains("stay on their server"));
        assert!(LOCAL_PROVIDER_PRIVACY_NOTE.contains("«burned»"));
        assert!(LOCAL_PROVIDER_PRIVACY_NOTE.contains("What does leave"));
    }

    /// With an API the conversation DOES go to a third party: the warning is
    /// right there, and the chat adds nothing.
    #[test]
    fn a_provider_reached_over_an_api_is_left_alone() {
        assert_eq!(
            local_provider_privacy_note(
                ClientSurface::Web,
                PromptWorkload::Chat,
                false,
                &ProviderSource::Cloud,
            ),
            None
        );
    }

    /// The note is the web chat's. A coder job, a TUI session or either designer
    /// has a different prompt and a different situation.
    #[test]
    fn only_the_web_chat_gets_it() {
        let local = ProviderSource::Local;
        for (surface, workload, designer) in [
            (ClientSurface::Tui, PromptWorkload::Chat, false),
            (ClientSurface::Web, PromptWorkload::Autonomous, false),
            (ClientSurface::Web, PromptWorkload::Coding, false),
            (ClientSurface::Web, PromptWorkload::Chat, true),
        ] {
            assert_eq!(
                local_provider_privacy_note(surface, workload, designer, &local),
                None,
                "{surface:?}/{workload:?}/designer={designer} is not the web chat"
            );
        }
    }
}

#[cfg(test)]
mod panicking_turn_tests {
    //! 21.3: the task that runs a turn on the server is watched. A panic inside
    //! it used to leave the tab with an open reply and no end at all; now it is
    //! a failed turn with the code the chat knows how to retry.

    use super::*;

    #[tokio::test]
    async fn a_turn_that_panics_is_reported_with_its_sentence() {
        let outcome = watched_turn(async {
            panic!("el índice de la sesión venía vacío");
            #[allow(unreachable_code)]
            Ok(())
        })
        .await;

        match outcome {
            Err(detail) => assert!(
                detail.contains("el índice de la sesión venía vacío"),
                "the panic's own words reach the log: {detail}"
            ),
            other => panic!("a panicking turn must be caught, got {other:?}"),
        }
    }

    /// The ordinary ends of a turn are untouched: finished, and failed the way
    /// it always could fail.
    #[tokio::test]
    async fn a_turn_that_finishes_or_fails_is_not_a_crash() {
        assert!(matches!(watched_turn(async { Ok(()) }).await, Ok(Ok(()))));

        let failed = watched_turn(async { Err(anyhow::anyhow!("sin cuota")) }).await;
        match failed {
            Ok(Err(error)) => assert!(error.to_string().contains("sin cuota")),
            other => panic!("an error is not a crash: {other:?}"),
        }
    }

    /// What the tab receives: an error frame whose code is `turn_crashed`, so
    /// the chat words it and leaves the message with its retry.
    #[test]
    fn the_tab_is_told_the_turn_was_cut_by_an_internal_fault() {
        let frame = turn_crashed_frame("sess-1", "boom");
        match frame {
            ServerMessage::Error {
                message,
                session_id,
                code,
            } => {
                assert_eq!(session_id, "sess-1");
                assert_eq!(code.as_deref(), Some("turn_crashed"));
                assert!(message.contains("internal fault"), "{message}");
                assert!(message.contains("boom"), "the detail travels: {message}");
            }
            _ => panic!("a crashed turn is an error frame"),
        }
    }
}
