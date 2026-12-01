//! Persist per-workload routes to a writable `routes.json` store, mirroring
//! the pattern in `providers_store`. The config dir is mounted read-only in
//! deploy, so runtime route changes need a writable store.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// `PartialEq` only, not `Eq`: the threshold is an `f64`, and NaN would make
// equality non-reflexive. Nothing keys or hashes this file.
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutesStoreFile {
    /// The server's DEFAULT pair: the provider and model a request that names
    /// neither of them gets. Chosen from any surface (`select` /
    /// `POST /api/backend/default`), and the only thing a restart has to bring
    /// back — a session that names its own model never reads this.
    #[serde(default)]
    pub default_provider_id: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    /// Mirror of `default_provider_id`, written so an older server still finds
    /// the provider it used to call "active". It is never read to decide
    /// anything: on load, `default_provider_id` falls back to it.
    #[serde(default)]
    pub active_provider_id: Option<String>,
    #[serde(default)]
    pub fim_provider_id: Option<String>,
    #[serde(default)]
    pub vision_provider_id: Option<String>,
    #[serde(default)]
    pub oracle_provider_id: Option<String>,
    #[serde(default)]
    pub ocr_provider_id: Option<String>,
    #[serde(default)]
    pub title_provider_id: Option<String>,
    #[serde(default)]
    pub web_filter_provider_id: Option<String>,
    #[serde(default)]
    pub decision_provider_id: Option<String>,
    /// The agent designer's own route (the web builder chat): the local model
    /// that serves Inkling by default, never the chat model by accident.
    #[serde(default)]
    pub designer_provider_id: Option<String>,
    #[serde(default)]
    pub embeddings_provider_id: Option<String>,
    #[serde(default)]
    pub fim_model: Option<String>,
    #[serde(default)]
    pub vision_model: Option<String>,
    #[serde(default)]
    pub oracle_model: Option<String>,
    #[serde(default)]
    pub ocr_model: Option<String>,
    #[serde(default)]
    pub title_model: Option<String>,
    #[serde(default)]
    pub web_filter_model: Option<String>,
    #[serde(default)]
    pub decision_model: Option<String>,
    #[serde(default)]
    pub designer_model: Option<String>,
    /// The `auto`-mode reviewer's block threshold: a `noul` answer above this
    /// blocks the action. Stored here so setting it from any surface survives a
    /// restart, like the route it belongs to.
    #[serde(default)]
    pub decision_threshold: Option<f64>,
    #[serde(default)]
    pub embeddings_model: Option<String>,
}

/// Load routes from an explicit file path. Returns defaults on a missing or
/// unparseable file.
pub fn load_at(path: &Path) -> RoutesStoreFile {
    let Ok(text) = std::fs::read_to_string(path) else {
        return RoutesStoreFile::default();
    };
    serde_json::from_str::<RoutesStoreFile>(&text).unwrap_or_default()
}

/// Save routes atomically (temp file + rename).
pub fn save_at(path: &Path, routes: &RoutesStoreFile) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(routes).map_err(std::io::Error::other)?;
    let tmp: PathBuf = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_then_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("routes.json");

        let routes = RoutesStoreFile {
            default_provider_id: Some("alpha".into()),
            default_model: Some("alpha-model".into()),
            active_provider_id: Some("alpha".into()),
            fim_provider_id: Some("beta".into()),
            vision_provider_id: Some("gamma".into()),
            oracle_provider_id: None,
            ocr_provider_id: Some("delta".into()),
            title_provider_id: Some("gemma-title".into()),
            web_filter_provider_id: Some("cheap".into()),
            decision_provider_id: Some("d1-decision".into()),
            designer_provider_id: Some("local".into()),
            embeddings_provider_id: Some("granite-embed".into()),
            fim_model: Some("codestral".into()),
            vision_model: Some("glm-4.6v".into()),
            oracle_model: None,
            ocr_model: Some("glm-ocr".into()),
            title_model: Some("gemma-2b-title".into()),
            web_filter_model: Some("qwen3-4b".into()),
            decision_model: Some("d1-2B".into()),
            designer_model: Some("inkling-2-mini".into()),
            decision_threshold: Some(0.6),
            embeddings_model: Some("ibm-granite/granite-embedding-311m-multilingual-r2".into()),
        };

        save_at(&path, &routes).unwrap();
        let loaded = load_at(&path);
        assert_eq!(loaded, routes);
    }

    #[test]
    fn load_missing_returns_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nope.json");

        let loaded = load_at(&path);
        assert_eq!(loaded, RoutesStoreFile::default());
        assert!(loaded.active_provider_id.is_none());
        assert!(loaded.fim_provider_id.is_none());
    }

    #[test]
    fn atomic_write_leaves_no_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("routes.json");

        let routes = RoutesStoreFile {
            active_provider_id: Some("x".into()),
            ..Default::default()
        };
        save_at(&path, &routes).unwrap();

        assert!(!path.with_extension("json.tmp").exists());
        assert!(path.exists());
    }
}
