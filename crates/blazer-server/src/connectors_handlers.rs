//! `/api/connectors`: list Blazer's own connectors and switch them on or off,
//! and show what the MCP connectors ask of the person.
//!
//! The switches are the server's `~/.blazer/connectors.json`, the same file
//! every agent this server builds reads (`blazer_common::connectors`). A new
//! conversation picks a change up in its prompt; a running one gets a note.
//!
//! Design of 01-12, §3.4, lote 6 task 2: an MCP connector's card says what it
//! asks — the tools that ask every time, the ones that only read — and that is
//! said in plain words here, where the person says yes. A version that asks
//! for more than the accepted one is off, and this page is where it is turned
//! back on.

use std::path::Path;
use std::sync::Arc;

use axum::{
    extract::{Path as UrlPath, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use blazer_common::connectors::{connector_by_id, ConnectorsConfig, CONNECTORS};
use blazer_mcp::asks::{ConnectorDemands, Demand};
use blazer_mcp::card::ConnectorCard;

#[derive(serde::Deserialize)]
pub(crate) struct SetConnectorRequest {
    pub enabled: bool,
}

#[derive(serde::Deserialize)]
pub(crate) struct SetMcpConnectorRequest {
    /// The person's yes to what the connector asks now, or taking it back.
    pub accepted: bool,
}

/// One MCP connector, as the Connectors screen shows it: what its card says,
/// what it asks, and what it asks beyond the yes it already has.
fn mcp_connector_json(
    name: &str,
    card: ConnectorCard,
    demands: ConnectorDemands,
    increases: Vec<Demand>,
) -> serde_json::Value {
    let asks: Vec<_> = demands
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
        .collect();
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
    serde_json::json!({
        "name": name,
        "id": card.id,
        "version": card.version,
        "name_es": card.name.es,
        "name_en": card.name.en,
        "description_es": card.description.es,
        "description_en": card.description.en,
        "scope": card.scope,
        "asks": asks,
        "increases": increases,
        // Off until the person says yes again, when it asks for more.
        "accepted": increases.is_empty(),
        "parked": !increases.is_empty(),
        "warnings": card.warnings,
    })
}

/// Every MCP connector this server has read a card from, with what it asks.
pub(crate) fn mcp_connectors_json(
    manager: Option<&blazer_mcp::McpConnectionManager>,
) -> serde_json::Value {
    let mut connectors = Vec::new();
    if let Some(manager) = manager {
        let mut names: Vec<String> = manager.cards().into_keys().collect();
        names.sort();
        for name in names {
            let (Some(card), Some(demands)) = (manager.card_of(&name), manager.demands_of(&name))
            else {
                continue;
            };
            connectors.push(mcp_connector_json(
                &name,
                card,
                demands,
                manager.increases_of(&name),
            ));
        }
    }
    serde_json::json!(connectors)
}

/// Every connector Blazer ships with, and whether it is on.
pub(crate) fn connectors_json(config: &ConnectorsConfig) -> serde_json::Value {
    let connectors: Vec<_> = CONNECTORS
        .iter()
        .map(|connector| {
            serde_json::json!({
                "id": connector.id,
                "name": connector.name,
                "description": connector.description,
                "tools": connector.tools.iter().map(|t| t.name()).collect::<Vec<_>>(),
                "enabled": config.is_enabled(connector.id),
                // False when this server was built without `blazer-extras`.
                "available": blazer_core::EXTRAS_COMPILED,
            })
        })
        .collect();
    serde_json::json!({ "connectors": connectors })
}

/// Switch one connector in the file at `path`. Errors name what went wrong.
pub(crate) fn switch_connector(path: &Path, id: &str, enabled: bool) -> Result<(), String> {
    let connector = connector_by_id(id).ok_or_else(|| format!("unknown connector '{id}'"))?;
    let mut config = ConnectorsConfig::load_from(path);
    config.set_enabled(connector.id, enabled);
    config
        .save_to(path)
        .map_err(|e| format!("could not save connectors.json: {e}"))
}

pub(crate) async fn list_connectors_handler(
    State(state): State<Arc<crate::AppState>>,
) -> impl IntoResponse {
    let manager = crate::mcp_handlers::active_mcp_manager(&state).await;
    let mut answer = connectors_json(&ConnectorsConfig::load());
    if let Some(object) = answer.as_object_mut() {
        object.insert("mcp".to_string(), mcp_connectors_json(manager.as_deref()));
    }
    Json(answer)
}

/// `PUT /api/connectors/mcp/{name}`: the person says yes to what an MCP
/// connector asks now, or takes that yes back.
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
    let outcome = if request.accepted {
        manager.accept(&name).map(|_| ())
    } else {
        manager.withdraw(&name)
    };
    match outcome {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "mcp": mcp_connectors_json(Some(manager.as_ref()))
            })),
        ),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": error })),
        ),
    }
}

pub(crate) async fn set_connector_handler(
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
        Ok(()) => (
            StatusCode::OK,
            Json(connectors_json(&ConnectorsConfig::load_from(&path))),
        ),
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

    #[test]
    fn the_list_shows_every_connector_with_its_tools_and_switch() {
        let json = connectors_json(&ConnectorsConfig::default());
        let youtube = json["connectors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "youtube")
            .expect("youtube is listed");
        assert_eq!(youtube["name"], "YouTube");
        assert_eq!(youtube["enabled"], false);
        assert_eq!(youtube["available"], blazer_core::EXTRAS_COMPILED);
        assert!(youtube["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "youtube_inspect"));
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

    // Design of 01-12, §3.4, lote 6 task 2: the Connectors screen gets what the
    // connector asks, in the shape a line of text needs, and whether it is off
    // waiting for a yes.
    #[test]
    fn an_mcp_connector_says_what_it_asks_and_what_it_now_asks_beyond_that() {
        let json = mcp_connector_json(
            "correo",
            mail_card(),
            mail_demands(),
            vec![Demand::AlwaysAsk("mail_delete".to_string())],
        );
        assert_eq!(json["name"], "correo");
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
        assert_eq!(json["accepted"], false);
        assert_eq!(json["parked"], true, "off until the person says yes again");
    }

    #[test]
    fn a_connector_that_asks_nothing_new_is_on() {
        let json = mcp_connector_json("correo", mail_card(), mail_demands(), Vec::new());
        assert_eq!(json["accepted"], true);
        assert_eq!(json["parked"], false);
        assert_eq!(json["increases"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn with_no_manager_the_mcp_list_is_empty_and_that_is_not_an_error() {
        let json = mcp_connectors_json(None);
        assert_eq!(json.as_array().unwrap().len(), 0);
    }
}