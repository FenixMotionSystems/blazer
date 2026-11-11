//! Read/write the user's configured providers in `providers.json`. This is the
//! WRITE side of the file that `llm::load_direct_provider_catalog` reads with top
//! priority. Shared by the server (modo server) and the TUI/FenixPad (modo direct)
//! so the add/remove/list logic never diverges.

use crate::llm::DirectProviderCatalogEntry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Default, Deserialize, Serialize, Clone)]
struct ProviderStoreFile {
    #[serde(default)]
    providers: Vec<DirectProviderCatalogEntry>,
    #[serde(default)]
    disconnected: BTreeSet<String>,
}

fn load_store_at(path: &Path) -> ProviderStoreFile {
    let Ok(text) = std::fs::read_to_string(path) else {
        return ProviderStoreFile::default();
    };
    if let Ok(mut store) = serde_json::from_str::<ProviderStoreFile>(&text) {
        // Older files carry per-model data in flat maps that cannot tell the
        // user's values from gap-filled catalogue ones. They are read as
        // manual so nothing is lost; new writes use `modelOverrides` only.
        for entry in &mut store.providers {
            crate::llm::fold_legacy_model_maps(entry);
        }
        return store;
    }
    let mut providers = crate::llm::parse_provider_catalog_bytes(&text);
    for entry in &mut providers {
        crate::llm::fold_legacy_model_maps(entry);
    }
    ProviderStoreFile {
        providers,
        disconnected: BTreeSet::new(),
    }
}

/// Load configured providers from an explicit file (testable). Returns empty on a
/// missing or unparseable file.
pub fn load_at(path: &Path) -> Vec<DirectProviderCatalogEntry> {
    load_store_at(path).providers
}

/// Provider IDs explicitly disconnected by the user. These tombstones override
/// providers declared in TOML or project catalogs without editing those files.
pub fn disconnected_at(path: &Path) -> BTreeSet<String> {
    load_store_at(path).disconnected
}

/// Add or replace an entry by id, writing atomically (temp file + rename).
pub fn upsert_at(path: &Path, entry: DirectProviderCatalogEntry) -> std::io::Result<()> {
    let mut store = load_store_at(path);
    store.providers.retain(|e| e.id != entry.id);
    store.disconnected.remove(&entry.id);
    store.providers.push(entry);
    write_atomic(path, &store)
}

/// Remove an entry by id. Returns true if something was removed.
pub fn remove_at(path: &Path, id: &str) -> std::io::Result<bool> {
    let mut store = load_store_at(path);
    let before = store.providers.len();
    store.providers.retain(|e| e.id != id);
    let removed = store.providers.len() != before;
    if removed {
        write_atomic(path, &store)?;
    }
    Ok(removed)
}

/// Persistently disconnect a provider, including providers originally declared
/// in TOML. Adding/updating the provider later clears this tombstone.
pub fn disconnect_at(path: &Path, id: &str) -> std::io::Result<()> {
    let mut store = load_store_at(path);
    store.providers.retain(|entry| entry.id != id);
    store.disconnected.insert(id.trim().to_lowercase());
    write_atomic(path, &store)
}

/// True if `id` is present in the configured file.
pub fn is_configured_at(path: &Path, id: &str) -> bool {
    load_at(path).iter().any(|e| e.id == id)
}

fn write_atomic(path: &Path, store: &ProviderStoreFile) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A file written from now on carries per-model data ONLY as overrides.
    // Entries loaded from an older file still had the flat maps in memory for
    // readers; dropping them here keeps one source of truth on disk.
    let mut store = store.clone();
    for entry in &mut store.providers {
        crate::llm::clear_legacy_model_maps(entry);
    }
    let text = serde_json::to_string_pretty(&store).map_err(std::io::Error::other)?;
    let tmp: PathBuf = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> DirectProviderCatalogEntry {
        let mut e = DirectProviderCatalogEntry {
            id: id.to_string(),
            label: Some(format!("{id} label")),
            base_url: "https://example.com/v1".into(),
            default_model: Some("m1".into()),
            models: vec!["m1".into()],
            api_key_env: Some("EXAMPLE_API_KEY".into()),
            api_key: None,
            provider: Some("openai_compat".into()),
            source: Some("cloud".into()),
            context_size: Some(8192),
            model_context_sizes: Default::default(),
            ..Default::default()
        };
        e.id = id.to_string();
        e
    }

    #[test]
    fn an_old_providers_json_with_filled_flat_maps_loads_as_manual_overrides() {
        // The shape aura's file has today: per-model data in the flat maps,
        // written before `modelOverrides` existed. It must read exactly as
        // before, now through the override map.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        std::fs::write(
            &path,
            r#"{
              "providers": [{
                "id": "primalabs",
                "baseUrl": "https://api.primalabs.ai/v1",
                "models": ["primalabs-ai/MiMo-V2.6-Pro-RL"],
                "modelContextSizes": {"primalabs-ai/MiMo-V2.6-Pro-RL": 1048576},
                "modelOutputTokens": {"primalabs-ai/MiMo-V2.6-Pro-RL": 32768},
                "modelVisionSupport": {"primalabs-ai/MiMo-V2.6-Pro-RL": true},
                "modelInputModalities": {"primalabs-ai/MiMo-V2.6-Pro-RL": ["text", "image", "video"]},
                "modelToolCall": {"primalabs-ai/MiMo-V2.6-Pro-RL": true},
                "modelReasoningSupport": {"primalabs-ai/MiMo-V2.6-Pro-RL": true},
                "modelEffortValues": {"primalabs-ai/MiMo-V2.6-Pro-RL": ["low", "high"]},
                "modelCosts": {"primalabs-ai/MiMo-V2.6-Pro-RL": {"input": 0.4, "output": 1.6, "cache_read": 0.05}}
              }]
            }"#,
        )
        .unwrap();

        let entries = load_at(&path);
        let stored = entries.iter().find(|e| e.id == "primalabs").unwrap();
        let over = stored
            .model_overrides
            .get("primalabs-ai/MiMo-V2.6-Pro-RL")
            .expect("legacy maps folded into overrides");
        assert_eq!(over.context_size, Some(1_048_576));
        assert_eq!(over.output_tokens, Some(32_768));
        let inputs = over.inputs.as_ref().expect("inputs");
        assert_eq!(inputs.image, Some(true));
        assert_eq!(inputs.audio, Some(false));
        assert_eq!(inputs.video, Some(true));
        assert_eq!(over.tool_call, Some(true));
        assert_eq!(over.reasoning, Some(true));
        assert_eq!(
            over.effort_values.as_deref(),
            Some(["low".to_string(), "high".to_string()].as_slice())
        );
        let cost = over.cost.as_ref().expect("cost");
        assert_eq!(cost.input, Some(0.4));
        assert_eq!(cost.output, Some(1.6));
        assert_eq!(cost.cache_read, Some(0.05));

        // Any write rewrites the whole file in the new shape: the old flat
        // maps do not come back, their values live in modelOverrides.
        upsert_at(&path, entry("other")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("modelContextSizes"), "{text}");
        assert!(!text.contains("modelCosts"), "{text}");
        assert!(text.contains("modelOverrides"), "{text}");
        let reloaded = load_at(&path);
        let old = reloaded.iter().find(|e| e.id == "primalabs").unwrap();
        assert_eq!(
            old.model_overrides
                .get("primalabs-ai/MiMo-V2.6-Pro-RL")
                .and_then(|o| o.context_size),
            Some(1_048_576)
        );
    }

    #[test]
    fn upsert_then_load_and_remove_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");

        assert!(load_at(&path).is_empty());
        assert!(!is_configured_at(&path, "xiaomi"));

        upsert_at(&path, entry("xiaomi")).unwrap();
        assert!(is_configured_at(&path, "xiaomi"));
        assert_eq!(load_at(&path).len(), 1);

        // upsert replaces, does not duplicate
        upsert_at(&path, entry("xiaomi")).unwrap();
        assert_eq!(load_at(&path).len(), 1);

        assert!(remove_at(&path, "xiaomi").unwrap());
        assert!(!is_configured_at(&path, "xiaomi"));
        assert!(!remove_at(&path, "xiaomi").unwrap()); // already gone

        disconnect_at(&path, "xiaomi").unwrap();
        assert!(disconnected_at(&path).contains("xiaomi"));
        upsert_at(&path, entry("xiaomi")).unwrap();
        assert!(!disconnected_at(&path).contains("xiaomi"));

        // atomic write leaves no temp file behind
        assert!(!path.with_extension("json.tmp").exists());
    }
}
