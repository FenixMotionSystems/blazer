use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use tracing::warn;

use crate::mcp_config;
use crate::AppState;

use super::{
    McpActionResponse, McpConfigPathResponse, McpConfigRemoveRequest, McpConfigUpsertRequest,
    McpFilterQuery, McpOverviewResponse, McpPromptArgumentView, McpPromptView, McpPromptsResponse,
    McpRegistryEntryView, McpRegistryQuery, McpRegistryResponse, McpResourceView,
    McpResourcesResponse, McpServerView,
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
    }
}

pub(crate) async fn active_mcp_manager(
    state: &AppState,
) -> Option<Arc<blazer_mcp::McpConnectionManager>> {
    state
        .mcp_manager
        .read()
        .await
        .clone()
        .filter(|manager| !manager.server_names().is_empty())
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
    Ok((!manager.server_names().is_empty()).then_some(manager))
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
        // The person's acceptance of the server's read-only hints is kept when
        // the form saves the entry again; this form does not ask about it.
        trust_read_only_hints: previous
            .is_some_and(|server| server.trust_read_only_hints),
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
