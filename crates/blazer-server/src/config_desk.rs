//! The server's desk for `read_config` and `set_config` (lote 135d): what the
//! web chat may read, preview and write of the settings this server runs on.
//!
//! The registry (`blazer_common::config_keys`) says *what* a key is; the desk
//! says *where* it is today and what the running server does about it. For this
//! surface that is five files and no TOML:
//!
//! * **`providers.json`** — the per-model numbers and blocks: the context
//!   window, the output ceiling, `modelSampling` (lote 149) and
//!   `modelVariants` (lote 151). One field of one provider per call, written
//!   through [`blazer_common::providers_store`] — lock, read what is there now,
//!   temp file and rename — and re-validated before that with the reader the
//!   server uses at start-up, so a variant whose `body` names a key Blazer
//!   writes is refused here exactly as it is refused at load.
//! * **the three stores** — `skills-settings.json`, `coauthor-settings.json`,
//!   `research-settings.json`, each written with its own shape and then applied
//!   to the `RwLock` the next turn reads. This is the only way that works: the
//!   server never writes its own TOML, which is why the stores exist.
//! * **`mcp.json`** — one server block per call, the others kept, and the
//!   connection manager re-read from disk through the same function
//!   `POST /api/mcp/reload` uses (one function, not an HTTP call to itself).
//!
//! What it does not write, and why:
//!
//! * **`blazer-server.toml`** (and `[agents.*]` in it). `Config` is read once at
//!   start-up and half the server was built from it; a chat that changed the
//!   listening address or a storage folder would be a surprise, not a setting.
//! * **`permissions.json`** and **`connectors.json`**: the person's, from
//!   Settings › Permisos and Settings › Conectores. The rows exist — the TUI's
//!   desk writes the permission rules — and from here they are refused with the
//!   sentence that names where they are edited.
//!
//! Two rules of the lot live in this file rather than in the registry, because
//! only a desk can honour them:
//!
//! * **Nothing is written that does not read back.** Every write ends with the
//!   reader the application uses, on what was just saved, and every write is
//!   temp file + rename so a reader never sees half a file.
//! * **The conversation's own model is not a key.** No row of the registry names
//!   `defaultModel`, `backend.provider` or a route, so the agent cannot move the
//!   model it is talking on — only the numbers and the blocks beside it. That is
//!   question 2 of the design, answered A.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use blazer_common::config_change::{Applied, Change, Preview};
use blazer_common::config_keys::{self, Home, StoreId};
use blazer_common::llm::DirectProviderCatalogEntry;
use blazer_common::providers_store;
use blazer_core::tools::config::{ConfigDesk, KeyInForce};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

/// Where a per-model block lives inside one provider of `providers.json`.
///
/// Two vocabularies in one table on purpose: the registry spells a key in
/// snake_case (`providers.local.model_sampling.qwen4`) because that is what the
/// agent reads, and the file spells the same thing in camelCase because it is
/// written by hand. The desk is the only place that has to know both, so it says
/// so here instead of guessing with a `to_ascii_lowercase` that would also accept
/// a block that does not exist.
enum BlockWhere {
    /// `<name>.<value>`: one object per model, as `modelSampling` and
    /// `modelVariants` are written.
    Flat(&'static str),
    /// `modelOverrides.<model>.<field>`: a per-model override, of which one
    /// field is the block.
    ///
    /// The two flat maps `modelContextSizes` and `modelOutputTokens` are the
    /// older spelling of the same fact, and the server stopped writing them:
    /// every save folds them into `modelOverrides` and drops them
    /// (`llm::clear_legacy_model_maps`). The desk writes the shape the server
    /// reads today — the same field `POST /api/backend/set-model-context`
    /// writes — and reads it back through the loader, which folds whatever
    /// older shape the file still has.
    Override(&'static str),
    /// `<name>`: one field at the top of the provider entry, outside any
    /// block. `enabled` is the only one — the switch is a boolean beside
    /// `baseUrl`, not a map — and its absence means on, which is why it is
    /// read through the same rule the server uses (lote 163).
    Field(&'static str),
}

const PROVIDER_BLOCKS: &[(&str, BlockWhere)] = &[
    ("enabled", BlockWhere::Field("enabled")),
    ("model_context_sizes", BlockWhere::Override("contextSize")),
    ("model_output_tokens", BlockWhere::Override("outputTokens")),
    ("model_sampling", BlockWhere::Flat("modelSampling")),
    ("model_variants", BlockWhere::Flat("modelVariants")),
];

/// Where the block a registry key names lives in the file.
fn block_of(key_segment: &str) -> Option<&'static BlockWhere> {
    PROVIDER_BLOCKS
        .iter()
        .find(|(key, _)| *key == key_segment)
        .map(|(_, block)| block)
}

/// The overrides a provider has, as JSON: `modelOverrides`, or an empty object.
fn overrides_of(entry: &Value) -> Value {
    entry
        .get("modelOverrides")
        .cloned()
        .unwrap_or_else(|| Value::Object(Default::default()))
}

/// One field of every model that has it: `{"qwen4": 65536}`, the shape the
/// person reads and the diff paints.
fn override_field(overrides: &Value, field: &str) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(map) = overrides.as_object() {
        for (model, override_json) in map {
            if let Some(value) = override_json.get(field) {
                out.insert(model.clone(), value.clone());
            }
        }
    }
    Value::Object(out)
}

/// Where this server's settings files are, resolved once per desk because the
/// `BLAZER_*` overrides do not move while it runs.
///
/// Injected rather than computed inline, because a test has to be able to point
/// the desk at a temporary folder: the alternative is a test that writes the
/// person's real `providers.json`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Homes {
    pub(crate) providers: Option<PathBuf>,
    pub(crate) skills: Option<PathBuf>,
    pub(crate) research: Option<PathBuf>,
    pub(crate) coauthor: Option<PathBuf>,
    pub(crate) mcp: Option<PathBuf>,
}

impl Homes {
    /// The files of the server this build is running on.
    pub(crate) fn in_this_server() -> Self {
        Self {
            providers: blazer_common::llm::writable_providers_path(),
            skills: blazer_common::llm::writable_skills_settings_path(),
            research: blazer_common::llm::writable_research_settings_path(),
            coauthor: blazer_common::llm::writable_coauthor_settings_path(),
            mcp: crate::mcp_config::McpConfig::default_path().ok(),
        }
    }

    /// The file a row of the registry lives in here, if this server has one.
    fn of(&self, home: Home) -> Option<&Path> {
        match home {
            Home::ProvidersStore => self.providers.as_deref(),
            Home::Store(StoreId::Skills) => self.skills.as_deref(),
            Home::Store(StoreId::Research) => self.research.as_deref(),
            Home::Store(StoreId::Coauthor) => self.coauthor.as_deref(),
            Home::Mcp => self.mcp.as_deref(),
            _ => None,
        }
    }
}

/// What the desk asks of the server that is already running: the live value of
/// a store, and what to do once a file is in its place.
///
/// Kept behind a trait for one reason: the file work can then be tested without
/// an `AppState`. A test proves the reload was asked for — the difference
/// between «guardado» and «en caliente», which is the whole lot — and the real
/// implementation is the four lines of [`ServerLive`] that make it happen.
#[async_trait]
pub(crate) trait Live: Send + Sync {
    /// `providers.json` was written: re-read it now, the way a hand edit is
    /// re-read, instead of waiting for the next request to notice the stamp.
    async fn providers_written(&self);

    /// A store was written: put the same value in the live `RwLock` the next
    /// turn reads. `None` means the key was removed and the store has no
    /// opinion again, so the `blazer-server.toml` value is back.
    async fn store_written(&self, store: StoreId, key: &str, value: Option<Value>);

    /// `mcp.json` was written: reload the connection manager from disk.
    async fn mcp_written(&self);

    /// A store's live value, which is what `read_config` reports: a store that
    /// says nothing falls back to `blazer-server.toml`, and the agent asking
    /// «is skills on?» wants the value that runs, not the absence of an
    /// override.
    async fn live_value(&self, key: &str) -> Option<Value>;

    /// The merged `[research]` configuration — the only complete snapshot there
    /// is. The store keeps a whole `ResearchConfig`, so writing one field has to
    /// start from the values in force and not from `Default`, which would write
    /// the defaults over whatever `blazer-server.toml` says.
    async fn research(&self) -> crate::config::ResearchConfig;
}

/// The desk. `live` is the running server: it makes a write be felt and it
/// answers the values that only it knows.
pub(crate) struct ServerDesk {
    homes: Homes,
    live: Arc<dyn Live>,
}

impl ServerDesk {
    /// The desk of the running server, wired to its backend and its stores.
    pub(crate) fn new(state: Arc<crate::AppState>) -> Self {
        Self {
            homes: Homes::in_this_server(),
            live: Arc::new(ServerLive { state }),
        }
    }

    /// A desk over the files a test gave it.
    #[cfg(test)]
    fn over(homes: Homes, live: Arc<dyn Live>) -> Self {
        Self { homes, live }
    }

    /// The file a key lives in, and its row: the homes this surface does not
    /// write are refused here, before anything is opened.
    fn locate(&self, key: &str) -> Result<(&'static config_keys::ConfigKey, PathBuf), String> {
        let Some((row, _holes)) = config_keys::lookup(key) else {
            return Err(format!(
                "`{key}` is not a key of the registry. Nothing was changed."
            ));
        };
        let Some(path) = self.homes.of(row.home) else {
            return Err(match row.home {
                Home::ProvidersStore | Home::Store(_) | Home::Mcp => format!(
                    "`{key}` lives in {} and this server has no such file. Nothing was changed.",
                    row.home.file()
                ),
                other => format!(
                    "`{key}` lives in {} and is edited by hand, or from the surface that owns \
                     it — not from the server's chat. Nothing was changed.",
                    other.file()
                ),
            });
        };
        Ok((row, path.to_path_buf()))
    }

    /// The text the card diffs: the smallest thing that contains the key, as the
    /// file would spell it, now and after the change.
    ///
    /// Not the whole file: a provider entry is forty lines and `mcp.json` can be
    /// a screenful, and the question is about one value. And not the value
    /// alone: a bare `1.0` says nothing about which knob, while the block it
    /// lives in is the thing the person recognises.
    async fn prepared(&self, change: &Change, path: &Path) -> Result<(String, String), String> {
        let Some((row, _holes)) = config_keys::lookup(&change.key) else {
            return Err(format!(
                "`{}` is not a key of the registry. Nothing was changed.",
                change.key
            ));
        };
        match row.home {
            Home::ProvidersStore => provider_texts(path, change),
            Home::Store(_) => store_texts(change, &*self.live).await,
            Home::Mcp => mcp_texts(path, change),
            other => Err(format!(
                "`{}` lives in {} and this surface does not write it. Nothing was changed.",
                change.key,
                other.file()
            )),
        }
    }
}

#[async_trait]
impl ConfigDesk for ServerDesk {
    async fn entries(&self) -> anyhow::Result<Vec<KeyInForce>> {
        let mut entries = Vec::new();
        // A `providers.json` that does not parse is an answer of its own: the
        // reader's message says which line, and reporting the keys as «unset»
        // would invite the model to write over a file it could not read.
        if let Some(path) = self.homes.providers.as_deref() {
            let store = providers_store::load_strict_at(path).map_err(anyhow::Error::msg)?;
            let file = path.display().to_string();
            for entry in &store.providers {
                entries.extend(provider_entries(entry, &file));
            }
        }
        for row in config_keys::listed() {
            if let Home::Store(store) = row.home {
                entries.push(KeyInForce {
                    key: row.key.to_string(),
                    value: self.live.live_value(row.key).await,
                    file: store.file().to_string(),
                });
            }
        }
        if let Some(path) = self.homes.mcp.as_deref() {
            let file = path.display().to_string();
            for (name, server) in mcp_servers(path).map_err(anyhow::Error::msg)? {
                entries.push(KeyInForce {
                    key: format!("mcp.servers.{name}"),
                    value: Some(server),
                    file: file.clone(),
                });
            }
        }
        Ok(entries)
    }

    async fn preview(&self, change: &Change) -> Result<Preview, String> {
        let (_, path) = self.locate(&change.key)?;
        let (before, after) = self.prepared(change, &path).await?;
        Ok(Preview {
            file: path.display().to_string(),
            lines: blazer_common::config_change::diff_lines(&before, &after),
        })
    }

    async fn apply(&self, change: &Change) -> Result<Applied, String> {
        let (row, path) = self.locate(&change.key)?;
        // The preview is built first and for the same change: a card that
        // painted one thing and saved another is worse than no card, and this is
        // also what refuses a value the file cannot hold before it is written.
        let _ = self.prepared(change, &path).await?;
        match row.home {
            Home::ProvidersStore => {
                write_provider_key(&path, change)?;
                self.live.providers_written().await;
            }
            Home::Store(store) => {
                write_store(&path, store, change, &*self.live).await?;
                self.live
                    .store_written(store, &change.key, change.value.clone())
                    .await;
            }
            Home::Mcp => {
                write_mcp_server(&path, change)?;
                self.live.mcp_written().await;
            }
            other => {
                return Err(format!(
                    "`{}` lives in {} and this surface does not write it. Nothing was changed.",
                    change.key,
                    other.file()
                ));
            }
        }
        Ok(Applied {
            key: change.key.clone(),
            value: change.value.clone(),
            file: path.display().to_string(),
        })
    }
}

/// The live server: the backend, the three stores and the MCP manager of
/// `AppState`.
struct ServerLive {
    state: Arc<crate::AppState>,
}

#[async_trait]
impl Live for ServerLive {
    async fn providers_written(&self) {
        // The path a hand edit takes: the stamp moved, so the next resolution
        // rebuilds every provider. `note_providers_file_written` is NOT called —
        // that belongs to the server's own endpoint writes, which build their
        // clients themselves.
        self.state.backend.reload_providers_if_changed().await;
    }

    async fn store_written(&self, store: StoreId, key: &str, value: Option<Value>) {
        match (store, key) {
            (StoreId::Skills, "agent.skills_enabled") => {
                let wanted = value
                    .as_ref()
                    .and_then(Value::as_bool)
                    .unwrap_or(self.state.config.agent.skills_enabled);
                *self.state.skills_enabled.write().await = wanted;
            }
            (StoreId::Coauthor, "git.coauthor") => {
                // No opinion in the store means the shipped default, which is
                // ON (`coauthor_settings::resolve_coauthor`).
                let wanted = value.as_ref().and_then(Value::as_bool);
                *self.state.coauthor.write().await = wanted.unwrap_or(true);
            }
            (StoreId::Research, key) => {
                let mut research = self.state.research_config.write().await;
                apply_research_change(&mut research, key, value.as_ref());
            }
            _ => {}
        }
    }

    async fn mcp_written(&self) {
        if let Err(error) = crate::mcp_handlers::reload_mcp_manager_from_disk(&self.state).await {
            // The file is written and correct; what failed is the manager. The
            // next `/api/mcp/reload`, or the next restart, picks it up.
            tracing::warn!(error = %error, "mcp.json was written but the manager did not reload");
        }
    }

    async fn live_value(&self, key: &str) -> Option<Value> {
        match key {
            "agent.skills_enabled" => Some(Value::Bool(*self.state.skills_enabled.read().await)),
            "git.coauthor" => Some(Value::Bool(*self.state.coauthor.read().await)),
            "research.searcher_model" => Some(Value::String(
                self.state
                    .research_config
                    .read()
                    .await
                    .searcher_model
                    .clone(),
            )),
            "research.curator_model" => Some(Value::String(
                self.state
                    .research_config
                    .read()
                    .await
                    .curator_model
                    .clone(),
            )),
            "research.reviewer_model" => Some(Value::String(
                self.state
                    .research_config
                    .read()
                    .await
                    .reviewer_model
                    .clone(),
            )),
            "research.reviewer_enabled" => Some(Value::Bool(
                self.state.research_config.read().await.reviewer_enabled,
            )),
            _ => None,
        }
    }

    async fn research(&self) -> crate::config::ResearchConfig {
        self.state.research_config.read().await.clone()
    }
}

// ===========================================================================
// providers.json
// ===========================================================================

/// The entries of one provider that are keys: one per leaf the file holds.
///
/// A row with a hole in it is one entry per value, never one entry per model of
/// the catalogue: a model nobody configured has no sampling block to report, and
/// inventing one is how a list stops being about this file.
fn provider_entries(entry: &DirectProviderCatalogEntry, file: &str) -> Vec<KeyInForce> {
    let Ok(json) = serde_json::to_value(entry) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for (key_segment, block) in PROVIDER_BLOCKS {
        let leaves = match block {
            BlockWhere::Flat(name) => json.get(*name).cloned().unwrap_or_default(),
            BlockWhere::Override(field) => override_field(&overrides_of(&json), field),
            BlockWhere::Field(_) => block_now(&json, block),
        };
        let Some(leaves) = leaves.as_object() else {
            continue;
        };
        for (leaf, value) in leaves {
            entries.push(KeyInForce {
                key: if matches!(block, BlockWhere::Field(_)) {
                    // One field, not a block with a leaf inside: the key is
                    // `providers.<id>.enabled`.
                    format!("providers.{}.{key_segment}", entry.id)
                } else {
                    format!("providers.{}.{key_segment}.{leaf}", entry.id)
                },
                value: Some(value.clone()),
                file: file.to_string(),
            });
        }
    }
    entries
}

/// One `providers.json` key, as the three parts it has: the provider, the block
/// (as the file spells it) and the leaf inside the block.
fn provider_parts(key: &str) -> Option<(String, &'static BlockWhere, String)> {
    let mut segments = key.split('.');
    if segments.next()? != "providers" {
        return None;
    }
    let id = segments.next()?.to_string();
    let first = segments.next()?;
    let block = block_of(first)?;
    let leaf = match segments.next() {
        // `providers.<id>.enabled`: a field that is its own leaf.
        None if matches!(block, BlockWhere::Field(name) if *name == first) => first.to_string(),
        // `providers.<id>.<block>.<leaf>`.
        Some(leaf) => leaf.to_string(),
        None => return None,
    };
    if segments.next().is_some() || id.is_empty() || leaf.is_empty() {
        return None;
    }
    Some((id, block, leaf))
}

/// The block a provider's file holds right now, as the diff paints it.
fn block_now(json: &Value, block: &BlockWhere) -> Value {
    match block {
        BlockWhere::Flat(name) => json
            .get(*name)
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default())),
        BlockWhere::Override(field) => override_field(&overrides_of(json), field),
        BlockWhere::Field(name) => {
            // Absent means on, the same answer the server's loader gives, so
            // the card says `true` for a file that says nothing.
            let value = json.get(*name).cloned().unwrap_or(Value::Bool(true));
            let mut block = serde_json::Map::new();
            block.insert((*name).to_string(), value);
            Value::Object(block)
        }
    }
}

/// The provider's block before and after the change, as JSON.
///
/// `{}` when the block does not exist yet, so adding a sampling block to a model
/// reads as the lines it adds under the name the person already knows.
fn provider_texts(path: &Path, change: &Change) -> Result<(String, String), String> {
    let (id, block, leaf) = provider_parts(&change.key).ok_or_else(|| {
        format!(
            "`{}` is not a `providers.<id>.<block>.<name>` key. Nothing was changed.",
            change.key
        )
    })?;
    let store = providers_store::load_strict_at(path).map_err(|error| {
        format!(
            "`{}` could not be read: {error}. Nothing was changed.",
            path.display()
        )
    })?;
    let Some(entry) = store.providers.iter().find(|entry| entry.id == id) else {
        return Err(format!(
            "provider `{id}` is not in `{}` (it comes from `blazer-server.toml`). Nothing was \
             changed.",
            path.display()
        ));
    };
    let json = serde_json::to_value(entry).map_err(|error| {
        format!("provider `{id}` could not be read as JSON: {error}. Nothing was changed.")
    })?;
    let before = block_now(&json, block);
    let mut after = before.clone();
    apply_block_change(&mut after, &leaf, change.value.as_ref())?;
    Ok((pretty(&before), pretty(&after)))
}

/// Put one leaf in (or take it out of) a JSON object.
fn apply_block_change(block: &mut Value, leaf: &str, value: Option<&Value>) -> Result<(), String> {
    let map = block.as_object_mut().ok_or_else(|| {
        format!("`{leaf}`: the block it would go in is not a JSON object. Nothing was changed.")
    })?;
    match value {
        Some(value) => {
            map.insert(leaf.to_string(), value.clone());
        }
        None => {
            map.remove(leaf);
        }
    }
    Ok(())
}

/// The block as the file would write it: pretty, so the card's lines are the
/// lines of `providers.json`.
fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// One field of one provider, written atomically and only if it reads back as
/// the card said.
///
/// The validation and the write both happen on the copy read inside the store's
/// lock, so the model's value meets the file as it is now — not as it was when
/// the preview was painted, and never over an entry that moved meanwhile.
fn write_provider_key(path: &Path, change: &Change) -> Result<(), String> {
    let (id, block, leaf) = provider_parts(&change.key).ok_or_else(|| {
        format!(
            "`{}` is not a `providers.<id>.<block>.<name>` key. Nothing was changed.",
            change.key
        )
    })?;
    // The block the file will hold once the change is in, as the typed entry
    // writes it. Not the model's raw numbers: a sampling knob is an `f32` in the
    // file, so `0.7` is read back as `0.699999988079071` and comparing the two
    // spellings would call a good save a failed one. The card still paints what
    // the person asked for, which is the number they typed.
    let expected = {
        let store = providers_store::load_strict_at(path).map_err(|error| {
            format!(
                "`{}` could not be read: {error}. Nothing was changed.",
                path.display()
            )
        })?;
        let entry = store
            .providers
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| {
                format!(
                    "provider `{id}` is not in `{}` (it comes from `blazer-server.toml`), so there                      is nothing to change there. Nothing was changed.",
                    path.display()
                )
            })?;
        let updated = provider_with_change(entry, block, &leaf, change.value.as_ref())?;
        let json = serde_json::to_value(&updated).map_err(|error| {
            format!("the change could not be read back ({error}). Nothing was changed.")
        })?;
        pretty(&block_now(&json, block))
    };
    let mut problem: Option<String> = None;
    let wrote = providers_store::patch_existing_at(path, &id, |entry| {
        match provider_with_change(entry, block, &leaf, change.value.as_ref()) {
            Ok(updated) => {
                *entry = updated;
                true
            }
            Err(error) => {
                problem = Some(error);
                false
            }
        }
    })
    .map_err(|error| {
        format!(
            "`{}` could not be saved ({error}). Nothing was changed.",
            path.display()
        )
    })?;
    if let Some(problem) = problem {
        return Err(problem);
    }
    if !wrote {
        return Err(format!(
            "provider `{id}` is not in `{}` (it comes from `blazer-server.toml`), so there is \
             nothing to change there. Nothing was changed.",
            path.display()
        ));
    }
    // The reader the server uses at start-up, on the file that was just renamed
    // into place, and the block it has to be.
    let store = providers_store::load_strict_at(path).map_err(|error| {
        format!(
            "`{}` was written but does not read back: {error}. Fix the file by hand.",
            path.display()
        )
    })?;
    let entry = store
        .providers
        .iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| format!("provider `{id}` disappeared from `{}`.", path.display()))?;
    let json = serde_json::to_value(entry).unwrap_or(Value::Null);
    if pretty(&block_now(&json, block)) != expected {
        return Err(format!(
            "`{key}` was written but the block does not read back as the preview said \
             (expected {expected}, read {actual}). Check `{file}` by hand.",
            key = change.key,
            expected = expected,
            actual = pretty(&block_now(&json, block)),
            file = path.display(),
        ));
    }
    Ok(())
}

/// The entry with one leaf of one block changed, validated the way the loader
/// validates it.
///
/// The round trip through JSON is the point: the block goes in as a
/// `serde_json::Value` and comes back as the field's own type, so a sampling knob
/// the file cannot hold is refused here with the type's complaint, and a variant
/// whose `body` names a managed key is refused by
/// [`blazer_common::variants::validate`] — the same function the file is read
/// with, not a copy of the rule.
fn provider_with_change(
    entry: &DirectProviderCatalogEntry,
    block: &BlockWhere,
    leaf: &str,
    value: Option<&Value>,
) -> Result<DirectProviderCatalogEntry, String> {
    let mut json = serde_json::to_value(entry).map_err(|error| {
        format!(
            "provider `{}` could not be read: {error}. Nothing was changed.",
            entry.id
        )
    })?;
    let map = json
        .as_object_mut()
        .ok_or_else(|| "the provider is not a JSON object. Nothing was changed.".to_string())?;
    match block {
        BlockWhere::Flat(name) => {
            let slot = map
                .entry((*name).to_string())
                .or_insert_with(|| Value::Object(Default::default()));
            apply_block_change(slot, leaf, value)?;
        }
        BlockWhere::Override(field) => {
            let overrides = map
                .entry("modelOverrides".to_string())
                .or_insert_with(|| Value::Object(Default::default()));
            match value {
                Some(value) => {
                    let override_json = overrides
                        .as_object_mut()
                        .ok_or_else(|| {
                            "`modelOverrides` is not a JSON object. Fix the file by hand."
                                .to_string()
                        })?
                        .entry(leaf.to_string())
                        .or_insert_with(|| Value::Object(Default::default()));
                    apply_block_change(override_json, field, Some(value))?;
                }
                None => {
                    // «No override»: drop the field, and the model's entry with
                    // it when nothing else is left — the same shape
                    // `set_model_context` writes.
                    if let Some(overrides) = overrides.as_object_mut() {
                        if let Some(override_json) = overrides.get_mut(leaf) {
                            apply_block_change(override_json, field, None)?;
                            if override_json.as_object().is_some_and(|map| map.is_empty()) {
                                overrides.remove(leaf);
                            }
                        }
                    }
                }
            }
        }
        BlockWhere::Field(name) => {
            // The field IS the leaf: it goes at the top of the entry, and a
            // `None` takes it out, which is how «on» is spelled.
            apply_block_change(&mut json, name, value)?;
        }
    }
    let attempted = block_now(&json, block);
    let updated: DirectProviderCatalogEntry = serde_json::from_value(json).map_err(|error| {
        format!(
            "`{leaf}` is not valid for the provider `{}` as it would be written: {error}. Nothing \
             was changed. The block it tried to save was {attempted}.",
            entry.id
        )
    })?;
    blazer_common::variants::validate(&updated.id, &updated.models, &updated.model_variants)?;
    Ok(updated)
}

// ===========================================================================
// the three stores
// ===========================================================================

/// A store as the values in force say it, before and after.
///
/// The values in force, not the file's lines: a store with no line of its own
/// still has a value (`blazer-server.toml`'s), and the person saying yes to
/// «skills off» is saying yes to the switch, not to a line appearing in a file.
/// The research snapshot is the whole `[research]`, because that is what the
/// store keeps and what the change will write.
async fn store_texts(change: &Change, live: &dyn Live) -> Result<(String, String), String> {
    let before = match store_field(&change.key) {
        Some(StoreField::Leaf(name)) => {
            let mut document = serde_json::Map::new();
            if let Some(value) = live.live_value(&change.key).await {
                document.insert(name.to_string(), value);
            }
            Value::Object(document)
        }
        Some(StoreField::Research(_)) => {
            let config = live.research().await;
            serde_json::json!({ "research": config })
        }
        None => {
            return Err(format!(
                "`{}` is not a key this server's stores hold. Nothing was changed.",
                change.key
            ));
        }
    };
    let mut after = before.clone();
    apply_store_change(&mut after, change)?;
    Ok((pretty(&before), pretty(&after)))
}

/// One key applied to the JSON a store holds.
///
/// The `research` snapshot is the exception to «one field at a time»: the store
/// keeps a whole `ResearchConfig`, so a change there is written as the complete
/// merged document by [`write_store`], and here it is only one field of it.
fn apply_store_change(block: &mut Value, change: &Change) -> Result<(), String> {
    let Some(field) = store_field(&change.key) else {
        return Err(format!(
            "`{}` is not a key this server's stores hold. Nothing was changed.",
            change.key
        ));
    };
    let map = block
        .as_object_mut()
        .ok_or_else(|| "the store is not a JSON object. Nothing was changed.".to_string())?;
    match field {
        StoreField::Leaf(name) => {
            if let Some(value) = change.value.clone() {
                map.insert(name.to_string(), value);
            } else {
                map.remove(name);
            }
        }
        StoreField::Research(name) => {
            if map.get("research").is_none() {
                map.insert("research".to_string(), Value::Object(Default::default()));
            }
            let research = map
                .get_mut("research")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| {
                    "`research` of the store is not an object. Fix the file by hand.".to_string()
                })?;
            if let Some(value) = change.value.clone() {
                research.insert(name.to_string(), value);
            } else {
                research.remove(name);
            }
        }
    }
    Ok(())
}

/// Where a key sits inside a store's file.
enum StoreField {
    /// A field of the file itself (`skills_enabled`).
    Leaf(&'static str),
    /// A field of the `research` snapshot.
    Research(&'static str),
}

fn store_field(key: &str) -> Option<StoreField> {
    match key {
        "agent.skills_enabled" => Some(StoreField::Leaf("skills_enabled")),
        "git.coauthor" => Some(StoreField::Leaf("coauthor")),
        "research.searcher_model" => Some(StoreField::Research("searcher_model")),
        "research.curator_model" => Some(StoreField::Research("curator_model")),
        "research.reviewer_model" => Some(StoreField::Research("reviewer_model")),
        "research.reviewer_enabled" => Some(StoreField::Research("reviewer_enabled")),
        _ => None,
    }
}

/// Write one key through the store's own writer.
///
/// The research snapshot is written whole and from the values in force: the live
/// `ResearchConfig` is already `blazer-server.toml` overlaid with what the store
/// said, so writing it back keeps every field that the change did not name. And
/// the two halves of the same file that are nobody else's business —
/// `tools_web`, `search_tiers` — are carried as they are.
async fn write_store(
    path: &Path,
    store: StoreId,
    change: &Change,
    live: &dyn Live,
) -> Result<(), String> {
    let text = match store {
        StoreId::Skills => {
            let mut doc: crate::skills_api::SkillsSettingsStoreFile = read_store(path)?;
            doc.skills_enabled = change.value.as_ref().and_then(Value::as_bool);
            to_json(&doc)?
        }
        StoreId::Coauthor => {
            let mut doc: crate::coauthor_settings::CoauthorSettingsStoreFile = read_store(path)?;
            doc.coauthor = change.value.as_ref().and_then(Value::as_bool);
            to_json(&doc)?
        }
        StoreId::Research => {
            let mut doc: crate::research::ResearchSettingsStoreFile = read_store(path)?;
            // From the values in force, not from `Default`: the store carries a
            // whole `[research]`, and the rest of it is `blazer-server.toml`'s.
            let mut config = live.research().await;
            apply_research_change(&mut config, &change.key, change.value.as_ref());
            doc.research = Some(config);
            to_json(&doc)?
        }
    };
    blazer_common::atomic_write::write_atomically(path, &text).map_err(|error| {
        format!(
            "`{}` could not be saved ({error}). Nothing was changed.",
            path.display()
        )
    })?;
    // Read back with the type the server reads it with: a store it cannot read
    // is a switch that silently does nothing.
    match store {
        StoreId::Skills => {
            let _: crate::skills_api::SkillsSettingsStoreFile = read_store(path)?;
        }
        StoreId::Coauthor => {
            let _: crate::coauthor_settings::CoauthorSettingsStoreFile = read_store(path)?;
        }
        StoreId::Research => {
            let _: crate::research::ResearchSettingsStoreFile = read_store(path)?;
        }
    }
    Ok(())
}

/// One field of a `ResearchConfig`, or nothing when the key is not one of the
/// four the registry lists.
fn apply_research_change(
    config: &mut crate::config::ResearchConfig,
    key: &str,
    value: Option<&Value>,
) {
    match (key, value) {
        ("research.searcher_model", Some(Value::String(text))) => {
            config.searcher_model = text.clone()
        }
        ("research.curator_model", Some(Value::String(text))) => {
            config.curator_model = text.clone()
        }
        ("research.reviewer_model", Some(Value::String(text))) => {
            config.reviewer_model = text.clone()
        }
        ("research.reviewer_enabled", Some(Value::Bool(flag))) => config.reviewer_enabled = *flag,
        // `null` puts back the value `blazer-server.toml` (or its default) says,
        // which is what «remove the key» means for a field of a snapshot.
        ("research.searcher_model", None) => config.searcher_model = "session".to_string(),
        ("research.curator_model", None) => config.curator_model = "session".to_string(),
        ("research.reviewer_model", None) => config.reviewer_model = "session".to_string(),
        ("research.reviewer_enabled", None) => config.reviewer_enabled = true,
        _ => {}
    }
}

/// A store's JSON, read with the type the server reads it with. A missing file is
/// an empty document — the first write is not an error.
fn read_store<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|error| {
            format!(
                "`{}` does not parse ({error}). Nothing was changed.",
                path.display()
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(format!(
            "`{}` could not be read ({error}). Nothing was changed.",
            path.display()
        )),
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string_pretty(value)
        .map_err(|error| format!("the store could not be written ({error}). Nothing was changed."))
}

// ===========================================================================
// mcp.json
// ===========================================================================

/// One server's block, before and after: `{}` for a server that is new, so the
/// card paints the block that is about to be added.
fn mcp_texts(path: &Path, change: &Change) -> Result<(String, String), String> {
    let name = mcp_name(&change.key).ok_or_else(|| {
        format!(
            "`{}` is not a `mcp.servers.<name>` key. Nothing was changed.",
            change.key
        )
    })?;
    let current = mcp_servers(path)?;
    let before = current
        .iter()
        .find(|(server, _)| *server == name)
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| Value::Object(Default::default()));
    let after = match &change.value {
        Some(value) => {
            // The block as the file will spell it, not as the model typed it:
            // `type` is an alias the file writes as `server_type`, and a card
            // that showed one and saved the other would be a card that lies.
            let server = checked_mcp_server(&name, value)?;
            serde_json::to_value(&server).map_err(|error| {
                format!("`mcp.servers.{name}` could not be read: {error}. Nothing was changed.")
            })?
        }
        None => Value::Object(Default::default()),
    };
    Ok((pretty(&before), pretty(&after)))
}

/// The name of the server a key names.
fn mcp_name(key: &str) -> Option<String> {
    let rest = key.strip_prefix("mcp.servers.")?;
    (!rest.is_empty() && !rest.contains('.')).then(|| rest.to_string())
}

/// The file, read with the type the connection manager reads it with.
fn mcp_config_at(path: &Path) -> Result<crate::mcp_config::McpConfig, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            // Normalised the way `McpConfig::load_default` normalises it: the map
            // key is a server's name and an absent transport is stdio, so what
            // the desk reports is what the manager would connect.
            let mut config: crate::mcp_config::McpConfig =
                serde_json::from_str(&text).map_err(|error| {
                    format!(
                        "`{}` does not parse ({error}). Nothing was changed.",
                        path.display()
                    )
                })?;
            config.normalize();
            Ok(config)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(crate::mcp_config::McpConfig {
                mcp_servers: Default::default(),
            })
        }
        Err(error) => Err(format!(
            "`{}` could not be read ({error}). Nothing was changed.",
            path.display()
        )),
    }
}

/// Every server of `mcp.json`, in the order the file lists them, as JSON.
fn mcp_servers(path: &Path) -> Result<Vec<(String, Value)>, String> {
    let mut servers: Vec<(String, Value)> = mcp_config_at(path)?
        .mcp_servers
        .iter()
        .filter_map(|(name, server)| Some((name.clone(), serde_json::to_value(server).ok()?)))
        .collect();
    servers.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(servers)
}

/// Check one server block against the rules a connection needs, so a block that
/// could never connect is not written.
///
/// The same transports the web's upsert endpoint accepts and the same two
/// requirements: a local server needs the command that starts it, a remote one
/// needs an http(s) address. A field the block carries that the type does not
/// know is refused too — serde would drop it in silence, and a typo in an `env`
/// map is a connector that starts without its variable.
fn checked_mcp_server(name: &str, value: &Value) -> Result<blazer_mcp::McpServerConfig, String> {
    let object = value.as_object().ok_or_else(|| {
        format!(
            "`mcp.servers.{name}` takes a JSON object (`{{\"type\": \"stdio\", \"command\": \
             \"…\"}}`). Nothing was changed."
        )
    })?;
    let server: blazer_mcp::McpServerConfig =
        serde_json::from_value(value.clone()).map_err(|error| {
            format!(
                "`mcp.servers.{name}` is not an MCP server block ({error}). Nothing was changed."
            )
        })?;
    let transport = if server.server_type.trim().is_empty() {
        "stdio"
    } else {
        server.server_type.trim()
    };
    let filled = |field: &Option<String>| {
        field
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    match transport.to_ascii_lowercase().as_str() {
        "stdio" => {
            if filled(&server.command).is_none() {
                return Err(format!(
                    "`mcp.servers.{name}` is stdio and needs the `command` that starts it. \
                     Nothing was changed."
                ));
            }
        }
        "http" | "sse" => {
            let Some(url) = filled(&server.url) else {
                return Err(format!(
                    "`mcp.servers.{name}` is {transport} and needs its `url`. Nothing was changed."
                ));
            };
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return Err(format!(
                    "`mcp.servers.{name}` has `{}`, which is not an http or https address, so no \
                     server can be reached there. Nothing was changed.",
                    blazer_mcp::mask_url(&url)
                ));
            }
        }
        other => {
            return Err(format!(
                "`mcp.servers.{name}` says `{other}`, which is not a transport Blazer has: a \
                 server is either stdio or http. Nothing was changed."
            ));
        }
    }
    let known: Vec<String> = serde_json::to_value(&server)
        .ok()
        .and_then(|json| json.as_object().map(|map| map.keys().cloned().collect()))
        .unwrap_or_default();
    if let Some(unknown) = object
        .keys()
        .find(|key| key.as_str() != "type" && !known.iter().any(|known| known == *key))
    {
        return Err(format!(
            "`mcp.servers.{name}` carries `{unknown}`, which is not a field of an MCP server \
             (`{}`). Nothing was changed.",
            known.join("`, `")
        ));
    }
    Ok(server)
}

/// Write one server into `mcp.json`, keeping every other one.
fn write_mcp_server(path: &Path, change: &Change) -> Result<(), String> {
    let name = mcp_name(&change.key).ok_or_else(|| {
        format!(
            "`{}` is not a `mcp.servers.<name>` key. Nothing was changed.",
            change.key
        )
    })?;
    let mut config = mcp_config_at(path)?;
    match &change.value {
        Some(value) => {
            checked_mcp_server(&name, value)?;
            let server: blazer_mcp::McpServerConfig = serde_json::from_value(value.clone())
                .map_err(|error| {
                    format!(
                        "`mcp.servers.{name}` is not an MCP server block ({error}). Nothing was \
                         changed."
                    )
                })?;
            config.mcp_servers.insert(name.clone(), server);
        }
        None => {
            if config.mcp_servers.remove(&name).is_none() {
                return Err(format!(
                    "`{}` has no server named `{name}`, so there is nothing to remove. Nothing \
                     was changed.",
                    path.display()
                ));
            }
        }
    }
    // The map key is the server's identity, so it wins over a `name` in the body
    // (the same rule the loader applies when it reads the file).
    config.normalize();
    let text = serde_json::to_string_pretty(&config)
        .map_err(|error| format!("`mcp.json` could not be written ({error})."))?;
    blazer_common::atomic_write::write_atomically(path, &text).map_err(|error| {
        format!(
            "`{}` could not be saved ({error}). Nothing was changed.",
            path.display()
        )
    })?;
    let back = mcp_config_at(path)?;
    let present = back.mcp_servers.contains_key(&name);
    if present != change.value.is_some() {
        return Err(format!(
            "`mcp.servers.{name}` was written but does not read back as the preview said. Check \
             `{}` by hand.",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    /// A desk over a temporary home: the four files a person has, with a provider
    /// that carries the two blocks this lot is about, and a server already
    /// configured so «keeping the others» has something to keep.
    struct Site {
        _dir: tempfile::TempDir,
        homes: Homes,
        live: Arc<Recorder>,
    }

    #[derive(Default)]
    struct Recorder {
        providers: Mutex<usize>,
        mcp: Mutex<usize>,
        stores: Mutex<Vec<(StoreId, String, Option<Value>)>>,
        research: Mutex<Option<crate::config::ResearchConfig>>,
        skills: Mutex<bool>,
    }

    impl Recorder {
        fn with_research() -> Arc<Self> {
            let recorder = Recorder::default();
            // A `[research]` that only `blazer-server.toml` could have said: the
            // test proves a one-field change does not rewrite it with defaults.
            *recorder.research.lock().unwrap() = Some(
                serde_json::from_value(json!({
                    "searcher_model": "local/qwen4",
                    "curator_model": "local/qwen4",
                    "max_tool_calls": 77,
                    "retention_hours": 9
                }))
                .expect("a research configuration"),
            );
            *recorder.skills.lock().unwrap() = true;
            Arc::new(recorder)
        }
    }

    #[async_trait]
    impl Live for Recorder {
        async fn providers_written(&self) {
            *self.providers.lock().unwrap() += 1;
        }

        async fn store_written(&self, store: StoreId, key: &str, value: Option<Value>) {
            self.stores
                .lock()
                .unwrap()
                .push((store, key.to_string(), value));
        }

        async fn mcp_written(&self) {
            *self.mcp.lock().unwrap() += 1;
        }

        async fn live_value(&self, key: &str) -> Option<Value> {
            let research = self.research.lock().unwrap().clone();
            match key {
                "agent.skills_enabled" => Some(Value::Bool(*self.skills.lock().unwrap())),
                "git.coauthor" => Some(Value::Bool(true)),
                "research.searcher_model" => Some(Value::String(research?.searcher_model)),
                "research.reviewer_enabled" => Some(Value::Bool(research?.reviewer_enabled)),
                _ => None,
            }
        }

        async fn research(&self) -> crate::config::ResearchConfig {
            self.research.lock().unwrap().clone().unwrap_or_else(|| {
                serde_json::from_value(json!({})).expect("a research configuration")
            })
        }
    }

    /// The provider file of a local endpoint: two providers, one of them with
    /// the two blocks of lotes 149 and 151, and a field nobody is touching.
    const PROVIDERS: &str = r#"{
      "providers": [
        {
          "id": "local",
          "baseUrl": "http://model-box:8081",
          "label": "Casa",
          "models": ["qwen4-35b-a3b"],
          "modelContextSizes": { "qwen4-35b-a3b": 65536 },
          "modelSampling": {
            "qwen4-35b-a3b": { "thinking": { "temperature": 1.0, "top_k": 20 } }
          }
        },
        {
          "id": "cloud",
          "baseUrl": "https://api.mistral.ai",
          "models": ["mistral-large"],
          "modelOutputTokens": { "mistral-large": 8192 }
        }
      ],
      "disconnected": ["unused"]
    }"#;

    fn home() -> Site {
        let dir = tempfile::TempDir::new().expect("a temporary folder");
        let providers = dir.path().join("providers.json");
        std::fs::write(&providers, PROVIDERS).expect("the provider file");
        let mcp = dir.path().join("mcp.json");
        std::fs::write(
            &mcp,
            r#"{"mcpServers": {"docs": {"type": "stdio", "command": "docs-server"}}}"#,
        )
        .expect("the mcp file");
        let homes = Homes {
            providers: Some(providers),
            skills: Some(dir.path().join("skills-settings.json")),
            research: Some(dir.path().join("research-settings.json")),
            coauthor: Some(dir.path().join("coauthor-settings.json")),
            mcp: Some(mcp),
        };
        let live = Recorder::with_research();
        Site {
            _dir: dir,
            homes,
            live,
        }
    }

    impl Site {
        fn desk(&self) -> ServerDesk {
            ServerDesk::over(self.homes.clone(), self.live.clone())
        }

        fn text(&self, name: &str) -> String {
            let path = match name {
                "providers.json" => self.homes.providers.as_ref().unwrap(),
                "mcp.json" => self.homes.mcp.as_ref().unwrap(),
                other => panic!("no file called {other}"),
            };
            std::fs::read_to_string(path).expect("the file")
        }

        fn providers_json(&self) -> Value {
            serde_json::from_str(&self.text("providers.json")).expect("valid JSON")
        }
    }

    fn change(key: &str, value: Value) -> Change {
        Change {
            key: key.to_string(),
            value: Some(value),
        }
    }

    /// The desk answers what the files say, and only that: one entry per value a
    /// file holds, each naming the file it came from, and the stores report the
    /// value in force rather than the absence of an override.
    #[tokio::test]
    async fn the_desk_answers_providers_the_stores_and_mcp() {
        let home = home();
        let entries = home.desk().entries().await.expect("the desk answers");
        let key = |key: &str| {
            entries
                .iter()
                .find(|entry| entry.key == key)
                .unwrap_or_else(|| panic!("{key} is missing: {entries:?}"))
        };

        assert_eq!(
            key("providers.local.model_context_sizes.qwen4-35b-a3b").value,
            Some(json!(65536))
        );
        assert_eq!(
            key("providers.local.model_sampling.qwen4-35b-a3b").value,
            Some(json!({ "thinking": { "temperature": 1.0, "top_k": 20 } })),
            "the block of lote 149 is readable as the file spells it"
        );
        assert_eq!(
            key("providers.cloud.model_output_tokens.mistral-large").value,
            Some(json!(8192)),
            "the older flat map is folded by the loader, so the key is still one entry"
        );
        assert_eq!(
            key("providers.cloud.model_output_tokens.mistral-large").value,
            Some(json!(8192))
        );
        assert_eq!(
            key("agent.skills_enabled").value,
            Some(json!(true)),
            "a store with no line of its own still has a value in force"
        );
        assert_eq!(
            key("research.searcher_model").value,
            Some(json!("local/qwen4"))
        );
        let docs = key("mcp.servers.docs")
            .value
            .clone()
            .expect("the docs server");
        assert_eq!(
            docs["name"], "docs",
            "a server is one entry, and the map key is its name"
        );
        assert_eq!(docs["command"], "docs-server");
        assert!(
            entries.iter().all(|entry| !entry.file.is_empty()),
            "every entry names its file"
        );
    }

    /// One field, one provider: what the person left alone in the same file is
    /// still there afterwards, the file is one JSON document, and the running
    /// server was told to reload — that is what makes «se aplica ahora» true.
    #[tokio::test]
    async fn one_field_of_one_provider_is_written_and_the_rest_stays() {
        let home = home();
        let applied = home
            .desk()
            .apply(&change(
                "providers.local.model_context_sizes.qwen4-35b-a3b",
                json!(131072),
            ))
            .await
            .expect("a number the file takes");

        assert_eq!(
            applied.key,
            "providers.local.model_context_sizes.qwen4-35b-a3b"
        );
        assert_eq!(applied.value, Some(json!(131072)));
        assert!(applied.file.ends_with("providers.json"), "{applied:?}");
        assert_eq!(
            *home.live.providers.lock().unwrap(),
            1,
            "the reload was asked for"
        );

        let file = home.providers_json();
        // The context window is written where the server writes it today — the
        // per-model override — and not into the flat map the loader folds away.
        assert_eq!(
            file["providers"][0]["modelOverrides"]["qwen4-35b-a3b"]["contextSize"],
            131072
        );
        assert_eq!(
            file["providers"][0]["label"], "Casa",
            "the label is not ours to touch"
        );
        assert_eq!(
            file["providers"][0]["modelSampling"]["qwen4-35b-a3b"]["thinking"]["top_k"], 20,
            "the sampling block of the same provider survives"
        );
        assert_eq!(
            file["providers"][1]["id"], "cloud",
            "the other provider survives"
        );
        assert_eq!(
            file["disconnected"][0], "unused",
            "the tombstones in the same file survive"
        );
        // And the other provider's own numbers still resolve, wherever the save
        // spelled them (a save folds the old flat maps into the overrides).
        let store = providers_store::load_strict_at(home.homes.providers.as_ref().unwrap())
            .expect("the file reads back");
        let cloud = store
            .providers
            .iter()
            .find(|entry| entry.id == "cloud")
            .expect("the other provider is still there");
        assert_eq!(
            cloud
                .model_overrides
                .get("mistral-large")
                .and_then(|over| over.output_tokens),
            Some(8192),
            "a field nobody touched keeps its value"
        );
    }

    /// Lote 163: the switch is a key of the registry, so the configurator agent
    /// can flip it from a chat, and flipping it back leaves the file in the
    /// shape every older file has.
    #[tokio::test]
    async fn the_provider_switch_is_a_key_the_desk_lists_and_flips() {
        let home = home();
        let listed = home.desk().entries().await.unwrap();
        let row = listed
            .iter()
            .find(|row| row.key == "providers.local.enabled")
            .expect("the switch is a key in force, and it reads as on");
        assert_eq!(row.value, Some(json!(true)));

        let applied = home
            .desk()
            .apply(&change("providers.local.enabled", json!(false)))
            .await
            .expect("a boolean the file takes");
        assert_eq!(applied.value, Some(json!(false)));
        assert_eq!(*home.live.providers.lock().unwrap(), 1, "the reload was asked for");
        let file = home.providers_json();
        assert_eq!(file["providers"][0]["enabled"], false);
        assert_eq!(
            file["providers"][0]["label"], "Casa",
            "the rest of the entry is not ours to touch"
        );

        let listed = home.desk().entries().await.unwrap();
        assert_eq!(
            listed
                .iter()
                .find(|row| row.key == "providers.local.enabled")
                .unwrap()
                .value,
            Some(json!(false)),
            "the desk reads back what the file says"
        );

        home.desk()
            .apply(&change("providers.local.enabled", json!(true)))
            .await
            .expect("on is a value the file takes");
        let file = home.providers_json();
        assert!(
            file["providers"][0].get("enabled").is_none(),
            "switching it back on leaves no trace: {file}"
        );
        let listed = home.desk().entries().await.unwrap();
        assert_eq!(
            listed
                .iter()
                .find(|row| row.key == "providers.local.enabled")
                .unwrap()
                .value,
            Some(json!(true))
        );
    }

    /// The novelty of lotes 149 and 151: a variant's `body` may not name a key
    /// Blazer writes itself, and that rule is the loader's — `variants::validate`
    /// — not a copy. If it is broken, nothing is written, not even the block.
    #[tokio::test]
    async fn a_variant_body_that_names_a_managed_key_is_refused_by_name() {
        let home = home();
        let before = home.text("providers.json");
        let error = home
            .desk()
            .apply(&change(
                "providers.local.model_variants.qwen4-35b-a3b+lora",
                json!({
                    "model": "qwen4-35b-a3b",
                    "body": { "lora": [{ "id": 0, "scale": 1.0 }], "temperature": 0.9 }
                }),
            ))
            .await
            .expect_err("a managed key in a body is the loader's refusal");

        assert!(error.contains("temperature"), "{error}");
        assert!(error.contains("qwen4-35b-a3b+lora"), "{error}");
        assert_eq!(
            home.text("providers.json"),
            before,
            "a refused change leaves the file byte for byte as it was"
        );
        assert_eq!(
            *home.live.providers.lock().unwrap(),
            0,
            "and asks for no reload"
        );

        // The same variant without the managed key lands, and reads back.
        home.desk()
            .apply(&change(
                "providers.local.model_variants.qwen4-35b-a3b+lora",
                json!({
                    "model": "qwen4-35b-a3b",
                    "label": "Qwen4 + LoRA",
                    "body": { "lora": [{ "id": 0, "scale": 1.0 }] }
                }),
            ))
            .await
            .expect("a variant that only adds a body is a variant");
        let file = home.providers_json();
        assert_eq!(
            file["providers"][0]["modelVariants"]["qwen4-35b-a3b+lora"]["label"],
            "Qwen4 + LoRA"
        );
    }

    /// A text-only variant (`prompt`, no body) lands through the desk too and
    /// reads back: the block is written whole, so the new field needs no new
    /// plumbing — it is pinned here so the shape stays written and readable.
    #[tokio::test]
    async fn a_text_only_variant_lands_through_the_desk_and_reads_back() {
        let home = home();
        home.desk()
            .apply(&change(
                "providers.local.model_variants.qwen4-35b-a3b+ear",
                json!({
                    "model": "qwen4-35b-a3b",
                    "label": "Con oído",
                    "prompt": "You receive audio attachments."
                }),
            ))
            .await
            .expect("a variant that only adds system text is a variant");
        let file = home.providers_json();
        let variant = &file["providers"][0]["modelVariants"]["qwen4-35b-a3b+ear"];
        assert_eq!(variant["model"], "qwen4-35b-a3b");
        assert_eq!(variant["label"], "Con oído");
        assert_eq!(variant["prompt"], "You receive audio attachments.");

        // And it reads back as a variant: listed, pointing at its model.
        let entries = home.desk().entries().await.expect("the desk answers");
        assert!(entries.iter().any(|entry| {
            entry.key == "providers.local.model_variants.qwen4-35b-a3b+ear"
        }));
    }

    /// A sampling block is a block: a knob the type cannot hold is refused before
    /// anything is opened, and the preview shows the lines the file would gain so
    /// the person says yes to what they can see.
    #[tokio::test]
    async fn a_sampling_block_the_file_cannot_read_is_refused_and_a_good_one_lands() {
        let home = home();
        let error = home
            .desk()
            .apply(&change(
                "providers.cloud.model_sampling.mistral-large",
                json!({ "temperature": "caliente" }),
            ))
            .await
            .expect_err("a temperature that is not a number is not a sampling");
        assert!(
            error.to_lowercase().contains("temperature") && error.contains("caliente"),
            "the refusal echoes the block it rejected, so the model sees the knob: {error}"
        );
        assert!(
            error.contains("Nothing was changed"),
            "every refusal says the file is untouched: {error}"
        );

        let preview = home
            .desk()
            .preview(&change(
                "providers.cloud.model_sampling.mistral-large",
                json!({ "temperature": 0.7, "top_p": 0.9 }),
            ))
            .await
            .expect("a diff to paint");
        assert!(
            preview.lines.iter().any(|line| line.starts_with('+')),
            "an addition paints `+` lines: {preview:?}"
        );
        assert!(
            preview
                .lines
                .iter()
                .all(|line| !line.starts_with('-') || line.contains('{') || line.contains('}')),
            "the block did not exist, so nothing of it is removed: {preview:?}"
        );
        assert!(
            preview.file.ends_with("providers.json"),
            "the card says which file: {preview:?}"
        );

        home.desk()
            .apply(&change(
                "providers.cloud.model_sampling.mistral-large",
                json!({ "temperature": 0.7, "top_p": 0.9 }),
            ))
            .await
            .expect("a valid sampling block");
        let file = home.providers_json();
        assert_eq!(
            file["providers"][1]["modelSampling"]["mistral-large"]["temperature"],
            0.7
        );
    }

    /// `mcp.json`: the server that was there stays, the new one lands, the file
    /// is one document and the manager is reloaded — no restart, no `/reload`.
    #[tokio::test]
    async fn a_new_mcp_server_keeps_the_others_and_asks_for_the_reload() {
        let home = home();
        let error = home
            .desk()
            .apply(&change("mcp.servers.remote", json!({ "type": "http" })))
            .await
            .expect_err("an http server without a url reaches nothing");
        assert!(error.contains("url"), "{error}");
        assert_eq!(*home.live.mcp.lock().unwrap(), 0, "nothing was reloaded");

        home.desk()
            .apply(&change(
                "mcp.servers.remote",
                json!({ "type": "http", "url": "https://mcp.example.com" }),
            ))
            .await
            .expect("a remote server with its address");
        assert_eq!(
            *home.live.mcp.lock().unwrap(),
            1,
            "the manager was reloaded"
        );

        let file: Value = serde_json::from_str(&home.text("mcp.json")).expect("valid JSON");
        assert_eq!(
            file["mcpServers"]["remote"]["url"],
            "https://mcp.example.com"
        );
        assert_eq!(
            file["mcpServers"]["docs"]["command"], "docs-server",
            "the server that was already there is kept"
        );
    }

    /// The stores are written with their own shape and the live value moves. And
    /// a one-field research change writes the values in force, not `Default`:
    /// the other fields are `blazer-server.toml`'s and stay as they were.
    #[tokio::test]
    async fn the_stores_are_written_and_the_live_value_moves() {
        let home = home();
        home.desk()
            .apply(&change("agent.skills_enabled", json!(false)))
            .await
            .expect("a switch is a switch");
        let skills = std::fs::read_to_string(home.homes.skills.as_ref().unwrap()).unwrap();
        assert!(skills.contains("\"skills_enabled\": false"), "{skills}");
        assert_eq!(
            *home.live.stores.lock().unwrap(),
            vec![(
                StoreId::Skills,
                "agent.skills_enabled".to_string(),
                Some(json!(false))
            )],
            "the tool told the running server, not only the file"
        );

        home.desk()
            .apply(&change(
                "research.curator_model",
                json!("cloud/mistral-large"),
            ))
            .await
            .expect("a model name");
        let research: crate::research::ResearchSettingsStoreFile = serde_json::from_str(
            &std::fs::read_to_string(home.homes.research.as_ref().unwrap()).unwrap(),
        )
        .expect("a research store");
        let snapshot = research.research.expect("the snapshot is written whole");
        assert_eq!(snapshot.curator_model, "cloud/mistral-large");
        assert_eq!(
            snapshot.max_tool_calls, 77,
            "a field the change did not name keeps the value in force, not the default"
        );
        assert_eq!(snapshot.searcher_model, "local/qwen4");
    }

    /// The keys of the other surfaces are refused here with the sentence that
    /// says where they live: the server's desk writes five files and no TOML.
    #[tokio::test]
    async fn a_key_of_another_surface_is_refused_with_the_file_to_edit() {
        let home = home();
        for (key, needle) in [
            ("permissions.deny", "permissions.json"),
            ("ui.theme", "client.toml"),
            ("server.port", "blazer-server.toml"),
            ("git.coauthor", ""),
        ] {
            let result = home.desk().apply(&change(key, json!(true))).await;
            match result {
                Ok(applied) => assert_eq!(
                    applied.key, "git.coauthor",
                    "only the co-author switch is the server's among these"
                ),
                Err(error) => {
                    assert!(error.contains(needle), "`{key}`: {error}");
                    assert!(error.contains("Nothing was changed"), "{error}");
                }
            }
        }
    }
}
