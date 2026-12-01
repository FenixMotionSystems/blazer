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

    let server_type = request.server_type.trim().to_lowercase();
    // Saving one would only produce a server that can never connect.
    if server_type != "stdio" {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": "only stdio MCP servers are supported for now"
            })),
        );
    }

    let command = request.command.map(|value| value.trim().to_string());
    let url = request.url.map(|value| value.trim().to_string());
    if command.as_deref().unwrap_or("").is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": "stdio MCP servers require a command"
            })),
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

    // The form does not know about the time limit; editing must not lose it.
    let tool_timeout_secs = config
        .mcp_servers
        .get(name)
        .and_then(|server| server.tool_timeout_secs);
    config.mcp_servers.insert(
        name.to_string(),
        blazer_mcp::McpServerConfig {
            name: name.to_string(),
            server_type: server_type.clone(),
            url,
            command,
            args: request.args.unwrap_or_default(),
            env: request.env.unwrap_or_default(),
            headers: std::collections::HashMap::new(),
            bearer_token_env: None,
            tool_timeout_secs,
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
