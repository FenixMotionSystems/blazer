//! Ajustes → Generación on the web: which models this server can generate
//! with, and adding one by its fal id.
//!
//! The web chat generates on the server, so the list the server would resolve
//! is the one its card prices and its tool call runs. The TUI keeps its own
//! (see `GenerationTiersConfig`), and that is on purpose: the two are different
//! machines.
//!
//! Reading the id, downloading fal's schemas and deducing the operations lives
//! in `blazer_common::generation::import`, where it is tested against a fake
//! fal; this module only carries the wire shape.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use blazer_common::generation::{GenerationCatalog, ModelFamily};
use serde::Deserialize;
use serde_json::{json, Map, Value};

/// One family as the settings section reads it: what it can do, not how the
/// catalog is stored.
pub fn family_json(family: &ModelFamily) -> Value {
    let endpoints: Map<String, Value> = family
        .endpoints
        .iter()
        .map(|(operation, endpoint)| {
            (
                operation.id_str().to_string(),
                Value::String(endpoint.clone()),
            )
        })
        .collect();
    json!({
        "id": family.id,
        "displayName": family.display_name,
        "provider": family.provider.as_str(),
        "kind": family.kind.as_str(),
        "operations": family
            .operations()
            .iter()
            .map(|operation| operation.id_str())
            .collect::<Vec<_>>(),
        "endpoints": endpoints,
    })
}

/// GET /api/generation/models — the families this server resolves now, the
/// files behind them, and anything wrong with the person's JSON.
pub async fn models_handler() -> impl IntoResponse {
    let catalog = GenerationCatalog::load();
    let path = GenerationCatalog::home_path();
    Json(json!({
        "file": path.as_ref().map(|path| path.display().to_string()),
        "cacheDir": path
            .as_ref()
            .map(|path| blazer_common::generation::schemas_dir(path).display().to_string()),
        "families": catalog.families.iter().map(family_json).collect::<Vec<_>>(),
        "warnings": catalog.warnings,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddModelRequest {
    /// The fal model (`microsoft/mai-image-2.7`) or one of its endpoints.
    pub fal_id: String,
    /// The language the person is reading the page in. The refusal is worded
    /// here, where the facts are, and this is the only thing the server cannot
    /// know by itself (lote 219); absent means the interface's own default.
    #[serde(default)]
    pub locale: Option<String>,
}

/// POST /api/generation/models — add a model by its fal id. The schemas are
/// downloaded (and cached next to the JSON) and the operations are read from
/// them; a 400 carries the reason and leaves the JSON exactly as it was.
pub async fn add_model_handler(Json(body): Json<AddModelRequest>) -> Response {
    match blazer_common::generation::add_fal_model(&body.fal_id).await {
        Ok(family) => (
            StatusCode::OK,
            Json(json!({ "family": family_json(&family) })),
        )
            .into_response(),
        Err(error) => {
            let said = error.text(body.locale.as_deref().unwrap_or("es"));
            (StatusCode::BAD_REQUEST, Json(json!({ "error": said }))).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    /// REST answers as the settings section reads them: the baked Muse family
    /// knows two operations and says which endpoint each one is.
    #[test]
    fn a_family_says_what_it_can_do_and_where() {
        let family = GenerationCatalog::baked()
            .find("muse")
            .cloned()
            .expect("muse is baked");
        let value = family_json(&family);
        assert_eq!(value["id"], "muse");
        assert_eq!(value["displayName"], "Muse Image");
        assert_eq!(value["kind"], "image");
        assert_eq!(value["operations"], json!(["t2i", "edit"]));
        assert_eq!(
            value["endpoints"]["t2i"], "meta/muse-image/text-to-image",
            "the section can show which endpoint does each operation"
        );
    }

    /// An id fal does not answer for is a 400 with the reason, and the person's
    /// JSON is left alone. The base points at the discard port: no test reaches
    /// the network.
    #[tokio::test]
    async fn an_id_fal_cannot_answer_for_is_a_400_and_writes_nothing() {
        use std::io::Write;
        let _guard = crate::test_env::env_lock().lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("generation-models.json");
        let before = r#"{"families": []}"#;
        std::fs::File::create(&file)
            .unwrap()
            .write_all(before.as_bytes())
            .unwrap();
        let _file_env = EnvVar::set("BLAZER_GENERATION_MODELS_FILE", file.to_str().unwrap());
        let _base_env = EnvVar::set("BLAZER_FAL_OPENAPI_BASE", "http://127.0.0.1:9");

        let response = add_model_handler(Json(AddModelRequest {
            fal_id: "microsoft/mai-image-2.7".into(),
            locale: None,
        }))
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert!(
            value["error"]
                .as_str()
                .unwrap_or_default()
                .contains("microsoft/mai-image-2.7"),
            "{value}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            before,
            "a refused add does not touch the JSON"
        );
    }

    /// The same refusal, worded for the page that asked: the server knows the
    /// facts and the page knows its language, so the body says which one and
    /// the answer comes in it (lote 219).
    #[tokio::test]
    async fn a_refusal_is_worded_in_the_language_the_page_asked_for() {
        use std::io::Write;
        let _guard = crate::test_env::env_lock().lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("generation-models.json");
        std::fs::File::create(&file)
            .unwrap()
            .write_all(r#"{"families": []}"#.as_bytes())
            .unwrap();
        let _file_env = EnvVar::set("BLAZER_GENERATION_MODELS_FILE", file.to_str().unwrap());
        let _base_env = EnvVar::set("BLAZER_FAL_OPENAPI_BASE", "http://127.0.0.1:9");

        let response = add_model_handler(Json(AddModelRequest {
            fal_id: "microsoft/mai-image-2.7".into(),
            locale: Some("en".into()),
        }))
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let said = value["error"].as_str().unwrap_or_default();
        assert!(said.contains("could not be asked"), "{said}");
        assert!(!said.contains("no se pudo"), "no Spanish: {said}");
    }

    /// Sets a process env var for one test and puts back whatever was there.
    /// The lock above is what makes that safe; `--test-threads` does not.
    struct EnvVar {
        name: &'static str,
        previous: Option<std::ffi::OsString>,
    }

    impl EnvVar {
        fn set(name: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(name);
            // SAFETY: the test holds the crate's env lock.
            unsafe { std::env::set_var(name, value) };
            Self { name, previous }
        }
    }

    impl Drop for EnvVar {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => unsafe { std::env::set_var(self.name, value) },
                None => unsafe { std::env::remove_var(self.name) },
            }
        }
    }
}
