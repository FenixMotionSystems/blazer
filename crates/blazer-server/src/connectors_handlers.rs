//! `/api/connectors`: list Blazer's own connectors and switch them on or off.
//!
//! The switches are the server's `~/.blazer/connectors.json`, the same file
//! every agent this server builds reads (`blazer_common::connectors`). A new
//! conversation picks a change up in its prompt; a running one gets a note.

use std::path::Path;

use axum::{Json, extract::Path as UrlPath, http::StatusCode, response::IntoResponse};
use blazer_common::connectors::{CONNECTORS, ConnectorsConfig, connector_by_id};

#[derive(serde::Deserialize)]
pub(crate) struct SetConnectorRequest {
    pub enabled: bool,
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

pub(crate) async fn list_connectors_handler() -> impl IntoResponse {
    Json(connectors_json(&ConnectorsConfig::load()))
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
        Err(error) if error.starts_with("unknown connector") => {
            (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": error })))
        }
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
        assert!(
            youtube["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "youtube_inspect")
        );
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
}
