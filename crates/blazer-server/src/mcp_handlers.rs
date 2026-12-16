use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use tracing::warn;

use crate::mcp_config;
use crate::AppState;

use super::{
    McpActionResponse, McpConfigPathResponse, McpConfigRemoveRequest, McpConfigUpsertRequest,
    McpFilterQuery, McpOAuthCallbackQuery, McpOverviewResponse, McpPromptArgumentView,
    McpPromptView, McpPromptsResponse, McpRegistryEntryView, McpRegistryQuery,
    McpRegistryResponse, McpResourceView, McpResourcesResponse, McpServerView,
};

pub(crate) fn build_mcp_server_view(
    name: &str,
    manager: &blazer_mcp::McpConnectionManager,
) -> McpServerView {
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
        blazer_mcp::McpServerStatus::Dead { error } => {
            ("down".to_string(), false, Some(error.clone()), None, 0)
        }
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

    // A healthy connection that fails every call still has something to say:
    // the last error of the connector, which is what the screen shows beside
    // its state (03-12).
    let last_error = last_error.or_else(|| manager.last_error(name));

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
        oauth: oauth_label(manager.oauth_state(name)),
    }
}

/// What the web has to say about a server's login: nothing to do, a token that
/// works, or a login to start.
fn oauth_label(state: blazer_mcp::oauth::McpAuthState) -> String {
    match state {
        blazer_mcp::oauth::McpAuthState::NotRequired => "not_required",
        blazer_mcp::oauth::McpAuthState::Authenticated { .. } => "authenticated",
        blazer_mcp::oauth::McpAuthState::Required => "required",
    }
    .to_string()
}

pub(crate) fn build_pending_mcp_server_view(name: &str, server_type: &str) -> McpServerView {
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
        oauth: if matches!(server_type, "http" | "sse") {
            "required".to_string()
        } else {
            "not_required".to_string()
        },
    }
}

pub(crate) async fn active_mcp_manager(
    state: &AppState,
) -> Option<Arc<blazer_mcp::McpConnectionManager>> {
    let manager = state
        .mcp_manager
        .read()
        .await
        .clone()
        .filter(|manager| !manager.server_names().is_empty());
    if let Some(manager) = &manager {
        // Said on every read, so a config edited while the server runs cannot
        // leave the switch behind (03-12).
        manager.set_outbound_allowed(state.config.backend.allow_outbound_api);
    }
    manager
}

/// Applies the config on disk to the one manager. Agents keep the manager they
/// were built with, so swapping it would leave them calling a dead one, and only
/// servers whose config changed get restarted.
pub(crate) async fn reload_mcp_manager_from_disk(
    state: &AppState,
) -> anyhow::Result<Option<Arc<blazer_mcp::McpConnectionManager>>> {
    let configs = mcp_config::McpConfig::load_default()?
        .map(|config| config.mcp_servers)
        .unwrap_or_default();
    let existing = state.mcp_manager.read().await.clone();
    let manager = match existing {
        Some(manager) => manager,
        None => {
            let manager = Arc::new(blazer_mcp::McpConnectionManager::new(HashMap::new()));
            *state.mcp_manager.write().await = Some(manager.clone());
            manager
        }
    };
    manager.reconfigure(configs).await;
    // The backend's closed mode is the manager's too (03-12): this manager is
    // the server's, so nothing it calls goes out when the switch is off.
    manager.set_outbound_allowed(state.config.backend.allow_outbound_api);
    Ok((!manager.server_names().is_empty()).then_some(manager))
}

/// What a closed backend answers when it is asked to call a connector that
/// lives on the network, or `None` when the call may go ahead.
///
/// `backend.allow_outbound_api = false` already stops every server-side tool
/// that reaches the internet. The connectors never went through it — not from
/// the web, not from a coder job, not from a TUI in server mode (lote 46) — so
/// a closed server could still talk to Linear (decided 03-12, question 11).
///
/// Only the remote ones: a connector on stdio runs here, in this machine's own
/// process, and reaches nothing by itself. Refusing it would be closing a door
/// that has no street behind it.
pub(crate) fn outbound_refusal(
    allow_outbound_api: bool,
    server: &str,
    reaches_outside: bool,
) -> Option<String> {
    if allow_outbound_api || !reaches_outside {
        return None;
    }
    Some(format!(
        "Connector '{server}' is reached over the network and backend.allow_outbound_api is false: this backend is closed and nothing of it goes out. A connector that runs on this machine (stdio) still works; the switch is in the server's own configuration file."
    ))
}

/// Whether this backend may use any connector at all: with the outbound switch
/// off, only the ones that run on this machine are left (03-12). `None` is a
/// server with no manager, which has nothing to offer either way.
pub(crate) fn connectors_this_backend_may_use(
    allow_outbound_api: bool,
    manager: Option<&blazer_mcp::McpConnectionManager>,
) -> bool {
    let Some(manager) = manager else {
        return false;
    };
    manager
        .server_names()
        .iter()
        .any(|name| allow_outbound_api || manager.reaches_outside(name) == Some(false))
}

pub(crate) fn mcp_config_path_string() -> Option<String> {
    mcp_config::McpConfig::default_path()
        .ok()
        .map(|path| path.display().to_string())
}

/// What the connectors the server owns offer right now: `GET /api/mcp/tools`.
///
/// `GET /api/mcp` is the settings screen (state, counts, the config's path).
/// This one is for an agent that has to *call* them, so it carries the tools,
/// their whole schemas, their annotations and each server's guide — which is
/// exactly what a `tool_search` on the other side needs and a permission
/// decision needs as much.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpToolsResponse {
    pub(crate) enabled: bool,
    pub(crate) config_path: Option<String>,
    pub(crate) servers: Vec<McpConnectorView>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpConnectorView {
    pub(crate) name: String,
    /// `up`, `waiting` or `down`: the words the client reads.
    pub(crate) state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) instructions: Option<String>,
    /// The last call this connector failed, as `tool: reason`, so a TUI in
    /// server mode shows the same line the web's Connectors screen does
    /// (decided 03-12).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_error: Option<String>,
    pub(crate) tools: Vec<blazer_core::tools::McpToolEntry>,
}

pub(crate) async fn mcp_tools_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    use blazer_core::agent::{McpServerState, McpToolExecutor};

    let Some(manager) = active_mcp_manager(&state).await else {
        return (
            StatusCode::OK,
            axum::Json(McpToolsResponse {
                enabled: false,
                config_path: mcp_config_path_string(),
                servers: vec![],
            }),
        );
    };
    let entries = manager.live_mcp_tools().unwrap_or_default();
    let servers = manager
        .mcp_servers()
        .unwrap_or_default()
        .into_iter()
        .map(|server| McpConnectorView {
            tools: entries
                .iter()
                .filter(|entry| entry.server_name == server.name)
                .cloned()
                .collect(),
            state: match server.state {
                McpServerState::Up { .. } => "up",
                McpServerState::Waiting => "waiting",
                McpServerState::Down => "down",
            }
            .to_string(),
            instructions: server.instructions,
            last_error: server.last_error,
            name: server.name,
        })
        .collect();
    (
        StatusCode::OK,
        axum::Json(McpToolsResponse {
            enabled: true,
            config_path: mcp_config_path_string(),
            servers,
        }),
    )
}

pub(crate) async fn mcp_overview_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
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

pub(crate) async fn mcp_config_path_handler() -> impl IntoResponse {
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

pub(crate) async fn mcp_registry_handler(
    Query(query): Query<McpRegistryQuery>,
) -> impl IntoResponse {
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

/// What the form sent, as the config to save — or why it cannot be saved.
///
/// A remote server is named by its url; a local one needs the command that
/// starts it. What the form does not know about is kept from `previous`: the
/// time limit, the headers and the variable the key comes from.
fn config_from_request(
    request: &McpConfigUpsertRequest,
    previous: Option<&blazer_mcp::McpServerConfig>,
) -> Result<blazer_mcp::McpServerConfig, String> {
    let name = request.name.trim();
    if name.is_empty() {
        return Err("the name of the server is empty".to_string());
    }

    let server_type = request.server_type.trim().to_lowercase();
    let command = request
        .command
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .map(str::to_string);
    let url = request
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string);

    match server_type.as_str() {
        "stdio" => {
            if command.is_none() {
                return Err("a stdio MCP server needs the command that starts it".to_string());
            }
        }
        "http" | "sse" => {
            let url = url
                .clone()
                .ok_or_else(|| "a remote MCP server needs its url".to_string())?;
            if !url.starts_with("http://") && !url.starts_with("https://") {
                // A url can carry its key in the query or as `user:key@`: name it without the key.
                return Err(format!(
                    "'{}' is not an http or https address, so no server can be reached there",
                    blazer_mcp::mask_url(&url)
                ));
            }
        }
        other => {
            return Err(format!(
                "'{other}' is not a transport Blazer has; a server is either stdio or http"
            ))
        }
    }

    let headers = match &request.headers {
        Some(headers) => headers.clone(),
        None => previous.map(|server| server.headers.clone()).unwrap_or_default(),
    };
    let bearer_token_env = match &request.bearer_token_env {
        Some(variable) => Some(variable.trim().to_string()).filter(|value| !value.is_empty()),
        None => previous.and_then(|server| server.bearer_token_env.clone()),
    };

    Ok(blazer_mcp::McpServerConfig {
        name: name.to_string(),
        server_type,
        url,
        command,
        args: request.args.clone().unwrap_or_default(),
        env: request.env.clone().unwrap_or_default(),
        headers,
        bearer_token_env,
        tool_timeout_secs: previous.and_then(|server| server.tool_timeout_secs),
        // The person's answer to «trust its read-only hint», from the checkbox
        // of the form (decision of 11-12, question 23.4). A form that says
        // nothing — an older client — neither turns it on nor throws away an
        // acceptance the file already carries; a new server starts with it off.
        trust_read_only_hints: request.trust_read_only_hints.unwrap_or_else(|| {
            previous.is_some_and(|server| server.trust_read_only_hints)
        }),
        // The form does not write the oauth block yet; an id written by hand in
        // `mcp.json` survives an edit from the web.
        oauth: previous.and_then(|server| server.oauth.clone()),
    })
}

pub(crate) async fn mcp_config_upsert_handler(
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

    let mut config = match mcp_config::McpConfig::load_or_default() {
        Ok(config) => config,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            );
        }
    };

    let previous = config.mcp_servers.get(name).cloned();
    let saved = match config_from_request(&request, previous.as_ref()) {
        Ok(server) => server,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({ "error": error })),
            );
        }
    };
    let server_type = saved.server_type.clone();
    config.mcp_servers.insert(name.to_string(), saved);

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

pub(crate) async fn mcp_reload_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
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

pub(crate) async fn mcp_config_remove_handler(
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

pub(crate) async fn mcp_connect_handler(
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

pub(crate) async fn mcp_disconnect_handler(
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

    // `/mcp disconnect` is the switch off, remembered (decision of 11-12,
    // question 24.1): the next start does not bring it back. A file that cannot
    // be written is reported beside the connection that was closed anyway.
    let warning = manager.disconnect(name).await.err();
    (
        StatusCode::OK,
        axum::Json(serde_json::json!(McpActionResponse {
            enabled: true,
            config_path: mcp_config_path_string(),
            server: build_mcp_server_view(name, &manager),
            message: warning,
        })),
    )
}

pub(crate) async fn mcp_restart_handler(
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

pub(crate) async fn mcp_resources_handler(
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

pub(crate) async fn mcp_prompts_handler(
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

/// The address a person's browser uses to reach this server, which is where the
/// callback of a login has to land.
///
/// The request is asked first because a proxy in front knows what the browser
/// dialled: the host it asked for and the scheme it used. `BLAZER_SERVER_URL`
/// is the fallback — it is the address this process was started with, correct
/// when no proxy renames anything.
pub(crate) fn public_base(headers: &HeaderMap) -> Option<String> {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|host| !host.is_empty());
    if let Some(host) = host {
        let scheme = headers
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok())
            .map(|value| value.split(',').next().unwrap_or(value).trim())
            .filter(|scheme| *scheme == "http" || *scheme == "https")
            .unwrap_or("http");
        return Some(format!("{scheme}://{host}"));
    }
    std::env::var("BLAZER_SERVER_URL")
        .ok()
        .map(|url| url.trim().trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
}

/// The page a person sees in the browser when a login ends here. Both
/// languages: whoever is looking did not choose one in this tab.
fn login_page(title: &str, detail_es: &str, detail_en: &str) -> Html<String> {
    Html(format!(
        "<!doctype html><html lang=\"es\"><head><meta charset=\"utf-8\">\
<title>Blazer · MCP</title><style>\
body{{font-family:system-ui,sans-serif;margin:3rem;line-height:1.6;color:#1b1b1b;max-width:40rem}}\
h1{{font-size:1.4rem}}p{{margin:0.4rem 0}}[lang=en]{{color:#555}}\
</style></head><body><h1>{}</h1><p>{}</p><p lang=\"en\">{}</p></body></html>",
        escape_html(title),
        escape_html(detail_es),
        escape_html(detail_en)
    ))
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Starts a login for a server whose keys live here: it answers with the url
/// the person has to open, and the callback route finishes it.
pub(crate) async fn mcp_oauth_start_handler(
    Path(name): Path<String>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let Some(manager) = active_mcp_manager(&state).await else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "MCP no configurado en este server" })),
        )
            .into_response();
    };
    let name = name.trim();
    let Some(base) = public_base(&headers) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": "this server does not know the address a browser reaches it at; set BLAZER_SERVER_URL"
            })),
        )
            .into_response();
    };
    let redirect_uri = format!("{base}/api/mcp/oauth/callback");
    match manager.start_login(name, &redirect_uri).await {
        Ok(start) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "server": name,
                "authorizeUrl": start.auth_url,
                "state": start.state,
                "redirectUri": redirect_uri,
            })),
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

/// Where the browser comes back with the code. The state names the login, so a
/// wrong one is refused instead of exchanging somebody else's code.
pub(crate) async fn mcp_oauth_callback_handler(
    Query(query): Query<McpOAuthCallbackQuery>,
    State(state): State<Arc<AppState>>,
) -> Response {
    let manager = active_mcp_manager(&state).await;
    answer_oauth_callback(manager.as_deref(), &query).await
}

/// Everything the callback route decides, once the manager is in hand — the
/// state it was given, the error a server may send instead of a code, and the
/// page the person reads. Kept apart from the route so a test can answer a
/// callback without building a whole server around it.
pub(crate) async fn answer_oauth_callback(
    manager: Option<&blazer_mcp::McpConnectionManager>,
    query: &McpOAuthCallbackQuery,
) -> Response {
    if let Some(error) = query.error.as_deref() {
        warn!(
            error = %error,
            reason = query.error_description.as_deref().unwrap_or(""),
            "the authorization server refused an MCP login"
        );
        return (
            StatusCode::BAD_REQUEST,
            login_page(
                "No se pudo conectar",
                "El servidor no ha autorizado el acceso. Puedes cerrar esta pestaña y volver a Blazer.",
                "The server did not authorize access. You can close this tab and go back to Blazer.",
            ),
        )
            .into_response();
    }
    let (Some(code), Some(minted)) = (query.code.as_deref(), query.state.as_deref()) else {
        return (
            StatusCode::BAD_REQUEST,
            login_page(
                "Falta algo",
                "La respuesta no traía el código y el estado de la petición. Empieza el inicio de sesión otra vez desde Blazer.",
                "The answer carried no code and state. Start the login again from Blazer.",
            ),
        )
            .into_response();
    };
    let Some(manager) = manager else {
        return (
            StatusCode::BAD_REQUEST,
            login_page(
                "MCP no configurado",
                "Este servidor no tiene MCP configurados.",
                "This server has no MCP servers configured.",
            ),
        )
            .into_response();
    };
    match manager.finish_login(code, minted).await {
        Ok(server) => (
            StatusCode::OK,
            login_page(
                &format!("Conectado: {server}"),
                "Ya está: puedes cerrar esta pestaña y volver a Blazer.",
                "Connected: you can close this tab and go back to Blazer.",
            ),
        )
            .into_response(),
        Err(error) => {
            warn!(error = %error, "an MCP login could not be finished");
            (
                StatusCode::BAD_REQUEST,
                login_page(
                    "No se pudo conectar",
                    "El inicio de sesión no se pudo completar. Vuelve a Blazer y empiézalo otra vez.",
                    "The login could not be completed. Go back to Blazer and start it again.",
                ),
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_mcp::McpServerConfig;
    use std::collections::HashMap;

    fn request(server_type: &str) -> McpConfigUpsertRequest {
        McpConfigUpsertRequest {
            name: "remote".to_string(),
            server_type: server_type.to_string(),
            command: None,
            args: None,
            env: None,
            url: None,
            headers: None,
            bearer_token_env: None,
            trust_read_only_hints: None,
        }
    }

    /// The whole point of the lot: a remote server can be saved from the web
    /// instead of being refused.
    #[test]
    fn a_remote_server_is_saved_with_its_url_and_the_variable_of_its_key() {
        let request = McpConfigUpsertRequest {
            url: Some("https://mcp.example.com/mcp".to_string()),
            bearer_token_env: Some("MAIL_MCP_KEY".to_string()),
            ..request("http")
        };

        let config = config_from_request(&request, None).expect("a remote server was refused");
        assert_eq!(config.server_type, "http");
        assert_eq!(config.url.as_deref(), Some("https://mcp.example.com/mcp"));
        assert_eq!(config.bearer_token_env.as_deref(), Some("MAIL_MCP_KEY"));
        assert!(config.command.is_none(), "a remote server keeps no command");
    }

    #[test]
    fn a_remote_server_without_a_url_is_refused_and_says_so() {
        let error = config_from_request(&request("http"), None)
            .expect_err("a remote server without a url was saved");
        assert!(error.contains("url"), "{error}");
    }

    #[test]
    fn a_url_that_is_not_http_is_refused() {
        let request = McpConfigUpsertRequest {
            url: Some("mcp://example.com".to_string()),
            ..request("http")
        };
        let error = config_from_request(&request, None).expect_err("a url that cannot be reached");
        assert!(error.contains("http"), "{error}");
    }

    /// A url refused for its scheme is still a url with a key in its query;
    /// the error names the server and must not print that key.
    #[test]
    fn a_refused_url_does_not_print_its_key_in_the_error() {
        let request = McpConfigUpsertRequest {
            url: Some("ftp://host/x?api_key=SECRETO123".to_string()),
            ..request("http")
        };
        let error = config_from_request(&request, None).expect_err("a url that cannot be reached");
        assert!(error.contains("http"), "{error}");
        assert!(!error.contains("SECRETO123"), "the error prints the key: {error}");
    }

    #[test]
    fn a_local_server_still_needs_the_command_that_starts_it() {
        let error = config_from_request(&request("stdio"), None)
            .expect_err("a stdio server without a command was saved");
        assert!(error.contains("command"), "{error}");
    }

    #[test]
    fn a_transport_nobody_has_is_refused_instead_of_saved_broken() {
        let error = config_from_request(&request("websocket"), None)
            .expect_err("an unknown transport was saved");
        assert!(error.contains("websocket"), "{error}");
    }

    /// The form knows the name, the url and the key variable; the rest of the
    /// file entry is not its business, and editing a server must not throw it
    /// away.
    #[test]
    fn what_the_form_does_not_know_about_survives_an_edit() {
        let previous = McpServerConfig {
            name: "remote".to_string(),
            server_type: "http".to_string(),
            url: Some("https://mcp.example.com/mcp".to_string()),
            command: None,
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::from([(
                "X-Api-Key".to_string(),
                "${BLAZER_TEST_HEADER}".to_string(),
            )]),
            bearer_token_env: Some("BLAZER_TEST_KEY".to_string()),
            tool_timeout_secs: Some(1800),
            trust_read_only_hints: false,
            oauth: Some(blazer_mcp::OAuthClientConfig {
                client_id: Some("a-client-written-by-hand".to_string()),
                client_secret: Some("a-secret-written-by-hand".to_string()),
                scopes: None,
            }),
        };
        let request = McpConfigUpsertRequest {
            url: Some("https://mcp.example.com/mcp".to_string()),
            ..request("http")
        };

        let config = config_from_request(&request, Some(&previous)).expect("the edit was refused");
        assert_eq!(config.tool_timeout_secs, Some(1800));
        assert_eq!(
            config.headers.get("X-Api-Key").map(String::as_str),
            Some("${BLAZER_TEST_HEADER}")
        );
        assert_eq!(config.bearer_token_env.as_deref(), Some("BLAZER_TEST_KEY"));
        assert_eq!(
            config
                .oauth
                .as_ref()
                .and_then(|oauth| oauth.client_id.as_deref()),
            Some("a-client-written-by-hand"),
            "an edit from the web threw the oauth client away"
        );
    }

    /// Decision of 11-12, question 23.4: whether a server's «this only reads»
    /// counts is the person's answer, and it is a box in the form now. Off by
    /// default on a server the form adds; an edit keeps what the file says
    /// unless the form answers.
    #[test]
    fn the_checkbox_of_read_only_hints_is_what_gets_saved() {
        /// The same form again, with the box as the person left it.
        fn stdio(trust: Option<bool>) -> McpConfigUpsertRequest {
            McpConfigUpsertRequest {
                command: Some("run-me".to_string()),
                trust_read_only_hints: trust,
                ..request("stdio")
            }
        }

        let off_by_default =
            config_from_request(&stdio(None), None).expect("a stdio server was refused");
        assert!(
            !off_by_default.trust_read_only_hints,
            "a server added without answering the box does not get the hint for free"
        );

        let config = config_from_request(&stdio(Some(true)), None).expect("the box was refused");
        assert!(config.trust_read_only_hints);

        // An edit from a client that does not know the box keeps the file's
        // answer instead of turning it off behind the person's back.
        let edit = config_from_request(&stdio(None), Some(&config)).expect("the edit was refused");
        assert!(edit.trust_read_only_hints, "an edit threw the yes away");

        // And saying no in the box is saying no.
        let config = config_from_request(&stdio(Some(false)), Some(&edit)).expect("the box failed");
        assert!(!config.trust_read_only_hints);
    }

    /// A config read back after saving must not print a key it carries.
    #[test]
    fn a_saved_remote_config_never_carries_the_key_itself() {
        std::env::set_var("BLAZER_TEST_SAVED_KEY", "s3cret-value");
        let request = McpConfigUpsertRequest {
            url: Some("https://mcp.example.com/mcp".to_string()),
            bearer_token_env: Some("BLAZER_TEST_SAVED_KEY".to_string()),
            ..request("http")
        };

        let config = config_from_request(&request, None).expect("a remote server was refused");
        let saved = serde_json::to_string(&config).expect("a config is not JSON");
        assert!(saved.contains("bearerTokenEnv"), "{saved}");
        assert!(!saved.contains("s3cret-value"), "{saved}");
        assert!(
            !format!("{config:?}").contains("s3cret-value"),
            "the config prints its key"
        );
    }

    /// A stand-in connector: the handshake, one tool with its card, and a guide.
    fn stand_in_connector() -> McpServerConfig {
        let script = r#"
answer() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
while read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":([0-9]+).*/\1/p')
  case "$line" in
    *'"initialize"'*) answer "$id" '{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"stand-in","version":"1"},"instructions":"Read the inbox; ask before sending."}' ;;
    *'tools/list'*) answer "$id" '{"tools":[{"name":"mail_read","description":"Reads the inbox","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]}' ;;
    *'"ping"'*) answer "$id" '{}' ;;
  esac
done
"#;
        McpServerConfig {
            name: "correo".to_string(),
            server_type: "stdio".to_string(),
            url: None,
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), script.to_string()],
            env: HashMap::new(),
            headers: HashMap::new(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        }
    }

    #[tokio::test]
    async fn the_connectors_the_server_owns_are_published_with_their_tools() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::project_root_tests::test_state_with_worktrees_dir(dir.path());
        let manager = Arc::new(blazer_mcp::McpConnectionManager::new(HashMap::from([(
            "correo".to_string(),
            stand_in_connector(),
        )])));
        // A connector is off until the person switches it on (lote 4 of the
        // 01-12 design): this test is about what a switched-on connector
        // publishes, so it starts there.
        let switches = dir.path().join("connectors.json");
        let mut config = blazer_common::connectors::ConnectorsConfig::default();
        config.set_mcp_enabled("correo", true);
        config.save_to(&switches).unwrap();
        manager.set_connectors_path(Some(switches));
        manager.connect_all().await.unwrap();
        *state.mcp_manager.write().await = Some(manager);
        let state = Arc::new(state);

        let response = mcp_tools_handler(State(state)).await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(body["enabled"], true, "{body}");
        let servers = body["servers"].as_array().expect("a list of servers");
        assert_eq!(servers.len(), 1, "{body}");
        assert_eq!(servers[0]["name"], "correo");
        assert_eq!(servers[0]["state"], "up");
        // Its guide travels: it is the connector's `guide.md`.
        assert_eq!(
            servers[0]["instructions"],
            "Read the inbox; ask before sending."
        );
        let tools = servers[0]["tools"].as_array().expect("its tools");
        assert_eq!(tools.len(), 1, "{body}");
        assert_eq!(tools[0]["serverName"], "correo");
        assert_eq!(tools[0]["toolName"], "mail_read");
        assert_eq!(tools[0]["inputSchema"]["type"], "object");
        // The hint is how a client knows whether to ask, so it travels too.
        // The name is this wire's (`McpToolEntry` in camelCase), not the MCP
        // handshake's `readOnlyHint`: the handshake was mapped when it arrived.
        assert_eq!(tools[0]["annotations"]["readOnly"], true);
    }

    #[tokio::test]
    async fn a_server_with_no_connectors_publishes_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            dir.path(),
        ));

        let response = mcp_tools_handler(State(state)).await.into_response();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(body["enabled"], false, "{body}");
        assert_eq!(body["servers"].as_array().map(Vec::len), Some(0), "{body}");
    }
}

#[cfg(test)]
mod oauth_tests {
    use super::*;
    use axum::{
        body::Body,
        http::HeaderValue,
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;
    use std::collections::HashMap;

    /// A credential store of this test's own, with the binary's env lock held
    /// for as long as it lives.
    ///
    /// `BLAZER_AUTH_FILE` is process-wide and the backend tests of this same
    /// binary point it at files of theirs; without the lock, a login here writes
    /// its token wherever another test happened to be pointing at that moment,
    /// and then reads it back from somewhere else. That is not a theory: with
    /// the whole suite, this test found no token at all.
    struct OwnStore {
        _guard: std::sync::MutexGuard<'static, ()>,
        previous: Option<std::ffi::OsString>,
        path: std::path::PathBuf,
    }

    impl OwnStore {
        fn in_dir(dir: &std::path::Path) -> Self {
            let guard = crate::test_env::env_lock()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let path = dir.join("auth.json");
            let previous = std::env::var_os("BLAZER_AUTH_FILE");
            // SAFETY: the binary's env lock is held, which is how every test in
            // this binary touches the environment.
            unsafe {
                std::env::set_var("BLAZER_AUTH_FILE", &path);
            }
            Self {
                _guard: guard,
                previous,
                path,
            }
        }
    }

    impl Drop for OwnStore {
        fn drop(&mut self) {
            // SAFETY: the lock is still held here — `drop` runs before the
            // fields, and the guard is one of them.
            unsafe {
                match self.previous.take() {
                    Some(previous) => std::env::set_var("BLAZER_AUTH_FILE", previous),
                    None => std::env::remove_var("BLAZER_AUTH_FILE"),
                }
            }
        }
    }

    /// An authorization server that describes itself and takes a code back:
    /// the two things the callback route needs to finish a login.
    async fn spawn_auth_server() -> String {
        async fn metadata(State(base): State<String>) -> Json<serde_json::Value> {
            Json(json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "registration_endpoint": format!("{base}/register"),
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
            }))
        }
        async fn register() -> Json<serde_json::Value> {
            Json(json!({ "client_id": "client-of-the-fake-server" }))
        }
        async fn token() -> Json<serde_json::Value> {
            Json(json!({
                "access_token": "access-from-the-callback-test",
                "refresh_token": "refresh-from-the-callback-test",
                "expires_in": 3600,
            }))
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("no local port");
        let base = format!("http://{}", listener.local_addr().expect("no address"));
        let app = Router::new()
            .route("/.well-known/oauth-authorization-server", get(metadata))
            .route("/register", post(register))
            .route("/token", post(token))
            .with_state(base.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        base
    }

    /// A manager with one remote server, which is all a login needs.
    fn manager_with(name: &str, url: &str) -> blazer_mcp::McpConnectionManager {
        let config = blazer_mcp::McpServerConfig {
            name: name.to_string(),
            server_type: "http".to_string(),
            url: Some(url.to_string()),
            command: None,
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::new(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        };
        blazer_mcp::McpConnectionManager::new(HashMap::from([(name.to_string(), config)]))
    }

    async fn body_of(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap_or_default();
        (status, String::from_utf8_lossy(&bytes).to_string())
    }

    /// The address the callback has to come back to is the one the browser
    /// dialled, and a proxy in front is what knows it.
    #[test]
    fn the_callback_address_comes_from_the_request_a_browser_made() {
        let mut headers = HeaderMap::new();
        headers.insert(axum::http::header::HOST, HeaderValue::from_static("blazer.example.com"));
        assert_eq!(
            public_base(&headers).as_deref(),
            Some("http://blazer.example.com")
        );

        headers.insert(
            "x-forwarded-proto",
            HeaderValue::from_static("https, http"),
        );
        assert_eq!(
            public_base(&headers).as_deref(),
            Some("https://blazer.example.com"),
            "a proxy that terminates tls says so in the first value"
        );

        // The page a person reads is in both languages and carries no code.
        let page = login_page("Conectado: figma", "Ya está.", "Connected.").0;
        assert!(page.contains("Conectado: figma") && page.contains("Connected."));
    }

    /// A callback that names a login this server started finishes it: the code
    /// is exchanged and the token is kept.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_callback_with_a_real_state_keeps_the_token() {
        let dir = tempfile::tempdir().expect("no temp dir");
        let _store = OwnStore::in_dir(dir.path());
        let auth_base = spawn_auth_server().await;
        let name = format!("callback-{}", std::process::id());
        let manager = manager_with(&name, &format!("{auth_base}/mcp"));
        let start = manager
            .start_login(&name, "http://127.0.0.1:9/api/mcp/oauth/callback")
            .await
            .expect("the login did not start");

        let query = McpOAuthCallbackQuery {
            code: Some("the-code".to_string()),
            state: Some(start.state.clone()),
            error: None,
            error_description: None,
        };
        let response = answer_oauth_callback(Some(&manager), &query).await;
        let (status, body) = body_of(response).await;

        assert_eq!(status, StatusCode::OK, "the callback was refused: {body}");
        assert!(
            body.contains("Conectado") && body.contains("Connected"),
            "the page is not in both languages: {body}"
        );
        let token = blazer_mcp::oauth::get_mcp_token(&name)
            .expect("the token did not reach the credential store");
        assert_eq!(token.access_token, "access-from-the-callback-test");
        assert_eq!(
            token.refresh_token.as_deref(),
            Some("refresh-from-the-callback-test"),
            "the refresh token was thrown away"
        );
    }

    /// The whole way round, as a browser walks it: the login button asks the
    /// start route at the address the person is actually on, the browser is sent
    /// to the authorization server with that same address to come back to, and
    /// the way back finishes the login — **with no bearer token at all**, because
    /// it is a navigation across origins and not a fetch of this app.
    ///
    /// That last part is what had to be fixed: the callback sat behind the
    /// account check like every other route, so the one request the browser
    /// makes without a token was the one request answered `401` (lote 119).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_browser_with_no_token_of_this_app_finishes_the_login() {
        use tower::ServiceExt;

        let auth_base = spawn_auth_server().await;
        let dir = tempfile::tempdir().expect("no temp dir");
        let store = OwnStore::in_dir(dir.path());
        let state = crate::project_root_tests::test_state_with_outbound(dir.path(), true);
        let name = format!("way-back-{}", std::process::id());
        let manager = Arc::new(manager_with(&name, &format!("{auth_base}/mcp")));
        *state.mcp_manager.write().await = Some(Arc::clone(&manager));
        let state = Arc::new(state);

        // Behind the proxy of a real deployment, which is where the address the
        // browser dialled comes from.
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("blazer.example.com"),
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        let (status, body) = body_of(
            mcp_oauth_start_handler(Path(name.clone()), State(Arc::clone(&state)), headers).await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let start: serde_json::Value = serde_json::from_str(&body).expect("the start is not JSON");
        assert_eq!(
            start["redirectUri"],
            "https://blazer.example.com/api/mcp/oauth/callback",
            "{start}"
        );
        let authorize = start["authorizeUrl"]
            .as_str()
            .expect("the start answered no address to open");
        assert!(
            authorize.contains(
                "redirect_uri=https%3A%2F%2Fblazer.example.com%2Fapi%2Fmcp%2Foauth%2Fcallback"
            ),
            "the authorization server is not told where to send the person back: {authorize}"
        );
        let minted = start["state"]
            .as_str()
            .expect("the start answered no state")
            .to_string();

        // The browser comes back the way an authorization server sends it: a
        // plain GET, following a redirect, with no Authorization header.
        let app = crate::browser_routes().with_state(Arc::clone(&state));
        let request = axum::http::Request::builder()
            .uri(format!("/api/mcp/oauth/callback?code=the-code&state={minted}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app
            .oneshot(request)
            .await
            .expect("the way back answered nothing");
        let (status, page) = body_of(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "the browser that came back was turned away: {page}"
        );
        assert!(
            page.contains(&format!("Conectado: {name}")) && page.contains("Connected"),
            "the page is not in both languages: {page}"
        );

        // And the server kept what it went out for, with the permissions of a
        // secret: the browser never sees it, the page above carries no code and
        // no token.
        let token = blazer_mcp::oauth::get_mcp_token(&name)
            .expect("the token did not reach the credential store");
        assert_eq!(token.access_token, "access-from-the-callback-test");
        assert_eq!(
            token.refresh_token.as_deref(),
            Some("refresh-from-the-callback-test"),
            "the refresh token was thrown away: the token could not be renewed"
        );
        assert!(
            !page.contains("the-code") && !page.contains("access-from"),
            "the page gives the token away: {page}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&store.path)
                .expect("the credential store was not written")
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "the token is not a secret on disk: {:o}",
                mode & 0o777
            );
        }

        // The screen stops offering the button once the connector is in.
        assert_eq!(
            build_mcp_server_view(&name, &manager).oauth,
            "authenticated",
            "the connector that just logged in is still shown as waiting"
        );
    }

    /// A state nobody started, and a callback that carries no code, are refused
    /// and leave nothing behind.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_callback_with_a_state_nobody_started_is_refused() {
        let auth_base = spawn_auth_server().await;
        let name = format!("nobody-{}", std::process::id());
        let manager = manager_with(&name, &format!("{auth_base}/mcp"));

        let query = McpOAuthCallbackQuery {
            code: Some("a-code".to_string()),
            state: Some("a-state-nobody-minted".to_string()),
            error: None,
            error_description: None,
        };
        let (status, body) = body_of(answer_oauth_callback(Some(&manager), &query).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            !blazer_mcp::oauth::get_mcp_token(&name).is_some(),
            "a refused callback kept a token"
        );

        let missing = McpOAuthCallbackQuery {
            code: None,
            state: None,
            error: Some("access_denied".to_string()),
            error_description: Some("the person said no".to_string()),
        };
        let (status, body) = body_of(answer_oauth_callback(Some(&manager), &missing).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("No se pudo conectar"), "{body}");

        // And a server with no MCP configured at all says so instead of
        // panicking on a callback nobody can answer.
        let (status, _) = body_of(answer_oauth_callback(None, &query).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // Decision of 03-12, question 11: closed means closed for the connectors
    // too, and only for the ones that go out.
    #[test]
    fn a_closed_backend_refuses_a_remote_connector_and_lets_a_local_one_be() {
        let refused = outbound_refusal(false, "linear", true)
            .expect("a closed backend does not reach a remote connector");
        assert!(refused.contains("linear"), "{refused}");
        assert!(refused.contains("allow_outbound_api"), "{refused}");
        assert!(
            refused.contains("stdio"),
            "it says what still works: {refused}"
        );

        // A connector on this machine reaches nothing by itself.
        assert_eq!(outbound_refusal(false, "local", false), None);
        // And an open backend may reach both.
        assert_eq!(outbound_refusal(true, "linear", true), None);
    }

    #[test]
    fn a_closed_backend_offers_no_connector_when_every_one_of_them_goes_out() {
        use blazer_mcp::{McpConnectionManager, McpServerConfig};
        use std::collections::HashMap;

        let base = |name: &str, server_type: &str| McpServerConfig {
            name: name.to_string(),
            server_type: server_type.to_string(),
            url: None,
            command: None,
            args: Vec::new(),
            env: HashMap::new(),
            headers: HashMap::new(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        };
        let remote = McpServerConfig {
            url: Some("https://mcp.linear.app/sse".to_string()),
            ..base("linear", "http")
        };
        let local = McpServerConfig {
            command: Some("echo".to_string()),
            ..base("local", "stdio")
        };
        let mut configs = HashMap::new();
        configs.insert(remote.name.clone(), remote);
        let only_remote = McpConnectionManager::new(configs);
        configs = HashMap::new();
        configs.insert(local.name.clone(), local);
        let only_local = McpConnectionManager::new(configs);

        assert!(!connectors_this_backend_may_use(false, Some(&only_remote)));
        assert!(connectors_this_backend_may_use(false, Some(&only_local)));
        assert!(connectors_this_backend_may_use(true, Some(&only_remote)));
        assert!(!connectors_this_backend_may_use(true, None));
    }
}
