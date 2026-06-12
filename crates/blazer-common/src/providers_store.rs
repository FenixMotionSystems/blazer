//! Read/write the user's configured providers in `providers.json`. This is the
//! WRITE side of the file that `llm::load_direct_provider_catalog` reads with top
//! priority. Shared by the server (modo server) and the TUI/FenixPad (modo direct)
//! so the add/remove/list logic never diverges.

use crate::llm::DirectProviderCatalogEntry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Default, Deserialize, Serialize)]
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
    if let Ok(store) = serde_json::from_str::<ProviderStoreFile>(&text) {
        return store;
    }
    ProviderStoreFile {
        providers: crate::llm::parse_provider_catalog_bytes(&text),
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
    let text = serde_json::to_string_pretty(store)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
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
