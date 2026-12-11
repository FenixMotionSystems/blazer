//! `/api/connectors`: the single list of connectors — Blazer's own and the MCP
//! ones — and the switch of each.
//!
//! Design of 01-12, lote 4, task 2: one list, one shape. Every row says what it
//! is (`kind`), where it comes from (`origin`: a native connector, this
//! machine's MCP server, a project's, or the server's own), its state and its
//! switch, and carries its card when it has one. The lote 6 screen of MCP
//! connectors "with a card" is folded in here: the yes to what a connector asks
//! (lote 6, task 2) and the on/off switch (lote 4, task 1) are the same switch
//! seen from two sides, and a version that asks for more is off until the
//! person says yes again.
//!
//! The switches are the server's `~/.blazer/connectors.json`, the same file
//! every agent this server builds reads (`blazer_common::connectors`). A new
//! conversation picks a change up in its prompt; a running one gets a note.

use std::path::Path;
use std::sync::Arc;

use axum::{
    extract::{Path as UrlPath, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use blazer_common::connectors::{connector_by_id, ConnectorsConfig, CONNECTORS};
use blazer_core::agent::McpToolExecutor;
use blazer_mcp::asks::{ConnectorDemands, Demand};
use blazer_mcp::card::ConnectorCard;
use blazer_mcp::McpConnectionManager;

#[derive(serde::Deserialize)]
pub(crate) struct SetConnectorRequest {
    pub enabled: bool,
}

#[derive(serde::Deserialize)]
pub(crate) struct SetMcpConnectorRequest {
    /// The switch: on is the person saying yes to what the connector asks now,
    /// off is taking it back.
    #[serde(alias = "accepted")]
    pub enabled: bool,
}

/// What an MCP connector asks, in the shape a line of text needs.
fn asks_json(demands: Option<&ConnectorDemands>) -> Vec<serde_json::Value> {
    let Some(demands) = demands else {
        return Vec::new();
    };
    demands
        .always_ask
        .iter()
        .map(|tool| serde_json::json!({ "kind": "always_ask", "tool": tool }))
        .chain(
            demands
                .read_only
                .iter()
                .map(|tool| serde_json::json!({ "kind": "read_only", "tool": tool })),
        )
        .chain(
            demands
                .untrusted_output
                .iter()
                .map(|tool| serde_json::json!({ "kind": "untrusted_output", "tool": tool })),
        )
        .collect()
}

/// One MCP row, from what is known about it. Split from the manager so the
/// shapes a card and a version change produce can be checked without a running
/// server (the same reason lote 6 wrote its tests this way).
#[allow(clippy::too_many_arguments)]
fn mcp_row_json(
    name: &str,
    origin: &str,
    switch_on: bool,
    connection_state: &str,
    card: Option<ConnectorCard>,
    demands: Option<ConnectorDemands>,
    increases: Vec<Demand>,
    tools: Vec<String>,
) -> serde_json::Value {
    let parked = switch_on && !increases.is_empty();
    // On means on: switched on and not waiting for a yes to something new.
    let enabled = switch_on && !parked;
    let state = if !switch_on {
        "off"
    } else if parked {
        "parked"
    } else {
        connection_state
    };
    let increases: Vec<_> = increases
        .iter()
        .map(|demand| {
            serde_json::json!({
                "kind": demand.kind(),
                "tool": demand.tool(),
                "detail": demand.describe_en(),
            })
        })
        .collect();
    let card = card.unwrap_or_default();
    serde_json::json!({
        "kind": "mcp",
        "name": name,
        "origin": origin,
        "enabled": enabled,
        "switch_on": switch_on,
        "state": state,
        "parked": parked,
        "id": card.id,
        "version": card.version,
        "name_es": card.name.es,
        "name_en": card.name.en,
        "description_es": card.description.es,
        "description_en": card.description.en,
        "scope": card.scope,
        "asks": asks_json(demands.as_ref()),
        "increases": increases,
        "tools": tools,
        "warnings": card.warnings,
    })
}

/// One MCP connector, as the single list shows it: what its card says, what it
/// asks, what it asks beyond the yes it already has, and its switch.
fn mcp_connector_json(
    manager: &McpConnectionManager,
    name: &str,
    config: &ConnectorsConfig,
) -> serde_json::Value {
    let connection_state = match manager.server_status(name) {
        Some(blazer_mcp::McpServerStatus::Connected { .. }) => "on",
        Some(blazer_mcp::McpServerStatus::Connecting)
        | Some(blazer_mcp::McpServerStatus::Failed { .. }) => "waiting",
        _ => "down",
    };
    mcp_row_json(
        name,
        manager.origin_of(name).as_str(),
        config.is_mcp_enabled(name),
        connection_state,
        manager.card_of(name),
        manager.demands_of(name),
        manager.increases_of(name),
        manager.tool_names_of(name),
    )
}

/// Blazer's own connectors first, then the MCP ones: one array, one screen.
fn connectors_json(
    config: &ConnectorsConfig,
    manager: Option<&McpConnectionManager>,
) -> serde_json::Value {
    let mut rows: Vec<serde_json::Value> = CONNECTORS
        .iter()
        .map(|connector| {
            let enabled = config.is_enabled(connector.id);
            // Decisions of 11-12, questions 26.1 and 26.4: the card says what
            // this connector found where it runs — which key, which file, which
            // helper binaries — or what it looked at and did not find. Nothing
            // here changes where it looks: the probe is the connector's own
            // resolver.
            let (found, missing) = match blazer_core::connector_found(connector.id) {
                Some(blazer_common::connectors::ConnectorFound::Found(detail)) => {
                    (Some(detail), None)
                }
                Some(blazer_common::connectors::ConnectorFound::Missing(detail)) => {
                    (None, Some(detail))
                }
                None => (None, None),
            };
            serde_json::json!({
                "kind": "native",
                "id": connector.id,
                "name": connector.name,
                "description": connector.description,
                "tools": connector.tools.iter().map(|t| t.name()).collect::<Vec<_>>(),
                "enabled": enabled,
                "origin": "native",
                "state": if enabled { "on" } else { "off" },
                // False when this server was built without `blazer-extras`.
                "available": blazer_core::EXTRAS_COMPILED,
                "found": found,
                "missing": missing,
            })
        })
        .collect();
    if let Some(manager) = manager {
        let mut names = manager.server_names();
        names.sort();
        rows.extend(
            names
                .iter()
                .map(|name| mcp_connector_json(manager, name, config)),
        );
    }
    serde_json::json!({ "connectors": rows })
}

/// Switch one native connector in the file at `path`. Errors name what went
/// wrong.
pub(crate) fn switch_connector(path: &Path, id: &str, enabled: bool) -> Result<(), String> {
    let connector = connector_by_id(id).ok_or_else(|| format!("unknown connector '{id}'"))?;
    let mut config = ConnectorsConfig::load_from(path);
    config.set_enabled(connector.id, enabled);
    config
        .save_to(path)
        .map_err(|e| format!("could not save connectors.json: {e}"))
}

/// Switch one MCP connector in the file at `path`. The name has to be one this
/// server has; a name it does not know is refused, not written.
pub(crate) fn switch_mcp_connector(
    path: &Path,
    name: &str,
    enabled: bool,
) -> Result<(), String> {
    let mut config = ConnectorsConfig::load_from(path);
    config.set_mcp_enabled(name, enabled);
    config
        .save_to(path)
        .map_err(|e| format!("could not save connectors.json: {e}"))
}

pub(crate) async fn list_connectors_handler(
    State(state): State<Arc<crate::AppState>>,
) -> impl IntoResponse {
    let manager = crate::mcp_handlers::active_mcp_manager(&state).await;
    let config = ConnectorsConfig::home_path()
        .map(|path| switches_now(&path, manager.as_deref()))
        .unwrap_or_default();
    Json(connectors_json(&config, manager.as_deref()))
}

/// The switches in `path`. Lote 49b: a `connectors.json` from before the MCP
/// switch has no `mcp` map, and the servers in `mcp.json` were working until the
/// upgrade. Reading it under the new rule would show them off — and stop
/// offering them — in silence, so the read migrates them on, once.
fn switches_now(path: &Path, manager: Option<&McpConnectionManager>) -> ConnectorsConfig {
    let servers = manager
        .map(|manager| manager.server_names())
        .unwrap_or_default();
    ConnectorsConfig::load_migrating_mcp_switches(path, &servers)
}

/// `PUT /api/connectors/mcp/{name}`: the switch of an MCP connector. Turning it
/// on is also the yes to what it asks now, which is what clears a version that
/// asked for more.
pub(crate) async fn set_mcp_connector_handler(
    State(state): State<Arc<crate::AppState>>,
    UrlPath(name): UrlPath<String>,
    Json(request): Json<SetMcpConnectorRequest>,
) -> impl IntoResponse {
    let Some(manager) = crate::mcp_handlers::active_mcp_manager(&state).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "no MCP connector to answer for" })),
        );
    };
    if !manager.knows_mcp_server(&name) {
        let mut known = manager.server_names();
        known.sort();
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("unknown MCP connector '{name}'. Configured: {}", known.join(", "))
            })),
        );
    }
    let Some(path) = ConnectorsConfig::home_path() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "no HOME to keep connectors.json in" })),
        );
    };
    // Lote 49b: the migration comes first, so flipping a switch before the list
    // was ever read does not bury the connectors that were working.
    let _ = switches_now(&path, Some(manager.as_ref()));
    if let Err(error) = switch_mcp_connector(&path, &name, request.enabled) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": error })),
        );
    }
    if request.enabled {
        // The yes to the card travels with the switch. A connector with no card
        // has nothing to accept and is simply on.
        let _ = manager.accept(&name);
    }
    let config = ConnectorsConfig::load_from(&path);
    (
        StatusCode::OK,
        Json(connectors_json(&config, Some(manager.as_ref()))),
    )
}

pub(crate) async fn set_connector_handler(
    State(state): State<Arc<crate::AppState>>,
    UrlPath(id): UrlPath<String>,
    Json(request): Json<SetConnectorRequest>,
) -> impl IntoResponse {
    let Some(path) = ConnectorsConfig::home_path() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "no HOME to keep connectors.json in" })),
        );
    };
    match switch_connector(&path, &id, request.enabled) {
        Ok(()) => {
            let manager = crate::mcp_handlers::active_mcp_manager(&state).await;
            (
                StatusCode::OK,
                Json(connectors_json(
                    &ConnectorsConfig::load_from(&path),
                    manager.as_deref(),
                )),
            )
        }
        Err(error) if error.starts_with("unknown connector") => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": error })),
        ),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": error })),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_mcp::types::McpOrigin;
    use std::collections::HashMap;

    fn server(name: &str) -> blazer_mcp::McpServerConfig {
        blazer_mcp::McpServerConfig {
            name: name.to_string(),
            server_type: "stdio".to_string(),
            url: None,
            command: Some(name.to_string()),
            args: vec![],
            env: Default::default(),
            headers: Default::default(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        }
    }

    /// Two connectors that have never connected, one of this machine and one a
    /// project brought: enough to see the rows and their switch.
    fn two_servers() -> McpConnectionManager {
        McpConnectionManager::with_limits_and_origins(
            HashMap::from([
                ("correo".to_string(), server("correo")),
                ("kicad".to_string(), server("kicad")),
            ]),
            HashMap::from([
                ("correo".to_string(), McpOrigin::Local),
                ("kicad".to_string(), McpOrigin::Project),
            ]),
            blazer_mcp::McpLimits::default(),
        )
    }

    fn row<'a>(json: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
        json["connectors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("{name} is listed: {json}"))
    }

    /// Decisions of 11-12, questions 26.1 and 26.4: every one of Blazer's own
    /// connectors arrives with what it found where it runs — one of `found` and
    /// `missing`, never neither and never both — so the card can say it. The
    /// MCP rows, which have no such probe, carry neither.
    #[test]
    fn a_native_connector_says_what_it_found_and_an_mcp_one_does_not() {
        let json = connectors_json(&ConnectorsConfig::default(), None);
        for connector in CONNECTORS {
            let row = row(&json, connector.name);
            let found = row["found"].as_str().filter(|value| !value.is_empty());
            let missing = row["missing"].as_str().filter(|value| !value.is_empty());
            assert!(
                found.is_some() != missing.is_some(),
                "{} says nothing, or everything: found={found:?} missing={missing:?} {json}",
                connector.id
            );
        }

        let manager = two_servers();
        let json = connectors_json(&ConnectorsConfig::default(), Some(&manager));
        let mcp = row(&json, "correo");
        assert_eq!(mcp["kind"], "mcp");
        assert!(mcp["found"].is_null() && mcp["missing"].is_null(), "{json}");
    }

    #[test]
    fn the_list_shows_every_native_connector_with_its_tools_and_switch() {        let json = connectors_json(&ConnectorsConfig::default(), None);
        let youtube = row(&json, "YouTube");
        assert_eq!(youtube["kind"], "native");
        assert_eq!(youtube["origin"], "native");
        assert_eq!(youtube["enabled"], false);
        assert_eq!(youtube["state"], "off");
        assert_eq!(youtube["available"], blazer_core::EXTRAS_COMPILED);
        assert!(youtube["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "youtube_inspect"));
        assert_eq!(
            json["connectors"].as_array().unwrap().len(),
            CONNECTORS.len(),
            "with no MCP server the list is Blazer's own"
        );
    }

    // Design of 01-12, lote 4 task 2: one list. The MCP connectors are rows of
    // the same array, each saying where it came from and whether it is on —
    // and one nobody switched on is off.
    #[test]
    fn the_same_list_carries_the_mcp_connectors_with_where_they_come_from() {
        let manager = two_servers();
        let json = connectors_json(&ConnectorsConfig::default(), Some(&manager));
        assert_eq!(
            json["connectors"].as_array().unwrap().len(),
            CONNECTORS.len() + 2
        );

        let correo = row(&json, "correo");
        assert_eq!(correo["kind"], "mcp");
        assert_eq!(correo["origin"], "local");
        assert_eq!(correo["switch_on"], false);
        assert_eq!(correo["enabled"], false, "a new connector is born off");
        assert_eq!(correo["state"], "off");

        let kicad = row(&json, "kicad");
        assert_eq!(kicad["origin"], "project", "a project brought this one");

        // Switching it on is one file write, and the row says so.
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        switch_mcp_connector(&path, "correo", true).unwrap();
        let json = connectors_json(&ConnectorsConfig::load_from(&path), Some(&manager));
        let correo = row(&json, "correo");
        assert_eq!(correo["switch_on"], true);
        assert_eq!(correo["enabled"], true);
        assert_eq!(correo["state"], "down", "switched on, not connected yet");
    }

    // Lote 49b: a `connectors.json` from before the MCP switch has no `mcp`
    // map, and the servers of then were working. The list the web reads says
    // on, instead of offering nothing and saying nothing about why.
    #[test]
    fn the_list_shows_what_worked_before_the_mcp_switch_as_on() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        std::fs::write(&path, r#"{"enabled":{"youtube":true}}"#).unwrap();

        let manager = two_servers();
        let json = connectors_json(&switches_now(&path, Some(&manager)), Some(&manager));
        assert_eq!(row(&json, "correo")["enabled"], true, "{json}");
        assert_eq!(row(&json, "kicad")["enabled"], true, "{json}");
        assert_eq!(row(&json, "correo")["state"], "down", "on, not connected");
        assert_eq!(row(&json, "YouTube")["enabled"], true, "the native one too");

        let saved = ConnectorsConfig::load_from(&path);
        assert!(saved.is_mcp_enabled("correo"), "and written: {saved:?}");
        assert!(saved.is_enabled("youtube"), "beside the native one: {saved:?}");
    }

    #[test]
    fn switching_writes_the_file_and_an_unknown_id_is_refused() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        switch_connector(&path, "youtube", true).unwrap();
        assert!(ConnectorsConfig::load_from(&path).is_enabled("youtube"));
        switch_connector(&path, "YouTube", false).unwrap();
        assert!(!ConnectorsConfig::load_from(&path).is_enabled("youtube"));
        let error = switch_connector(&path, "ghost", true).unwrap_err();
        assert!(error.starts_with("unknown connector"), "{error}");
    }

    #[test]
    fn an_mcp_switch_is_kept_beside_the_native_ones() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        switch_connector(&path, "youtube", true).unwrap();
        switch_mcp_connector(&path, "correo", true).unwrap();
        let config = ConnectorsConfig::load_from(&path);
        assert!(config.is_enabled("youtube"), "the native one is still there");
        assert!(config.is_mcp_enabled("correo"));
        switch_mcp_connector(&path, "correo", false).unwrap();
        assert!(!ConnectorsConfig::load_from(&path).is_mcp_enabled("correo"));
    }

    fn mail_card() -> blazer_mcp::card::ConnectorCard {
        blazer_mcp::card::ConnectorCard {
            api: 1,
            id: Some("dev.example.mail".to_string()),
            version: Some("0.4.0".to_string()),
            name: blazer_mcp::card::Bilingual {
                es: Some("Correo".to_string()),
                en: Some("Mail".to_string()),
            },
            scope: blazer_mcp::card::ConnectorScope::Server,
            ..blazer_mcp::card::ConnectorCard::default()
        }
    }

    fn mail_demands() -> ConnectorDemands {
        ConnectorDemands {
            always_ask: vec!["mail_send".to_string()],
            read_only: vec!["mail_read".to_string()],
            ..ConnectorDemands::default()
        }
    }

    fn mail_row(switch_on: bool, increases: Vec<Demand>) -> serde_json::Value {
        mcp_row_json(
            "correo",
            "server",
            switch_on,
            "on",
            Some(mail_card()),
            Some(mail_demands()),
            increases,
            vec!["mail_read".to_string(), "mail_send".to_string()],
        )
    }

    // Lote 6 task 2, kept inside the single list: the row says in plain words
    // what the connector asks and what it now asks beyond that.
    #[test]
    fn an_mcp_row_says_what_it_asks_and_what_it_now_asks_beyond_that() {
        let json = mail_row(true, vec![Demand::AlwaysAsk("mail_delete".to_string())]);
        assert_eq!(json["name"], "correo");
        assert_eq!(json["origin"], "server");
        assert_eq!(json["name_es"], "Correo");
        assert_eq!(json["name_en"], "Mail");
        assert_eq!(json["version"], "0.4.0");
        assert_eq!(json["scope"], "server");
        let asks = json["asks"].as_array().unwrap();
        assert!(
            asks.iter()
                .any(|ask| ask["kind"] == "always_ask" && ask["tool"] == "mail_send"),
            "{json}"
        );
        assert!(
            asks.iter()
                .any(|ask| ask["kind"] == "read_only" && ask["tool"] == "mail_read"),
            "{json}"
        );
        assert_eq!(json["increases"][0]["kind"], "always_ask");
        assert_eq!(json["increases"][0]["tool"], "mail_delete");
        assert_eq!(json["accepted"].is_null(), true, "one switch, not two");
        assert_eq!(json["parked"], true, "off until the person says yes again");
        assert_eq!(json["enabled"], false, "a version that asks more is not on");
        assert_eq!(json["state"], "parked");
    }

    #[test]
    fn an_mcp_connector_that_asks_nothing_new_is_on_when_its_switch_is_on() {
        let json = mail_row(true, Vec::new());
        assert_eq!(json["parked"], false);
        assert_eq!(json["enabled"], true);
        assert_eq!(json["state"], "on");
        assert_eq!(json["increases"].as_array().unwrap().len(), 0);
        assert_eq!(json["tools"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_switched_off_connector_says_off_whatever_it_asks() {
        let json = mail_row(false, Vec::new());
        assert_eq!(json["switch_on"], false);
        assert_eq!(json["enabled"], false);
        assert_eq!(json["state"], "off");
    }
}
