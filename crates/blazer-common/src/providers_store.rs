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

/// Everything the file holds: the entries and the disconnect tombstones.
#[derive(Default, Clone)]
pub struct ProviderStore {
    pub providers: Vec<DirectProviderCatalogEntry>,
    pub disconnected: BTreeSet<String>,
}

impl ProviderStore {
    pub fn is_empty(&self) -> bool {
        self.providers.is_empty() && self.disconnected.is_empty()
    }
}

fn parse_store(text: &str) -> Option<ProviderStoreFile> {
    if let Ok(mut store) = serde_json::from_str::<ProviderStoreFile>(text) {
        // Older files carry per-model data in flat maps that cannot tell the
        // user's values from gap-filled catalogue ones. They are read as
        // manual so nothing is lost; new writes use `modelOverrides` only.
        for entry in &mut store.providers {
            crate::llm::fold_legacy_model_maps(entry);
        }
        return Some(store);
    }
    // The older shapes: a bare list, or an object carrying `providers`.
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Array(_)) | Ok(serde_json::Value::Object(_)) => {}
        _ => return None,
    }
    let mut providers = crate::llm::parse_provider_catalog_bytes(text);
    for entry in &mut providers {
        crate::llm::fold_legacy_model_maps(entry);
    }
    Some(ProviderStoreFile {
        providers,
        disconnected: BTreeSet::new(),
    })
}

fn load_store_at(path: &Path) -> ProviderStoreFile {
    let Ok(text) = std::fs::read_to_string(path) else {
        return ProviderStoreFile::default();
    };
    let mut store = parse_store(&text).unwrap_or_default();
    // A variant nobody can honour is dropped from what the callers see, with
    // the reason in the log, and the rest of the file keeps working. It is NOT
    // dropped from the file: the write path parses the bytes as they are, so an
    // unrelated edit never deletes a block its author has to come back to.
    for entry in &mut store.providers {
        let provider_id = entry.id.clone();
        crate::variants::drop_invalid(&provider_id, entry);
    }
    store
}

fn store_for_write(path: &Path) -> std::io::Result<ProviderStoreFile> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        // No file yet is an empty store, not an error: this is the first write.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ProviderStoreFile::default())
        }
        Err(error) => return Err(error),
    };
    parse_store(&text).ok_or_else(|| {
        // Writing would replace whatever the person typed with only the one
        // entry this call knows about, silently losing the rest. Refuse
        // instead: a broken file is theirs to fix, and the message says so.
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "{} does not parse as a provider store; refusing to overwrite it",
                path.display()
            ),
        )
    })
}

/// Load the file STRICTLY. `Err` means the bytes are not a provider store at
/// all — a caller that keeps its current configuration on a bad edit needs to
/// tell that apart from "the person has no providers", which is an empty Ok.
///
/// A `modelVariants` block nobody can honour — a managed key in its `body`, a
/// variant pointing at another one — is refused here, with the key and the
/// variant in the message. This is the reader that can say so: the runtime
/// readers (`llm::load_direct_provider_catalog`) keep the rest of the file and
/// drop only the block that cannot work, because a picker with no providers is
/// a worse answer than one with a line in the log.
pub fn load_strict_at(path: &Path) -> Result<ProviderStore, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let store = parse_store(&text)
                .ok_or_else(|| format!("{} does not parse as a provider store", path.display()))?;
            for entry in &store.providers {
                crate::variants::validate(&entry.id, &entry.models, &entry.model_variants)?;
            }
            Ok(ProviderStore {
                providers: store.providers,
                disconnected: store.disconnected,
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ProviderStore::default()),
        Err(error) => Err(format!("reading {}: {error}", path.display())),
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
///
/// Read-modify-write under an exclusive lock: the server and a person editing
/// the file by hand can otherwise land on each other, and the write that
/// started from the older copy wins — silently dropping the other one.
pub fn upsert_at(path: &Path, entry: DirectProviderCatalogEntry) -> std::io::Result<()> {
    update_locked(path, |store| {
        store.providers.retain(|e| e.id != entry.id);
        store.disconnected.remove(&entry.id);
        store.providers.push(entry);
    })
}

/// Apply ONE field-level change to one provider, leaving everything else in the
/// file exactly as it is on disk right now.
///
/// `base` is used only when the provider is not in the store yet (a provider
/// declared in `blazer-server.toml`, written for the first time). When it IS
/// there, only `patch` touches it — so an edit the person made by hand to
/// another field of the same provider survives a server write.
pub fn patch_at(
    path: &Path,
    id: &str,
    base: DirectProviderCatalogEntry,
    patch: impl FnOnce(&mut DirectProviderCatalogEntry),
) -> std::io::Result<()> {
    update_locked(path, |store| {
        store.disconnected.remove(id);
        match store.providers.iter_mut().find(|entry| entry.id == id) {
            Some(entry) => patch(entry),
            None => {
                let mut entry = base;
                patch(&mut entry);
                store.providers.push(entry);
            }
        }
    })
}

/// Remove an entry by id. Returns true if something was removed.
pub fn remove_at(path: &Path, id: &str) -> std::io::Result<bool> {
    let mut removed = false;
    update_locked(path, |store| {
        let before = store.providers.len();
        store.providers.retain(|e| e.id != id);
        removed = store.providers.len() != before;
    })?;
    Ok(removed)
}

/// Persistently disconnect a provider, including providers originally declared
/// in TOML. Adding/updating the provider later clears this tombstone.
pub fn disconnect_at(path: &Path, id: &str) -> std::io::Result<()> {
    update_locked(path, |store| {
        store.providers.retain(|entry| entry.id != id);
        store.disconnected.insert(id.trim().to_lowercase());
    })
}

/// True if `id` is present in the configured file.
pub fn is_configured_at(path: &Path, id: &str) -> bool {
    load_at(path).iter().any(|e| e.id == id)
}

/// Apply one edit to ONE provider that the file already lists, and write it
/// only when the edit says it changed something.
///
/// Two answers a caller needs and `patch_at` cannot give:
///
/// * **`Ok(false)`** when `id` is not in the file — a provider declared in
///   `blazer-server.toml` only. Inventing an entry there would shadow the TOML,
///   so the caller refuses instead.
/// * **No write at all** when the edit changes nothing — the edit answers
///   `false`, and the file is left exactly as it was, mtime included. A writer
///   that touched the file to write what was already in it would make the
///   server reload a configuration that had not changed (lote 135d).
///
/// The edit runs on the copy read inside the lock, so it sees what is on disk
/// right now and not what the caller read a moment ago.
pub fn patch_existing_at(
    path: &Path,
    id: &str,
    patch: impl FnOnce(&mut DirectProviderCatalogEntry) -> bool,
) -> std::io::Result<bool> {
    let mut found = false;
    let wrote = update_locked_if(path, |store| match store.providers.iter_mut().find(|e| e.id == id)
    {
        Some(entry) => {
            found = true;
            patch(entry)
        }
        None => false,
    })?;
    Ok(found && wrote)
}

/// Apply one edit to the file on disk: take an exclusive lock, read what is
/// there RIGHT NOW, let `edit` change it, write it back.
///
/// The read happens inside the lock on purpose. Every write used to start from
/// whatever the caller had in memory, so anything the person changed by hand
/// between that read and this write was overwritten without a word.
fn update_locked(path: &Path, edit: impl FnOnce(&mut ProviderStoreFile)) -> std::io::Result<()> {
    update_locked_if(path, |store| {
        edit(store);
        true
    })
    .map(|_| ())
}

/// [`update_locked`], with the edit allowed to say «nothing to write».
///
/// `edit` answering `false` leaves the file untouched — not even a rename of
/// the same bytes, which would move the stamp the server watches.
fn update_locked_if(
    path: &Path,
    edit: impl FnOnce(&mut ProviderStoreFile) -> bool,
) -> std::io::Result<bool> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A separate lock file, not the store itself: the store is replaced by
    // rename, and a lock held on the old inode would not exclude the next
    // writer that opens the new one.
    let lock_path = path.with_extension("json.lock");
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    lock_file.lock()?;
    let result = (|| {
        let mut store = store_for_write(path)?;
        if !edit(&mut store) {
            return Ok(false);
        }
        write_atomic(path, &store)?;
        Ok(true)
    })();
    let _ = lock_file.unlock();
    result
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
        // «On» is the absence of the field: writing it back as `true` would
        // put a line in every entry anybody ever touched and make the file
        // disagree with itself about what on looks like.
        if entry.enabled == Some(true) {
            entry.enabled = None;
        }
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
        // The shape the server's file has today: per-model data in the flat maps,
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

    // 2026-11-14: the server overwrote hand edits because every write started
    // from the copy it had loaded at boot. These lock the shape that fixed it.

    #[test]
    fn a_hand_edit_made_while_the_server_runs_survives_its_next_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        upsert_at(&path, entry("qwencloud")).unwrap();

        // Someone edits the file by hand: a temperature, and a new provider.
        let text = std::fs::read_to_string(&path).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value["providers"][0]["temperature"] = serde_json::json!(0.7);
        value["providers"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "handmade",
                "baseUrl": "https://hand.test/v1",
                "models": ["m"]
            }));
        std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        // The server then writes its own change: only that field moves.
        patch_at(&path, "qwencloud", entry("qwencloud"), |stored| {
            stored
                .model_overrides
                .entry("qwen3-max".into())
                .or_default()
                .context_size = Some(1_000_000);
        })
        .unwrap();

        let reloaded = load_at(&path);
        let qwen = reloaded.iter().find(|e| e.id == "qwencloud").unwrap();
        assert_eq!(
            qwen.temperature,
            Some(0.7),
            "the hand-written temperature must survive"
        );
        assert_eq!(
            qwen.model_overrides
                .get("qwen3-max")
                .and_then(|over| over.context_size),
            Some(1_000_000),
            "and the server's change must be there too"
        );
        assert!(
            reloaded.iter().any(|e| e.id == "handmade"),
            "a provider added by hand must not be dropped"
        );
    }

    #[test]
    fn a_file_that_does_not_parse_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        // Half-written by an editor, or just wrong.
        std::fs::write(&path, "{\"providers\": [ { \"id\": ").unwrap();

        let error = upsert_at(&path, entry("xiaomi")).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\"providers\": [ { \"id\": ",
            "the bytes must be left alone"
        );
    }

    #[test]
    fn a_broken_file_reads_as_an_error_not_as_no_providers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        std::fs::write(&path, "not json at all").unwrap();

        assert!(load_strict_at(&path).is_err());
        // The lenient reader still says "nothing here", which is what every
        // pre-existing caller expects.
        assert!(load_at(&path).is_empty());
    }

    #[test]
    fn a_missing_file_is_an_empty_store_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        let store = load_strict_at(&path).expect("a missing file is not a failure");
        assert!(store.is_empty());
    }

    /// A variant's `body` cannot name a key Blazer writes itself. The strict
    /// reader is where a file says something Blazer will not do and is told so,
    /// with the key in the message.
    #[test]
    fn a_variant_body_that_names_a_managed_key_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        std::fs::write(
            &path,
            r#"{"providers": [{
              "id": "local",
              "baseUrl": "http://model-box:8081",
              "models": ["qwen4-35b-a3b"],
              "modelVariants": {
                "qwen4-35b-a3b+lora": {
                  "model": "qwen4-35b-a3b",
                  "body": { "lora": [{"id": 0, "scale": 1.0}], "temperature": 0.9 }
                }
              }
            }]}"#,
        )
        .unwrap();

        let error = match load_strict_at(&path) {
            Ok(_) => panic!("a managed key must be refused"),
            Err(error) => error,
        };
        assert!(error.contains("'temperature'"), "{error}");
        assert!(error.contains("qwen4-35b-a3b+lora"), "{error}");

        // The lenient reader keeps the provider and drops the block nobody can
        // honour, so a picker still has an endpoint to offer.
        let entries = load_at(&path);
        let local = entries.iter().find(|entry| entry.id == "local").unwrap();
        assert!(local.model_variants.is_empty());
        assert_eq!(local.models, ["qwen4-35b-a3b"]);
    }

    /// A provider can be switched off without being deleted: the key and every
    /// setting stay in the file, and only a switch-off writes the field. Absent
    /// means on, so a file written before this existed keeps working untouched.
    #[test]
    fn disabling_a_provider_writes_enabled_false_and_enabling_takes_the_field_away() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        std::fs::write(
            &path,
            r#"{"providers": [{"id": "kimi", "baseUrl": "https://api.example/v1", "models": ["k2"]}]}"#,
        )
        .unwrap();

        // Absent in the file: on.
        let kimi = load_at(&path).into_iter().find(|e| e.id == "kimi").unwrap();
        assert!(kimi.is_enabled(), "a file without the field is a file of active providers");

        assert!(patch_existing_at(&path, "kimi", |entry| {
            entry.enabled = Some(false);
            true
        })
        .unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"enabled\": false"), "{text}");
        assert!(!load_at(&path).into_iter().find(|e| e.id == "kimi").unwrap().is_enabled());
        // The rest of the entry is untouched: this is a switch, not a re-write.
        assert!(text.contains("https://api.example/v1"), "{text}");
        assert!(text.contains("\"k2\""), "{text}");

        // Switching it back on answers the shape every older file has: the
        // field goes away instead of being written as `true`.
        assert!(patch_existing_at(&path, "kimi", |entry| {
            entry.enabled = Some(true);
            true
        })
        .unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("enabled"), "{text}");
        assert!(load_at(&path).into_iter().find(|e| e.id == "kimi").unwrap().is_enabled());
    }

    /// The LoRA case, end to end through the file: it loads, it is a model of
    /// the provider, and it borrows everything from the model it points at.
    #[test]
    fn a_lora_variant_loads_and_counted_as_a_model_of_the_provider() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        std::fs::write(
            &path,
            r#"{"providers": [{
              "id": "local",
              "baseUrl": "http://model-box:8081",
              "models": ["qwen4-35b-a3b"],
              "modelSampling": {"qwen4-35b-a3b": {"thinking": {"temperature": 1.0, "top_k": 20}}},
              "modelVariants": {
                "qwen4-35b-a3b+lora": {
                  "model": "qwen4-35b-a3b",
                  "label": "Qwen4 + LoRA Blazer",
                  "body": { "lora": [{"id": 0, "scale": 1.0}] }
                }
              }
            }]}"#,
        )
        .unwrap();

        let store = load_strict_at(&path).expect("the file is valid");
        let local = &store.providers[0];
        let listed = crate::variants::models_with_variants(&local.models, &local.model_variants);
        assert_eq!(
            listed,
            ["qwen4-35b-a3b".to_string(), "qwen4-35b-a3b+lora".to_string()]
        );

        // The request runs on the real model, with the variant's body, and the
        // sampling is the model's own (the variant said nothing about it).
        let config = crate::llm::provider_config_for_entry(local, Some("qwen4-35b-a3b+lora"), None);
        assert_eq!(config.model_name.as_deref(), Some("qwen4-35b-a3b"));
        assert_eq!(config.model_sampling.for_mode(true).temperature, Some(1.0));
        assert_eq!(config.model_sampling.for_mode(true).top_k, Some(20));
        let binding = config.variant.expect("the variant travels with the request");
        assert_eq!(binding.id, "qwen4-35b-a3b+lora");
        assert_eq!(binding.body.unwrap()["lora"][0]["scale"], 1.0);
    }
}
