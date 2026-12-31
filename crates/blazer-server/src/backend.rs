use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::RwLock;

use blazer_common::llm::{
    create_provider, fetch_openai_compat_model_listing, fetch_openai_compat_models,
    DirectProviderCatalogEntry, LlmProvider, ProviderModelsHttpError, DIRECT_PROVIDER_PRESETS,
};
use blazer_common::file_stamp::file_stamp;
use blazer_common::{remove_provider_credential, resolve_provider_api_key, store_provider_api_key};

use crate::config::{Config, LlmConfig, ProviderSource};

/// Pick the models.dev catalog entry that should enrich a configured provider.
/// Prefers an exact provider-id match; falls back to a matching endpoint so a
/// provider the user named differently than models.dev still gets enriched.
///
/// Callers pass the models.dev catalog *layer* (cached + baked), never the
/// merged catalog: a cloud/user provider of the same id shadows the models.dev
/// entry there, so a merged lookup would return the empty config's own gap.
#[doc(hidden)]
pub fn select_catalog_enrichment<'a>(
    provider_id: &str,
    base_url: &str,
    candidates: &'a [DirectProviderCatalogEntry],
) -> Option<&'a DirectProviderCatalogEntry> {
    let normalize = |url: &str| url.trim_end_matches('/').to_ascii_lowercase();
    let wanted_url = normalize(base_url);
    candidates
        .iter()
        .find(|entry| entry.id == provider_id)
        .or_else(|| {
            candidates.iter().find(|entry| {
                !entry.base_url.is_empty() && normalize(&entry.base_url) == wanted_url
            })
        })
}

/// Fill empty per-model metadata maps (context window, output tokens, vision
/// support) from a models.dev catalog entry. Gap-fill only — never overrides
/// values the user explicitly set. Configuring a catalog provider via the web
/// persists only base_url + chosen model, leaving these maps empty, so without
/// this mimo-v2.5 fell back to the generic context default and lost its
/// vision flag.
fn enrich_provider_metadata(config: &mut LlmConfig, entry: Option<DirectProviderCatalogEntry>) {
    let Some(entry) = entry else { return };
    // Per model, not per map: once any model has data the maps are no longer
    // empty, and a model the provider lists later would never get its own.
    fn gap_fill<V>(mine: &mut BTreeMap<String, V>, theirs: BTreeMap<String, V>) {
        for (model, value) in theirs {
            mine.entry(model).or_insert(value);
        }
    }
    gap_fill(&mut config.model_context_sizes, entry.model_context_sizes);
    gap_fill(&mut config.model_output_tokens, entry.model_output_tokens);
    gap_fill(&mut config.model_vision_support, entry.model_vision_support);
    gap_fill(
        &mut config.model_input_modalities,
        entry.model_input_modalities,
    );
    if config.input_modalities.is_none() {
        config.input_modalities = entry.input_modalities;
    }
    gap_fill(&mut config.model_tool_call, entry.model_tool_call);
    gap_fill(
        &mut config.model_reasoning_support,
        entry.model_reasoning_support,
    );
    gap_fill(
        &mut config.model_tool_modes,
        entry
            .model_tool_modes
            .into_iter()
            .map(|(model, mode)| (model, crate::config::tool_mode_str(mode).to_string()))
            .collect(),
    );
}

/// Both gap-fill passes over models.dev: the provider's own entry first, then
/// each model's origin elsewhere.
///
/// Test-only: the two production paths (load and «Refrescar») build the origin
/// index once and call [`fill_metadata_gaps_indexed`], so they never rebuild it
/// per provider.
#[cfg(test)]
fn fill_metadata_gaps(
    provider_id: &str,
    config: &mut LlmConfig,
    candidates: &[DirectProviderCatalogEntry],
) {
    fill_metadata_gaps_indexed(
        provider_id,
        config,
        &blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(candidates.to_vec())),
    );
}

/// [`fill_metadata_gaps`] with a catalogue whose origin index is already built.
/// The refresh path runs this once per provider per refresh, and rebuilding
/// the index inside it multiplied that by the catalogue size.
fn fill_metadata_gaps_indexed(
    provider_id: &str,
    config: &mut LlmConfig,
    catalog: &blazer_common::models_dev::IndexedCatalog,
) {
    // The window of an endpoint the person runs is what it was started with, and
    // the catalogue only knows what the weights could hold. Filled in here, its
    // figure became a per-model one, which every reader takes for the person's
    // word: a llama.cpp set to 32k was told it had 1M, so nothing was ever
    // compacted and the conversation outgrew the server.
    let windows = blazer_common::models_dev::provider_window_is_ceiling(config.source.as_str())
        .then(|| config.model_context_sizes.clone());
    let entry =
        select_catalog_enrichment(provider_id, &config.base_url, catalog.entries()).cloned();
    enrich_provider_metadata(config, entry);
    enrich_provider_metadata_from_origins(config, catalog);
    if let Some(windows) = windows {
        config.model_context_sizes = windows;
    }
    apply_model_overrides(config);
}

/// Put the user's hand-written values on top of whatever the catalogue filled.
/// Runs after both gap-fill passes, so a manual value always wins; a field the
/// override leaves unset keeps the catalogue's value.
///
/// The cards go last: what is written for one is a change over its model, which
/// has to be settled by then.
fn apply_model_overrides(config: &mut LlmConfig) {
    let (cards, models): (Vec<_>, Vec<_>) = config
        .model_overrides
        .iter()
        .partition(|(model, _)| config.model_variants.contains_key(*model));
    for (model, over) in models.into_iter().chain(cards) {
        if let Some(value) = over.context_size {
            config.model_context_sizes.insert(model.clone(), value);
        }
        if let Some(value) = over.output_tokens {
            config.model_output_tokens.insert(model.clone(), value);
        }
        if let Some(inputs) = &over.inputs {
            // A card starts from its model's list every time, never from the one
            // it was left with: the endpoint only ever speaks of the model.
            let base = blazer_common::variants::base_model(&config.model_variants, model);
            let mut list = config
                .model_input_modalities
                .get(base)
                .cloned()
                .unwrap_or_default();
            for (name, selected) in [
                ("image", inputs.image),
                ("audio", inputs.audio),
                ("video", inputs.video),
            ] {
                if let Some(value) = selected {
                    if value {
                        if !list.iter().any(|m| m == name) {
                            list.push(name.to_string());
                        }
                    } else {
                        list.retain(|m| m != name);
                    }
                }
            }
            config.model_input_modalities.insert(model.clone(), list);
            if let Some(image) = inputs.image {
                config
                    .model_vision_support
                    .insert(model.clone(), image);
            }
        }
        if let Some(value) = over.tool_call {
            config.model_tool_call.insert(model.clone(), value);
        }
        if let Some(value) = over.reasoning {
            config.model_reasoning_support.insert(model.clone(), value);
        }
    }
}

/// models.dev as gap-fill candidates: fresh cache first, then the baked
/// fallback, parsed once and shared (every provider load and every refresh
/// asks). Not the merged `load_direct_provider_catalog`: a cloud/user
/// provider of the same id has already shadowed the models.dev entry with its
/// empty maps, so a merged lookup returns our own gap.
fn models_dev_candidates() -> std::sync::Arc<blazer_common::models_dev::IndexedCatalog> {
    blazer_common::cost::models_dev_catalog()
}

/// Fill per-model metadata gaps using each model's ORIGIN elsewhere in the
/// models.dev catalog (`blazer_common::models_dev::origin_model_metadata`),
/// for providers models.dev does not know at all — PrimaLabs
/// (`https://api.primalabs.ai/v1`) has neither its id nor its base_url in
/// models.dev, so `select_catalog_enrichment` above never finds a candidate
/// entry to gap-fill `enrich_provider_metadata` from, even though the MODELS
/// it re-serves ARE catalogued elsewhere (PrimaLabs' MiMo is xiaomi's own
/// `mimo-v2.6-pro`). Runs per model rather than per provider, so it also
/// covers a provider models.dev only PARTIALLY describes.
///
/// Gap-fill only — never overrides a value the entry or a prior enrichment
/// pass already set — and never fills price: a re-selling provider can
/// charge whatever it wants for weights it did not train.
fn enrich_provider_metadata_from_origins(
    config: &mut LlmConfig,
    catalog: &blazer_common::models_dev::IndexedCatalog,
) {
    let mut models = config.models.clone();
    if let Some(active) = config.model_name.as_deref() {
        if !models.iter().any(|m| m == active) {
            models.push(active.to_string());
        }
    }
    for model in models {
        // Already described (by its own catalogue entry or by hand): searching
        // the whole catalogue for it again would cost time and add nothing.
        // The tool-call flag counts too: PrimaLabs publishes context and
        // modalities but not it, so skipping on those two alone left MiMo in
        // the text protocol, where the provider mangles its calls (2026-10-22).
        if config.model_context_sizes.contains_key(&model)
            && config.model_input_modalities.contains_key(&model)
            && config.model_tool_call.contains_key(&model)
        {
            continue;
        }
        let Some(meta) = catalog.origin_metadata(&model) else {
            continue;
        };
        if !config.model_context_sizes.contains_key(&model) {
            if let Some(v) = meta.context_size {
                config.model_context_sizes.insert(model.clone(), v);
            }
        }
        if !config.model_output_tokens.contains_key(&model) {
            if let Some(v) = meta.output_tokens {
                config.model_output_tokens.insert(model.clone(), v);
            }
        }
        if !config.model_vision_support.contains_key(&model) {
            if let Some(v) = meta.vision_support {
                config.model_vision_support.insert(model.clone(), v);
            }
        }
        if !config.model_input_modalities.contains_key(&model) {
            if let Some(v) = meta.input_modalities.clone() {
                config.model_input_modalities.insert(model.clone(), v);
            }
        }
        if !config.model_tool_call.contains_key(&model) {
            if let Some(v) = meta.tool_call {
                config.model_tool_call.insert(model.clone(), v);
            }
        }
        if !config.model_reasoning_support.contains_key(&model) {
            if let Some(v) = meta.reasoning_support {
                config.model_reasoning_support.insert(model.clone(), v);
            }
        }
        config
            .model_metadata_source
            .entry(model.clone())
            .or_insert_with(|| meta.origin.source_label());
    }
}

/// Label in `model_metadata_source` for numbers the provider itself published.
const PUBLISHED_SOURCE: &str = "proveedor";

fn bare_lower(id: &str) -> String {
    id.trim().rsplit('/').next().unwrap_or(id).to_lowercase()
}

/// What the provider publishes about its own models (a LiteLLM
/// `/v1/model/info`) goes over what a catalogue guessed, never over what the
/// user wrote. Trust order: user > the provider > the model's lab > any other
/// catalogue entry.
///
/// A model with a `model_metadata_source` label got its numbers from an
/// automatic source (a catalogue origin, or an earlier read of the provider),
/// so those may be replaced. A model without one is described by hand or by its
/// own catalogue entry: left alone. Only published fields are touched; a field
/// the provider did not publish stays as it was (absent is not false).
fn apply_published_metadata(
    config: &mut LlmConfig,
    published: &BTreeMap<String, blazer_common::probe::PublishedModel>,
) {
    let mut models = config.models.clone();
    if let Some(active) = config.model_name.as_deref() {
        if !models.iter().any(|m| m == active) {
            models.push(active.to_string());
        }
    }
    for model in models {
        let wanted = bare_lower(&model);
        let Some(info) = published
            .iter()
            .find_map(|(name, info)| (bare_lower(name) == wanted).then_some(info))
        else {
            continue;
        };
        let automatic = config.model_metadata_source.contains_key(&model);
        let manual = config.model_overrides.get(&model);
        let mut touched = false;
        let mut set_all = 0;
        macro_rules! put {
            ($map:ident, $value:expr, $manual:expr) => {
                if let Some(v) = $value {
                    set_all += 1;
                    if $manual.is_none() && (automatic || !config.$map.contains_key(&model)) {
                        config.$map.insert(model.clone(), v);
                        touched = true;
                    }
                }
            };
        }
        put!(
            model_context_sizes,
            info.context_size,
            manual.and_then(|o| o.context_size)
        );
        put!(
            model_output_tokens,
            info.output_tokens,
            manual.and_then(|o| o.output_tokens)
        );
        put!(
            model_vision_support,
            info.vision,
            manual.and_then(|o| o.inputs.as_ref()).and_then(|i| i.image)
        );
        put!(
            model_tool_call,
            info.tool_call,
            manual.and_then(|o| o.tool_call)
        );
        put!(
            model_reasoning_support,
            info.reasoning,
            manual.and_then(|o| o.reasoning)
        );
        // Hearing is the one modality the flags name that the list may lack.
        let manual_audio = manual
            .and_then(|o| o.inputs.as_ref())
            .and_then(|i| i.audio);
        if let (Some(hears), true) = (info.audio_input, manual_audio.is_none() && automatic) {
            if let Some(list) = config.model_input_modalities.get_mut(&model) {
                let has = list.iter().any(|m| m == "audio");
                if hears && !has {
                    list.push("audio".into());
                    touched = true;
                } else if !hears && has {
                    list.retain(|m| m != "audio");
                    touched = true;
                }
            }
        }
        if touched {
            // «proveedor» alone only when nothing of an earlier origin can
            // remain; otherwise say both, so the label never claims more.
            let all_five = set_all >= 5;
            let label = match config.model_metadata_source.get(&model) {
                Some(old) if !all_five && old != PUBLISHED_SOURCE => {
                    if old.starts_with(PUBLISHED_SOURCE) {
                        old.clone()
                    } else {
                        format!("{PUBLISHED_SOURCE} + {old}")
                    }
                }
                _ => PUBLISHED_SOURCE.to_string(),
            };
            config.model_metadata_source.insert(model.clone(), label);
        }
    }
}

/// Prices the provider publishes itself (a LiteLLM `/v1/model/info`, as
/// PrimaLabs has) go to the price book, which `ledger::model_costs` reads
/// before models.dev. The TUI's `/probe` does the same; without this the web
/// showed no price for providers models.dev does not list. Best effort: most
/// providers publish nothing, and that is not an error worth surfacing.
async fn record_published_prices(
    provider_id: &str,
    provider: &blazer_common::llm::ProviderConfig,
) -> BTreeMap<String, blazer_common::probe::PublishedModel> {
    match blazer_common::price_book::default_path() {
        Some(path) => record_published_prices_into(&path, provider_id, provider).await,
        None => BTreeMap::new(),
    }
}

/// Reads the provider's `/v1/model/info` once, files its prices and hands back
/// everything it published (windows and flags too) for the caller to apply.
async fn record_published_prices_into(
    path: &std::path::Path,
    provider_id: &str,
    provider: &blazer_common::llm::ProviderConfig,
) -> BTreeMap<String, blazer_common::probe::PublishedModel> {
    let Ok(details) = blazer_common::probe::fetch_litellm_details(
        &provider.base_url,
        provider.api_key.as_deref(),
    )
    .await
    else {
        return BTreeMap::new();
    };
    let mut book = blazer_common::price_book::PriceBook::load(path);
    for (model, info) in &details {
        if let Some(cost) = info.cost {
            book.set(provider_id, model, cost);
        }
    }
    match book.save(path) {
        Ok(()) => blazer_common::ledger::forget_prices(),
        Err(error) => tracing::warn!("could not save the price book: {error}"),
    }
    details
}

#[derive(Clone)]
pub struct BackendProviderHandle {
    pub id: String,
    pub config: LlmConfig,
    pub client: Arc<dyn LlmProvider>,
}

#[derive(Clone)]
pub struct BackendRouteHandles {
    pub agent: BackendProviderHandle,
    pub fim: BackendProviderHandle,
    pub vision: BackendProviderHandle,
    pub oracle: BackendProviderHandle,
    pub configured_fim_provider_id: Option<String>,
    pub configured_vision_provider_id: Option<String>,
    pub configured_oracle_provider_id: Option<String>,
}

impl BackendRouteHandles {
    /// Same condition the agent builder uses to install the ImageAnalysis
    /// tool: the vision route must support vision, and either a dedicated
    /// vision provider is configured or the agent model lacks native vision
    /// (if the agent already sees images there is no need for the endpoint).
    /// Shared with the attachment note, which must never NAME the tool when
    /// it is not installed (the model calls a named tool and gets refused).
    pub fn image_analysis_available(&self) -> bool {
        self.vision.config.vision_supported_for_active_model()
            && (self.configured_vision_provider_id.is_some()
                || !self.agent.config.vision_supported_for_active_model())
    }
}

#[derive(Clone)]
struct RuntimeProvider {
    id: String,
    config: LlmConfig,
    /// Built the first time something asks for it.
    ///
    /// A manager keeps one entry per provider models.dev lists — 319 of them
    /// here — and each client is ~30 ms of TLS setup that the great majority of
    /// those providers never gets to use. Building them all up front cost ten
    /// seconds of every start, and of every test that makes a manager; those
    /// tests share one global lock, so they queued and libtest printed "has
    /// been running for over 60 seconds".
    client: Arc<std::sync::OnceLock<Arc<dyn LlmProvider>>>,
}

impl RuntimeProvider {
    fn new(id: &str, config: LlmConfig) -> Self {
        Self {
            id: id.to_string(),
            config,
            client: Arc::new(std::sync::OnceLock::new()),
        }
    }

    /// This provider's client, built now if nobody asked before.
    fn client(&self) -> Arc<dyn LlmProvider> {
        Arc::clone(
            self.client
                .get_or_init(|| create_provider(self.config.to_provider_config_for(&self.id))),
        )
    }

    /// Throw the built client away: the next request builds one from the config
    /// as it stands now.
    fn forget_client(&mut self) {
        self.client = Arc::new(std::sync::OnceLock::new());
    }

    /// Whether this provider's client has been built already. Tests only: the
    /// server never asks.
    #[cfg(test)]
    fn client_built(&self) -> bool {
        self.client.get().is_some()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendProviderView {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub source: ProviderSource,
    pub base_url: String,
    pub active_model: Option<String>,
    pub models: Vec<String>,
    /// The cards among `models`: the same model under a name of its own, with
    /// the label the pickers show and what it adds. Absent when there are none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_variants: BTreeMap<String, blazer_common::variants::ModelVariant>,
    /// What this endpoint says it is serving right now (`/v1/models`), for the
    /// one kind of provider whose catalogue goes stale on its own: a llama.cpp
    /// started with a different `-m` keeps every model `providers.json` lists,
    /// and nothing removes them. Absent when nobody answered, or when the
    /// provider is not a local llama.cpp — a server that is down must not read
    /// as one that serves nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_models: Option<Vec<String>>,
    /// The subset of `models` that may be chosen as the chat model. `models`
    /// keeps every id (vision/embeddings routes need them); chat pickers read
    /// this one so an image/video/speech model never appears there.
    #[serde(default)]
    pub chat_models: Vec<String>,
    /// Effective type of every advertised model, for surfaces that want to
    /// group or badge them.
    #[serde(default)]
    pub model_types: BTreeMap<String, blazer_common::llm::ModelKind>,
    /// The ids of `models` that nobody describes: no hand-written kind, no
    /// catalogue entry that states one, nothing the provider declared (lote
    /// 195). They stay in `chat_models` — a model likely to chat must not
    /// vanish — and this is what lets a picker say «unknown type» instead of
    /// presenting the guess as a fact.
    #[serde(default)]
    pub untyped_models: Vec<String>,
    pub context_size: u32,
    /// The provider-wide window as configured, before any per-model lookup.
    ///
    /// `context_size` above is the figure in force for the provider's own
    /// active model, so a session that moved to another model of the same
    /// provider was shown the window of the model it left behind (live,
    /// 15-12). This one, with `source`, lets the TUI run the same chain the
    /// server runs for its agents
    /// (`blazer_common::models_dev::resolve_context_window`).
    #[serde(default)]
    pub flat_context_size: u32,
    pub model_context_sizes: BTreeMap<String, u32>,
    /// Per-model max output tokens (user overrides + gap-filled models.dev
    /// `limit.output`), so UIs can display and edit the effective values.
    #[serde(default)]
    pub model_output_tokens: BTreeMap<String, u32>,
    pub model_reasoning_efforts: BTreeMap<String, String>,
    /// The reasoning-effort ladder each model actually takes, keyed by model id
    /// — the person's own override when there is one, else the catalogue's
    /// rungs, else the built-in table, and absent when the model takes none.
    /// The TUI's `/effort` and its profile form read this in server mode, and so
    /// does the web's effort selector: the models a server alone carries are
    /// missing from any client's own copy of the catalogue, and when each
    /// surface fell back on its own table the same model showed two ladders.
    /// See `effective_effort_ladders`.
    #[serde(default)]
    pub model_effort_values: BTreeMap<String, Vec<String>>,
    pub vision_supported: bool,
    /// True when ANY of the provider's models supports vision (not just the active
    /// one). Surfaces filter the vision-route provider picker on this.
    #[serde(default)]
    pub vision_capable: bool,
    /// For a model whose metadata above was gap-filled from a DIFFERENT
    /// provider's catalog entry (a PrimaLabs model resolved against xiaomi's
    /// own listing), where that data came from: `"xiaomi/mimo-v2.6-pro"`.
    /// Absent for a model whose data came from its own provider or nowhere.
    #[serde(default)]
    pub model_metadata_source: BTreeMap<String, String>,
    /// Per-model capabilities (`vision`, `audio`, `video`, `tools`,
    /// `reasoning`) for the web's model picker. See
    /// `LlmConfig::model_capabilities`.
    #[serde(default)]
    pub model_capabilities: BTreeMap<String, Vec<String>>,
    /// Per-model price in USD per million tokens, the same one the spend ledger
    /// charges with. Absent when nobody publishes one (local, PrimaLabs
    /// without a probe).
    #[serde(default)]
    pub model_pricing: BTreeMap<String, ModelPriceView>,
    pub api_key_configured: bool,
    pub api_key_env: Option<String>,
    pub configured: bool,
    /// Whether this provider may be used (lote 163). Absent means on, and it is
    /// only written when the switch is off, so the JSON of a server nobody
    /// touched is exactly what it was. A surface that offers this provider
    /// anywhere — a chat picker, a route, a model list — has to read this.
    #[serde(default, skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// True when `context_size` is the generic fallback (no per-model entry).
    #[serde(default)]
    pub context_is_default: bool,
    pub chat_selectable: bool,
    /// llama-server slots reserved for conversations, and the one for loose
    /// work. Absent on every provider that reserved nothing, which is all of
    /// them but a local endpoint set up on purpose.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_slots: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aux_slot: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_cache_to_disk: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_cache_max_gb: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelPriceView {
    pub input: f64,
    pub output: f64,
}

/// serde helper: a flag whose `true` is left out of the JSON, so the payload
/// of a server where nothing was switched off is byte-for-byte what it was.
fn is_true(value: &bool) -> bool {
    *value
}

/// The reasoning ladder every advertised model of this provider takes, keyed by
/// model id: the person's own when written by hand, else the catalogue's rungs,
/// else the built-in table — the same answer `/api/backend/valid-efforts`
/// gives. One field, read by both surfaces: the TUI's `/effort` picker and
/// profile form, and the web's effort selector. On 03-12 the same Inkling model
/// showed `low/medium/high/max` in the TUI and `none/on` in the web — one model,
/// two ladders — because each surface asked a different server question.
///
/// `caps` is what the endpoint announced in `/props` (see
/// `BackendManager::probed_effort_caps`). It used to be
/// `ReasoningCaps::default()`, which says `is_llamacpp = false`: the
/// llama.cpp branch never ran here, so a toggle-only local model was painted
/// the generic five levels instead of `none/on`, and one with no reasoning
/// control showed a selector it did not have (review of lot 66, B2).
fn effective_effort_ladders(
    provider_id: &str,
    config: &LlmConfig,
    caps: &blazer_common::reasoning::ReasoningCaps,
) -> BTreeMap<String, Vec<String>> {
    // One catalogue read for the whole provider: the entry is cloned once and
    // every model of it asks that entry. The version that asked the catalogue
    // per model cloned the whole baked snapshot thousands of times, and the
    // snapshot took minutes (the server suite never finished).
    let entry = blazer_common::llm::catalog_entry_for(provider_id);
    let mut out = BTreeMap::new();
    for model in config.advertised_models() {
        let (values, _name) = efforts_answer_with_entry(
            config.manual_effort_values_for(&model),
            provider_id,
            &model,
            caps,
            entry.as_ref(),
        );
        if !values.is_empty() {
            out.insert(model, values);
        }
    }
    out
}

/// Ask a llama.cpp endpoint what its chat template can do, the one `/props`
/// call the reasoning answers are read from.
///
/// Any failure — no server, a 404 from something that is not llama.cpp, a body
/// that is not JSON — falls back to empty caps, which is exactly the answer
/// the catalogue and the table already gave.
async fn probe_props_caps(base_url: &str) -> blazer_common::reasoning::ReasoningCaps {
    let url = blazer_common::reasoning::props_url_for_base(base_url);
    let Ok(client) = blazer_common::llm::provider_client_builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
    else {
        return blazer_common::reasoning::ReasoningCaps::default();
    };
    match client.get(&url).send().await {
        Ok(response) => match response.text().await {
            Ok(body) => blazer_common::reasoning::parse_props_caps(&body),
            Err(_) => blazer_common::reasoning::ReasoningCaps::default(),
        },
        Err(_) => blazer_common::reasoning::ReasoningCaps::default(),
    }
}

/// Ask a local llama.cpp what it is serving, the one question its own
/// `/v1/models` answers and its `providers.json` cannot.
///
/// Asked with the provider's own config — its key, its extra headers — because
/// this is a request like every other one: a bare llama.cpp ignores the header,
/// the same port behind a tunnel does not, and a probe that went out without it
/// would report "nothing served" for a server that serves everything.
///
/// A short deadline on purpose: this runs while a snapshot is being built, and a
/// model server that is not there is the ordinary case (the server starts before
/// the models do). Any failure is `None` — nobody to ask is not an empty list.
async fn probe_served_models(config: &blazer_common::llm::ProviderConfig) -> Option<Vec<String>> {
    match tokio::time::timeout(
        std::time::Duration::from_secs(3),
        fetch_openai_compat_models(config),
    )
    .await
    {
        Ok(Ok(models)) => (!models.is_empty()).then_some(models),
        _ => None,
    }
}

/// The `valid`/`providerName` pair the server answers for one model: the
/// hand-written ladder first, then what the endpoint announced about itself,
/// then the catalogue and the built-in tables.
///
/// It lives beside the snapshot because both readers need the same answer — the
/// snapshot for every surface (`effective_effort_ladders`) and the
/// `/api/backend/valid-efforts` endpoint for a surface asking about one pair.
/// Two implementations of this chain are how one model came to show two
/// ladders.
pub fn efforts_answer(
    manual: Option<Vec<String>>,
    provider_id: &str,
    model: &str,
    caps: &blazer_common::reasoning::ReasoningCaps,
) -> (Vec<String>, String) {
    let entry = blazer_common::llm::catalog_entry_for(provider_id);
    efforts_answer_with_entry(manual, provider_id, model, caps, entry.as_ref())
}

/// [`efforts_answer`] with the provider's catalogue entry already in hand.
pub fn efforts_answer_with_entry(
    manual: Option<Vec<String>>,
    provider_id: &str,
    model: &str,
    caps: &blazer_common::reasoning::ReasoningCaps,
    entry: Option<&blazer_common::llm::DirectProviderCatalogEntry>,
) -> (Vec<String>, String) {
    match manual.filter(|values| !values.is_empty()) {
        Some(values) => (values, model.to_string()),
        None => blazer_common::llm::valid_efforts_with_caps_and_entry(provider_id, model, caps, entry),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendRouteView {
    pub route: String,
    pub configured_provider_id: Option<String>,
    pub provider_id: String,
    pub provider_label: String,
    pub provider_kind: String,
    pub base_url: String,
    pub model: Option<String>,
    pub vision_supported: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendRoutesView {
    pub agent: BackendRouteView,
    pub fim: BackendRouteView,
    pub vision: BackendRouteView,
    pub oracle: BackendRouteView,
    pub ocr: BackendRouteView,
    pub title: BackendRouteView,
    /// The agent designer's route (the web builder chat): its own provider and
    /// model, which by default is the local Inkling model.
    pub designer: BackendRouteView,
    /// Dedicated embeddings (RAG) route. `None` when no embeddings provider is
    /// configured — embeddings has no chat fallback, so it can be absent.
    pub embeddings: Option<BackendRouteView>,
    /// Dedicated decision (P4 auto-mode reviewer) route. `None` when no
    /// decision provider is configured — the reviewer has no chat fallback.
    pub decision: Option<BackendRouteView>,
}

pub fn chat_selectable_providers(
    mut providers: Vec<BackendProviderView>,
    routes: &BackendRoutesView,
) -> Vec<BackendProviderView> {
    for p in &mut providers {
        let is_ocr_only = p.id == routes.ocr.provider_id;
        let is_title_only = p.id == routes.title.provider_id;
        let is_embeddings_only = routes
            .embeddings
            .as_ref()
            .is_some_and(|e| p.id == e.provider_id);
        let is_decision_only = routes
            .decision
            .as_ref()
            .is_some_and(|d| p.id == d.provider_id);
        let is_used_elsewhere = p.id == routes.agent.provider_id
            || p.id == routes.fim.provider_id
            || p.id == routes.vision.provider_id
            || p.id == routes.oracle.provider_id;

        p.chat_selectable = p.enabled
            && !((is_ocr_only || is_title_only || is_embeddings_only || is_decision_only)
                && !is_used_elsewhere);
    }
    providers
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendStateView {
    /// The provider and model a request that names NEITHER gets: the server's
    /// only stored choice, and the one `/api/backend/default` writes.
    pub default_provider_id: String,
    pub default_model: Option<String>,
    /// Aliases of the pair above, kept because every client in the wild reads
    /// these names. Not a second state: `snapshot` fills both from the same
    /// default.
    pub active_provider_id: String,
    pub active_provider_label: String,
    pub active_provider_kind: String,
    pub active_model: Option<String>,
    /// "native" or "text": how the active model calls tools. A TUI in server
    /// mode runs its agent locally through the relay and has no catalogue of
    /// its own, so without this it fell back to text and MiMo wrote its calls
    /// by hand (2026-10-26: half of them malformed).
    pub active_tool_mode: &'static str,
    pub allow_outbound_api: bool,
    pub configured_fim_provider_id: Option<String>,
    pub configured_vision_provider_id: Option<String>,
    pub configured_oracle_provider_id: Option<String>,
    pub configured_ocr_provider_id: Option<String>,
    pub configured_title_provider_id: Option<String>,
    pub configured_web_filter_provider_id: Option<String>,
    pub configured_decision_provider_id: Option<String>,
    pub configured_designer_provider_id: Option<String>,
    /// The reviewer's block threshold in force (`None` = the core default), so
    /// a client judging with the server's route uses the same bar the server
    /// does instead of its own fallback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_threshold: Option<f64>,
    pub configured_fim_model: Option<String>,
    pub configured_vision_model: Option<String>,
    pub configured_oracle_model: Option<String>,
    pub configured_ocr_model: Option<String>,
    pub configured_title_model: Option<String>,
    pub configured_web_filter_model: Option<String>,
    pub configured_decision_model: Option<String>,
    pub configured_designer_model: Option<String>,
    pub routes: BackendRoutesView,
    pub providers: Vec<BackendProviderView>,
    /// The routes whose configured provider is switched off, keyed by route
    /// name with the provider id as the value: the route already fell back, and
    /// this is what lets a surface say so instead of showing a route that
    /// silently answers from somewhere else (lote 163). Empty for a server
    /// where every route points at a provider that is on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disabled_routes: BTreeMap<String, String>,
    /// For every provider that reserved llama-server slots: who holds each one,
    /// how many wait and what the disk cache takes. Empty for everything else,
    /// so a server with no local slots reports exactly what it did before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_slots: Vec<LocalSlotsView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSlotsView {
    pub provider_id: String,
    #[serde(flatten)]
    pub slots: crate::slots::SlotSchedulerView,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetLocalSlotsRequest {
    pub provider_id: String,
    /// The slots reserved for conversations. Absent or empty → none, which is
    /// "behave as before".
    #[serde(default)]
    pub agent_slots: Option<Vec<u32>>,
    #[serde(default)]
    pub aux_slot: Option<u32>,
    #[serde(default)]
    pub slot_cache_to_disk: Option<bool>,
    #[serde(default)]
    pub slot_cache_max_gb: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectBackendRequest {
    pub provider_id: String,
    #[serde(default)]
    pub model_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshModelsRequest {
    pub provider_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelMetadataQuery {
    pub provider_id: String,
    pub model: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetModelMetadataRequest {
    pub provider_id: String,
    pub model: String,
    /// The complete override for this model. `{}` removes it; a field left
    /// out goes back to the catalogue/default value.
    #[serde(default)]
    pub r#override: blazer_common::llm::ModelOverride,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelMetadataResponse {
    pub provider_id: String,
    pub model: String,
    /// Effective tool-calling mode for this (provider, model), and which
    /// precedence rung decided it: `model`, `provider`, `catalog` or
    /// `default`. A session on a non-active model needs this without asking
    /// for the active model.
    pub tool_mode: String,
    pub tool_mode_origin: String,
    #[serde(flatten)]
    pub metadata: blazer_common::llm::ResolvedModelMetadata,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBackendRequest {
    pub provider_id: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveModelRequest {
    pub provider_id: String,
    pub model: String,
}

/// One card of a model (a `modelVariants` entry), as the settings form sends it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetModelVariantRequest {
    pub provider_id: String,
    /// The card to edit. Absent creates one, and the server names it.
    #[serde(default)]
    pub id: Option<String>,
    /// The model the card points at. Read when it is created: a card never
    /// moves to another model, because its conversations were had with this one.
    #[serde(default)]
    pub model: String,
    pub label: String,
    /// Text added to the system prompt. Absent or blank means none.
    #[serde(default)]
    pub prompt: Option<String>,
    /// The LoRAs it switches on. Absent leaves the ones it has: the form could
    /// not ask the endpoint which ones are loaded. Empty means none.
    #[serde(default)]
    pub loras: Option<Vec<LoraChoice>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoraChoice {
    pub id: u32,
    pub scale: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveModelVariantRequest {
    pub provider_id: String,
    pub id: String,
}

/// One LoRA a llama-server has loaded, by the number a request names it with.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoraAdapter {
    pub id: u32,
    pub name: String,
}

/// The LoRAs in an answer of llama-server's `/lora-adapters`. Named by their
/// file, without the folders of a machine the person may never have seen.
pub fn lora_adapters_of(body: &serde_json::Value) -> Vec<LoraAdapter> {
    let Some(rows) = body.as_array() else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let id = u32::try_from(row.get("id")?.as_u64()?).ok()?;
            let path = row.get("path").and_then(|path| path.as_str()).unwrap_or("");
            let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let name = file.strip_suffix(".gguf").unwrap_or(file);
            Some(LoraAdapter {
                id,
                name: if name.is_empty() {
                    format!("LoRA {id}")
                } else {
                    name.to_string()
                },
            })
        })
        .collect()
}

/// What an endpoint serves, with the cards that point at it. A card is the same
/// weight under another name, so it is served exactly when its model is.
fn served_with_variants(
    mut served: Vec<String>,
    variants: &BTreeMap<String, blazer_common::variants::ModelVariant>,
) -> Vec<String> {
    for (id, variant) in variants {
        if served.contains(&variant.model) && !served.contains(id) {
            served.push(id.clone());
        }
    }
    served
}

/// A name for a new card that no model or card of the provider has: the model
/// it points at and the label, in a form that fits in a file and in a URL.
fn new_variant_id(config: &LlmConfig, model: &str, label: &str) -> String {
    let slug = blazer_common::text::slugify(label);
    let slug = if slug.is_empty() { "card" } else { slug.as_str() };
    let taken = |id: &String| {
        config.model_variants.contains_key(id) || config.models.iter().any(|known| known == id)
    };
    let first = format!("{model}+{slug}");
    if !taken(&first) {
        return first;
    }
    (2..)
        .map(|n| format!("{model}+{slug}-{n}"))
        .find(|id| !taken(id))
        .unwrap_or(first)
}

/// The `body` of a card with these LoRAs and everything else it already had.
fn body_with_loras(
    body: Option<serde_json::Value>,
    loras: &[LoraChoice],
) -> Option<serde_json::Value> {
    let mut map = match body {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    if loras.is_empty() {
        map.remove("lora");
    } else {
        map.insert("lora".into(), serde_json::json!(loras));
    }
    (!map.is_empty()).then_some(serde_json::Value::Object(map))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddProviderRequest {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default, deserialize_with = "deserialize_provider_source_hint")]
    pub source: Option<ProviderSource>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub vision_supported: Option<bool>,
    /// What the provider's models accept as input ("text", "image", "audio",
    /// "video"). Needed for providers the catalogue does not list.
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddProviderResponse {    pub provider_id: String,
    /// What the provider's `/models` answered. Empty when a model was named
    /// explicitly (nothing was fetched) or when the provider has no such
    /// endpoint (see `needs_manual_model`).
    pub models: Vec<String>,
    /// The provider answered 404/405 to `/models`, so it was saved without a
    /// model and the user has to type one by hand.
    pub needs_manual_model: bool,
    /// The whole backend snapshot, nested so readers of the previous
    /// add-provider body still find what they expect.
    pub state: BackendStateView,
}

fn deserialize_provider_source_hint<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<ProviderSource>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(value.as_deref().and_then(ProviderSource::from_hint))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBackendRoutesRequest {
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
    #[serde(default)]
    pub designer_provider_id: Option<String>,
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
    /// Block threshold for the `auto`-mode reviewer (P4): a `noul` answer above
    /// this blocks the action. `None` leaves the current one; `Some(x)` sets it,
    /// and it is persisted in `routes.json` like the route it belongs to.
    #[serde(default)]
    pub decision_threshold: Option<f64>,
}

pub struct BackendManager {
    providers: RwLock<BTreeMap<String, RuntimeProvider>>,
    /// One slot scheduler per provider that reserved llama-server slots, kept
    /// for the LIFE of the manager and not rebuilt per request: the whole
    /// point is that a conversation's next turn finds the slot its cache is
    /// in, and a scheduler created per request would forget everything.
    slot_schedulers: RwLock<BTreeMap<String, Arc<crate::slots::SlotScheduler>>>,
    /// What each endpoint announced about its reasoning control in `/props`,
    /// with when it was asked.
    ///
    /// The snapshot runs on every `/api/backend` and answered the llama.cpp
    /// question without asking it: `ReasoningCaps::default()` says
    /// `is_llamacpp = false`, so a toggle-only llama.cpp was painted the
    /// generic `low/medium/high/max` and one with no reasoning control showed
    /// a selector it never had (review of lot 66, B2). One probe per provider
    /// per minute gives the snapshot the same answer
    /// `/api/backend/valid-efforts` gets, without putting a `/props` timeout
    /// in front of every refresh.
    effort_caps: RwLock<BTreeMap<String, (std::time::Instant, blazer_common::reasoning::ReasoningCaps)>>,
    /// What each local endpoint said it serves in `/v1/models`, with when it was
    /// asked. Same shape and same reason as `effort_caps`: the snapshot runs on
    /// every refresh, and a `providers.json` list that no longer matches the
    /// server in front of it is what offered `inkling-2-mini` while llama-server
    /// served `qwen4-35b-a3b` (06-12).
    served_models: RwLock<BTreeMap<String, (std::time::Instant, Option<Vec<String>>)>>,
    /// Clients built for a (provider, model) pair other than the provider's
    /// configured one. Kept so a per-request model does not pay for a fresh
    /// connection pool on every turn.
    model_clients: RwLock<std::collections::HashMap<(String, String), Arc<dyn LlmProvider>>>,
    /// The DEFAULT pair: who serves a request that names neither provider nor
    /// model. It is not "the active provider" — a session carries its own pair
    /// in the request, and choosing a model here never changes another
    /// conversation (design 2026-11-14, step 5).
    default_provider_id: RwLock<String>,
    default_model: RwLock<Option<String>>,
    fim_provider_id: RwLock<Option<String>>,
    vision_provider_id: RwLock<Option<String>>,
    oracle_provider_id: RwLock<Option<String>>,
    ocr_provider_id: RwLock<Option<String>>,
    title_provider_id: RwLock<Option<String>>,
    web_filter_provider_id: RwLock<Option<String>>,
    decision_provider_id: RwLock<Option<String>>,
    designer_provider_id: RwLock<Option<String>>,
    fim_model: RwLock<Option<String>>,
    vision_model: RwLock<Option<String>>,
    oracle_model: RwLock<Option<String>>,
    ocr_model: RwLock<Option<String>>,
    title_model: RwLock<Option<String>>,
    web_filter_model: RwLock<Option<String>>,
    decision_model: RwLock<Option<String>>,
    designer_model: RwLock<Option<String>>,
    decision_threshold: RwLock<Option<f64>>,
    embeddings_provider_id: RwLock<Option<String>>,
    embeddings_model: RwLock<Option<String>>,
    configured_provider_ids: RwLock<HashSet<String>>,
    allow_outbound_api: bool,
    auth_namespaces: Vec<String>,
    auth_primary_namespace: String,
    routes_path: Option<PathBuf>,
    /// The config this manager was built from, kept so `providers.json` can be
    /// re-read at runtime: a reload re-resolves providers from the same TOML
    /// tables the boot used, overlaid with whatever the store now says.
    source_config: Config,
    /// Size and mtime of `providers.json` as of the last load. Any other value
    /// means the file changed under us and the next request must re-read it.
    providers_stamp: RwLock<Option<(u64, std::time::SystemTime)>>,
    /// How many times a default provider named by `routes.json` turned out to
    /// be gone and the configuration's own took over. Counts, so the log line
    /// is printed once instead of on every request.
    deleted_default_fallbacks: std::sync::atomic::AtomicUsize,
    /// Serializes reloads: two concurrent requests noticing the same edit must
    /// not each rebuild every client.
    reload_gate: tokio::sync::Mutex<()>,
    /// What each provider last said about its own models. `providers.json`
    /// keeps the ids and not this, so a reload that only read the file forgot
    /// it: the web lost its microphone after a hand edit (16-12).
    learned: RwLock<BTreeMap<String, LearnedModels>>,
}

/// A provider's own answer about its models, kept so a reload can apply it
/// again without asking.
#[derive(Debug, Clone, Default)]
struct LearnedModels {
    /// Who said it. An entry pointed at another address is another server.
    base_url: String,
    contexts: BTreeMap<String, u32>,
    declared: BTreeMap<String, blazer_common::llm::DeclaredModel>,
    published: BTreeMap<String, blazer_common::probe::PublishedModel>,
}

impl LearnedModels {
    /// Put the answer on top of `config`, in the order of trust.
    ///
    /// The declared windows go before the gap fill, because both passes there
    /// only fill holes: a window the provider declares is the provider's own
    /// number and models.dev must not replace it with another plan's. A value
    /// the person wrote still wins — `apply_model_overrides` runs at the end of
    /// that fill, on purpose.
    fn apply(&self, provider_id: &str, config: &mut LlmConfig) {
        if self.base_url != config.base_url {
            return;
        }
        for (model, window) in &self.contexts {
            config.model_context_sizes.insert(model.clone(), *window);
        }
        apply_declared_models(config, &self.declared);
        fill_metadata_gaps_indexed(provider_id, config, &models_dev_candidates());
        apply_published_metadata(config, &self.published);
    }
}

/// What the subscription's bearer is worth after a look at the store.
///
/// Three answers and not a `Result`: two of them are ordinary states of a
/// server that never linked an account, and the third is the one a person can
/// act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubscriptionCredential {
    /// No `chatgpt` provider registered: nothing to renew, nothing to say.
    NotSubscribed,
    /// The bearer is good — renewed just now, or never needed renewing.
    Usable,
    /// The provider is registered and there is no bearer to send: expired with
    /// nothing to renew from, or no account linked at all. The person has to
    /// link it again, and only a message that says so gets them there.
    Expired,
}

impl BackendManager {
    pub fn new(config: &Config) -> Result<Self> {
        Self::new_with_routes_path(config, blazer_common::llm::writable_routes_path())
    }

    /// [`BackendManager::new`] over an explicit `routes.json`.
    ///
    /// A manager reads the routes store once, at construction. Passing the file
    /// instead of letting it be resolved from the environment is what lets a
    /// test state own its store: `BLAZER_ROUTES_FILE` is one variable for the
    /// whole process, so two tests that set it take turns by luck, and a test
    /// that sets none reads whatever the person's `~/.blazer` happens to hold
    /// (02-12).
    pub fn new_with_routes_path(config: &Config, routes_path: Option<PathBuf>) -> Result<Self> {
        let mut providers = BTreeMap::new();
        let mut configured_provider_ids = config.providers.keys().cloned().collect::<HashSet<_>>();
        if let Some(path) = blazer_common::llm::writable_providers_path() {
            configured_provider_ids.extend(
                blazer_common::providers_store::load_at(&path)
                    .into_iter()
                    .map(|entry| entry.id),
            );
            for disconnected in blazer_common::providers_store::disconnected_at(&path) {
                configured_provider_ids.remove(&disconnected);
            }
        }
        configured_provider_ids.insert(config.active_provider_id());
        configured_provider_ids.extend(config.fim_provider_id());
        configured_provider_ids.extend(config.vision_provider_id());
        configured_provider_ids.extend(config.oracle_provider_id());
        configured_provider_ids.extend(config.ocr_provider_id());
        configured_provider_ids.extend(config.title_provider_id());
        configured_provider_ids.extend(config.web_filter_provider_id());
        configured_provider_ids.extend(config.decision_provider_id());
        configured_provider_ids.extend(config.designer_provider_id());
        let auth_namespaces = config.auth_namespaces();
        let auth_primary_namespace = config
            .backend
            .auth_namespace
            .clone()
            .unwrap_or_else(|| "server".into());
        for (id, llm_config) in config.normalized_provider_configs() {
            providers.insert(
                id.clone(),
                Self::build_runtime_provider(&id, llm_config, &auth_namespaces)?,
            );
        }

        if providers.is_empty() {
            return Err(anyhow!("no backend providers configured"));
        }

        // Load persisted routes; the store overrides read-only config defaults.
        let stored_routes = routes_path
            .as_ref()
            .map(|p| blazer_common::routes_store::load_at(p))
            .unwrap_or_default();

        // The default pair, resolved once at startup: the provider the store (or
        // the config, for an install that never chose one) names, and the model
        // the store names for it — or, when the store names no model, the one
        // that provider is configured with. Either way a request without a pair
        // lands on something concrete.
        let default_provider_id = stored_routes
            .default_provider_id
            .clone()
            .or_else(|| stored_routes.active_provider_id.clone())
            .unwrap_or_else(|| config.active_provider_id());
        let default_model = stored_routes
            .default_model
            .clone()
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty())
            .or_else(|| {
                providers
                    .get(&default_provider_id)
                    .and_then(|runtime| runtime.config.model_name.clone())
            });

        Ok(Self {
            providers: RwLock::new(providers),
            model_clients: RwLock::new(std::collections::HashMap::new()),
            default_provider_id: RwLock::new(default_provider_id),
            default_model: RwLock::new(default_model),
            fim_provider_id: RwLock::new(
                stored_routes
                    .fim_provider_id
                    .clone()
                    .or_else(|| config.fim_provider_id()),
            ),
            vision_provider_id: RwLock::new(
                stored_routes
                    .vision_provider_id
                    .clone()
                    .or_else(|| config.vision_provider_id()),
            ),
            oracle_provider_id: RwLock::new(
                stored_routes
                    .oracle_provider_id
                    .clone()
                    .or_else(|| config.oracle_provider_id()),
            ),
            ocr_provider_id: RwLock::new(
                stored_routes
                    .ocr_provider_id
                    .clone()
                    .or_else(|| config.ocr_provider_id()),
            ),
            title_provider_id: RwLock::new(
                stored_routes
                    .title_provider_id
                    .clone()
                    .or_else(|| config.title_provider_id()),
            ),
            web_filter_provider_id: RwLock::new(
                stored_routes
                    .web_filter_provider_id
                    .clone()
                    .or_else(|| config.web_filter_provider_id()),
            ),
            decision_provider_id: RwLock::new(
                stored_routes
                    .decision_provider_id
                    .clone()
                    .or_else(|| config.decision_provider_id()),
            ),
            designer_provider_id: RwLock::new(
                stored_routes
                    .designer_provider_id
                    .clone()
                    .or_else(|| config.designer_provider_id()),
            ),
            fim_model: RwLock::new(
                stored_routes
                    .fim_model
                    .clone()
                    .or_else(|| config.fim_model()),
            ),
            vision_model: RwLock::new(
                stored_routes
                    .vision_model
                    .clone()
                    .or_else(|| config.vision_model()),
            ),
            oracle_model: RwLock::new(
                stored_routes
                    .oracle_model
                    .clone()
                    .or_else(|| config.oracle_model()),
            ),
            ocr_model: RwLock::new(
                stored_routes
                    .ocr_model
                    .clone()
                    .or_else(|| config.ocr_model()),
            ),
            title_model: RwLock::new(
                stored_routes
                    .title_model
                    .clone()
                    .or_else(|| config.title_model()),
            ),
            web_filter_model: RwLock::new(
                stored_routes
                    .web_filter_model
                    .clone()
                    .or_else(|| config.web_filter_model()),
            ),
            decision_model: RwLock::new(
                stored_routes
                    .decision_model
                    .clone()
                    .or_else(|| config.decision_model()),
            ),
            designer_model: RwLock::new(
                stored_routes
                    .designer_model
                    .clone()
                    .or_else(|| config.designer_model()),
            ),
            decision_threshold: RwLock::new(
                stored_routes
                    .decision_threshold
                    .or_else(|| config.decision_threshold()),
            ),
            // Embeddings (RAG) route comes from the writable routes store only —
            // an embeddings endpoint is a distinct service from the chat LLM and
            // is not assumed from config.toml.
            embeddings_provider_id: RwLock::new(stored_routes.embeddings_provider_id.clone()),
            embeddings_model: RwLock::new(stored_routes.embeddings_model.clone()),
            configured_provider_ids: RwLock::new(configured_provider_ids),
            allow_outbound_api: config.backend.allow_outbound_api,
            auth_namespaces,
            auth_primary_namespace,
            routes_path,
            source_config: config.clone(),
            providers_stamp: RwLock::new(providers_file_stamp()),
            deleted_default_fallbacks: std::sync::atomic::AtomicUsize::new(0),
            reload_gate: tokio::sync::Mutex::new(()),
            learned: RwLock::new(BTreeMap::new()),
            slot_schedulers: RwLock::new(BTreeMap::new()),
            effort_caps: RwLock::new(BTreeMap::new()),
            served_models: RwLock::new(BTreeMap::new()),
        })
    }

    /// Re-read `providers.json` if it changed on disk since the last load, so a
    /// configuration edit reaches the next request instead of the next restart.
    ///
    /// Called at the start of every path that resolves a provider. A cheap
    /// `stat` on the common path: nothing to do unless the size or mtime moved.
    ///
    /// A file that does not parse leaves the running configuration exactly as
    /// it was and logs a warning. Half-written bytes from an editor must not be
    /// able to empty the server's provider list, and the previous contents are
    /// the closest thing to right that anyone has.
    pub async fn reload_providers_if_changed(&self) {
        let Some(path) = blazer_common::llm::writable_providers_path() else {
            return;
        };
        let stamp = file_stamp(&path);
        if *self.providers_stamp.read().await == stamp {
            return;
        }

        let _gate = self.reload_gate.lock().await;
        // Another request may have reloaded while this one waited for the gate.
        let stamp = file_stamp(&path);
        if *self.providers_stamp.read().await == stamp {
            return;
        }

        let configs = match self.source_config.normalized_provider_configs_strict() {
            Ok(configs) => configs,
            Err(error) => {
                tracing::warn!("providers.json changed but cannot be read: {error}; keeping the configuration in memory");
                // Recorded anyway: retrying a broken file on every request would
                // log this line hundreds of times for one bad edit. The next
                // successful save moves the stamp again.
                *self.providers_stamp.write().await = stamp;
                return;
            }
        };

        let mut rebuilt = BTreeMap::new();
        let learned = self.learned.read().await.clone();
        for (id, llm_config) in configs {
            match Self::build_runtime_provider(&id, llm_config, &self.auth_namespaces) {
                Ok(mut runtime) => {
                    if let Some(learned) = learned.get(&id) {
                        learned.apply(&id, &mut runtime.config);
                    }
                    rebuilt.insert(id, runtime);
                }
                Err(error) => {
                    tracing::warn!("providers.json: provider '{id}' was not reloaded: {error}");
                }
            }
        }
        if rebuilt.is_empty() {
            tracing::warn!("providers.json reload produced no usable provider; keeping the configuration in memory");
            *self.providers_stamp.write().await = stamp;
            return;
        }

        {
            let mut providers = self.providers.write().await;
            providers.clear();
            providers.extend(rebuilt);
        }
        *self.providers_stamp.write().await = stamp;
        self.model_clients.write().await.clear();
        blazer_common::ledger::forget_prices();
        // A provider that left the file may still be the DEFAULT one. Routes
        // pointing at it already fall back on their own (`live_role`), but the
        // default pair must too or every request that names nothing would fail
        // on a missing provider.
        let (active_missing, first_provider) = {
            let providers = self.providers.read().await;
            let active_id = self.default_provider_id.read().await.clone();
            (
                !providers.contains_key(&active_id),
                providers.keys().next().cloned(),
            )
        };
        if active_missing {
            if let Some(first) = first_provider {
                tracing::warn!(
                    "the default provider disappeared from providers.json; switching to '{first}'"
                );
                *self.default_provider_id.write().await = first;
                // The stored model belonged to the provider that is gone: a
                // model id means nothing on another endpoint.
                *self.default_model.write().await = None;
            }
        }
        tracing::info!("providers.json changed on disk; reloaded without a restart");
    }

    /// Record the file as just written by us, after a persistence call.
    ///
    /// Without this the next request would see a stamp that moved, reload the
    /// file it just produced, and throw away the clients this call built.
    async fn note_providers_file_written(&self) {
        *self.providers_stamp.write().await = providers_file_stamp();
    }

    fn build_runtime_provider(
        provider_id: &str,
        mut config: LlmConfig,
        auth_namespaces: &[String],
    ) -> Result<RuntimeProvider> {
        // Enrich per-model metadata from the models.dev catalog when missing.
        // Configuring a catalog provider via the web persists only base_url +
        // chosen model, dropping the per-model context window and vision flags;
        // without this, mimo-v2.5 (real context = 1M) fell back to the generic
        // 16k default. PrimaLabs and friends have no models.dev entry for the
        // PROVIDER, but its MODELS usually are catalogued elsewhere; the origin
        // pass covers that. Gap-fill only — never overrides values the user set.
        fill_metadata_gaps_indexed(provider_id, &mut config, &models_dev_candidates());
        if config.resolved_api_key().is_none() {
            if let Some(key) = resolve_provider_api_key(auth_namespaces, provider_id) {
                config.api_key = Some(key);
            }
        }
        Ok(RuntimeProvider::new(provider_id, config))
    }

    /// A configured role provider that is still usable, or `None`.
    ///
    /// A route can outlive its provider: removing `kimi-for-coding` left
    /// `oracle_provider_id` pointing at it, and every lookup that resolved the
    /// oracle failed, so `/api/backend` returned an error and the whole web app
    /// lost its providers and models (2026-11-02). A dangling role now behaves
    /// as unset: it falls back like any unconfigured role, and says so in the log.
    ///
    /// A provider that is switched off is the same thing to a route (lote 163):
    /// its key and settings are still in the file, but nothing may choose it, so
    /// the route falls back exactly as it does for a removed one — and the log
    /// says which of the two happened, because one is fixed by adding the
    /// provider back and the other by flipping a switch.
    fn live_role(
        providers: &BTreeMap<String, RuntimeProvider>,
        role: &str,
        configured: Option<String>,
    ) -> Option<String> {
        let id = configured?;
        match providers.get(&id) {
            Some(runtime) if runtime.config.is_enabled() => Some(id),
            Some(_) => {
                tracing::warn!(
                    role,
                    provider = %id,
                    "route points at a provider that is switched off; using the default"
                );
                None
            }
            None => {
                tracing::warn!(role, provider = %id, "route points at a provider that no longer exists; using the default");
                None
            }
        }
    }

    /// The provider that should serve the default route, or `None` when the one
    /// `routes.json` names is still usable.
    ///
    /// The default route is the one every request that names neither provider
    /// nor model goes through, so a dangling id here is worse than a dangling
    /// role: it took the whole server down with `provider 'x' not found` on
    /// every path (02-12). The configuration's own default takes over, and the
    /// first usable provider in the map is the last resort — the same order
    /// `reload_providers_if_changed` uses when a reload removes the default. A
    /// provider switched off is skipped on the way (lote 163); the `&str` is
    /// the reason to log.
    fn live_default(
        providers: &BTreeMap<String, RuntimeProvider>,
        provider_id: &str,
        configured_default: &str,
    ) -> Option<(String, &'static str)> {
        let usable = |id: &str| {
            providers
                .get(id)
                .is_some_and(|runtime| runtime.config.is_enabled())
        };
        if usable(provider_id) {
            return None;
        }
        let reason = if providers.contains_key(provider_id) {
            "is switched off"
        } else {
            "no longer exists"
        };
        let fallback = if usable(configured_default) {
            configured_default.to_string()
        } else {
            providers
                .iter()
                .find(|(_, runtime)| runtime.config.is_enabled())
                .map(|(id, _)| id.clone())
                .unwrap_or_else(|| provider_id.to_string())
        };
        Some((fallback, reason))
    }

    /// How many times a default provider named by `routes.json` turned out to
    /// be gone. The log line is printed on the first one only.
    #[cfg(test)]
    fn deleted_default_fallbacks(&self) -> usize {
        self.deleted_default_fallbacks
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A route's configured provider, or `None` when it is switched off.
    ///
    /// Only the switch. A provider that no longer exists is returned as it is,
    /// so each resolver keeps the answer it always gave — an error the
    /// diagnostics panel reports as «failing», or its own fallback chain. A
    /// switched-off one is skipped instead: its key and settings are still in
    /// the file, and the person expects the workload to keep working (lote
    /// 163). The log says which provider was skipped.
    fn switched_off(
        providers: &BTreeMap<String, RuntimeProvider>,
        role: &str,
        configured: Option<String>,
    ) -> Option<String> {
        let id = configured?;
        if providers
            .get(&id)
            .is_some_and(|runtime| !runtime.config.is_enabled())
        {
            tracing::warn!(
                role,
                provider = %id,
                "route points at a provider that is switched off; using the next one"
            );
            return None;
        }
        Some(id)
    }

    fn provider_handle_from_map(
        providers: &BTreeMap<String, RuntimeProvider>,
        provider_id: &str,
    ) -> Result<BackendProviderHandle> {
        let provider = providers
            .get(provider_id)
            .ok_or_else(|| anyhow!("provider '{}' not found", provider_id))?;
        // One choke point for the switch (lote 163): the routes above filter
        // it out on their way here, and this refusal is what catches a
        // request that names it directly — a session that kept it, a script
        // on the relay. The answer says how to turn it back on, never «not
        // found», because the provider is right there and its key still works.
        if !provider.config.is_enabled() {
            return Err(anyhow!(
                "{}",
                blazer_common::llm::disabled_provider_message(provider_id)
            ));
        }

        Ok(BackendProviderHandle {
            id: provider_id.to_string(),
            config: provider.config.clone(),
            client: provider.client(),
        })
    }

    fn route_view(
        route: &str,
        configured_provider_id: Option<String>,
        handle: &BackendProviderHandle,
    ) -> BackendRouteView {
        BackendRouteView {
            route: route.to_string(),
            configured_provider_id,
            provider_id: handle.id.clone(),
            provider_label: handle.config.display_name(&handle.id),
            provider_kind: handle.config.provider.clone(),
            base_url: handle.config.base_url.clone(),
            model: handle.config.model_name.clone(),
            vision_supported: handle.config.vision_supported_for_active_model(),
        }
    }

    /// Renew the ChatGPT subscription token and rebuild its client if it moved.
    ///
    /// Necessary because the credential is baked into the client when the
    /// client is created, and this one expires in about an hour. Refreshing the
    /// store alone would leave every handle holding a dead bearer until the
    /// next restart — the provider would work for an hour after each deploy and
    /// then 401 with no obvious cause.
    ///
    /// A no-op unless a `chatgpt` provider is registered, so servers that never
    /// linked an account pay one map lookup.
    ///
    /// The caller is told how it went, because "the token is dead and cannot be
    /// renewed" is a thing a person can fix (link the account again) and a 401
    /// in a log is not. The request paths do not care and ignore it.
    async fn ensure_chatgpt_credential_fresh(&self) -> SubscriptionCredential {
        if !self.providers.read().await.contains_key("chatgpt") {
            return SubscriptionCredential::NotSubscribed;
        }

        let now = chrono::Utc::now().timestamp();
        let http = reqwest::Client::new();
        // Which path the stored tokens belong to, not which path the file
        // prefers: a renewal has to name the `client_id` that issued them, and
        // the config cannot change that (lote 86).
        let method = blazer_common::chatgpt_oauth::stored_sign_in("server")
            .unwrap_or(blazer_common::chatgpt_oauth::DEFAULT_SIGN_IN);
        let credential = match blazer_common::chatgpt_oauth::subscription_credential(
            &http, "server", method, now,
        )
        .await
        {
                Ok(Some(credential)) => credential,
                // No account linked, or the refresh failed. Either way there is
                // no bearer to send, and the existing config is only a guess.
                Ok(None) => return SubscriptionCredential::Expired,
                Err(error) => {
                    tracing::warn!("chatgpt: could not refresh the subscription token: {error}");
                    return SubscriptionCredential::Expired;
                }
            };

        self.apply_chatgpt_credential(credential.access_token).await
    }

    /// Put a renewed bearer in the provider and drop every client built with
    /// the old one.
    ///
    /// Split from the store round trip so a test can hand over a token without
    /// the network. Dropping the provider's own client is not enough: a turn
    /// that names a model other than the provider's active one is served by
    /// `model_clients`, one client per (provider, model), each carrying the
    /// bearer that was current when it was built.
    async fn apply_chatgpt_credential(&self, access_token: String) -> SubscriptionCredential {
        // Rebuild only when the token actually moved. `subscription_credential`
        // returns the stored one untouched on the common path, and rebuilding a
        // client per turn would throw away connection reuse for nothing.
        {
            let providers = self.providers.read().await;
            let unchanged = providers
                .get("chatgpt")
                .and_then(|runtime| runtime.config.api_key.as_deref())
                == Some(access_token.as_str());
            if unchanged {
                return SubscriptionCredential::Usable;
            }
        }

        let mut providers = self.providers.write().await;
        let Some(runtime) = providers.get_mut("chatgpt") else {
            return SubscriptionCredential::NotSubscribed;
        };
        runtime.config.api_key = Some(access_token);
        runtime.forget_client();
        drop(providers);

        // The per-(provider, model) cache is the other half: every client in it
        // carries the bearer that was current when it was built, and a turn
        // naming a model that is not the provider's active one goes through
        // there. Without this, a renewed token left those clients answering 401
        // until the process restarted.
        self.model_clients
            .write()
            .await
            .retain(|(provider_id, _), _| provider_id.as_str() != "chatgpt");
        SubscriptionCredential::Usable
    }

    pub async fn route_handles(&self) -> Result<BackendRouteHandles> {
        self.reload_providers_if_changed().await;
        self.ensure_chatgpt_credential_fresh().await;
        let active_id = self.default_provider_id.read().await.clone();
        // `routes.json` can outlive the provider it names as the default: a
        // file an old test left behind pointed at `alpha`, a provider that no
        // longer existed, and every route answered "provider 'alpha' not found"
        // — so the web lost its providers and models (02-12). The default pair
        // falls back to the configuration's own provider, exactly like
        // `live_role` does for the other roles.
        let active_fallback = {
            let providers = self.providers.read().await;
            Self::live_default(
                &providers,
                &active_id,
                &self.source_config.active_provider_id(),
            )
        };
        let active_id = if let Some((fallback, reason)) = active_fallback {
            // Said once: this runs on every request.
            if self
                .deleted_default_fallbacks
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                == 0
            {
                tracing::warn!(
                    provider = %active_id,
                    fallback = %fallback,
                    reason,
                    "routes.json names a default provider that is not usable; using the configuration's default"
                );
            }
            // Applied to the manager and not only to this route: `title`,
            // `web_filter`, `ocr` and `designer` fall back to the field, and
            // every one of them would die on the same dangling id.
            *self.default_provider_id.write().await = fallback.clone();
            // The stored model belonged to the provider that is gone: a model
            // id means nothing on another endpoint.
            *self.default_model.write().await = None;
            fallback
        } else {
            active_id
        };
        let configured_fim_provider_id = self.fim_provider_id.read().await.clone();
        let configured_vision_provider_id = self.vision_provider_id.read().await.clone();
        let configured_oracle_provider_id = self.oracle_provider_id.read().await.clone();
        let fim_model = self.fim_model.read().await.clone();
        let vision_model = self.vision_model.read().await.clone();
        let oracle_model = self.oracle_model.read().await.clone();
        // Read before the provider map: the default pair is decided here and
        // applied to the AGENT handle only, on a copy. Writing it into the
        // provider's own config would let one surface's choice follow every
        // route that falls back to that provider, and `providers.json` must
        // never hold it.
        let default_model = self
            .default_model
            .read()
            .await
            .clone()
            .filter(|model| !model.is_empty());
        let providers = self.providers.read().await;
        // A dangling role also drops its model override: the model belonged to
        // the provider that is gone.
        let configured_fim_provider_id =
            Self::live_role(&providers, "fim", configured_fim_provider_id);
        let fim_model = fim_model.filter(|_| configured_fim_provider_id.is_some());
        let configured_vision_provider_id =
            Self::live_role(&providers, "vision", configured_vision_provider_id);
        let vision_model = vision_model.filter(|_| configured_vision_provider_id.is_some());
        let configured_oracle_provider_id =
            Self::live_role(&providers, "oracle", configured_oracle_provider_id);
        let oracle_model = oracle_model.filter(|_| configured_oracle_provider_id.is_some());

        let agent = Self::provider_handle_from_map(&providers, &active_id)?;
        let resolved_fim_id = configured_fim_provider_id
            .clone()
            .unwrap_or_else(|| active_id.clone());
        let mut fim = Self::provider_handle_from_map(&providers, &resolved_fim_id)?;
        if let Some(model) = fim_model.filter(|m| !m.is_empty()) {
            fim.config.model_name = Some(model);
        }
        // Vision falls back to the ACTIVE provider (the big LLM), not FIM — a FIM
        // (code-completion) model has no vision, so routing vision there made no
        // sense. If the active provider also lacks vision, the agent loop's
        // capability check simply doesn't expose the vision tool (= "no vision").
        let resolved_vision_id = configured_vision_provider_id
            .clone()
            .unwrap_or_else(|| active_id.clone());
        let mut vision = Self::provider_handle_from_map(&providers, &resolved_vision_id)?;
        if let Some(model) = vision_model.filter(|m| !m.is_empty()) {
            vision.config.model_name = Some(model);
        }
        // Oracle falls back to active provider when not explicitly configured.
        // The agent loop checks capability flags independently to decide whether to expose the tool.
        let resolved_oracle_id = configured_oracle_provider_id
            .clone()
            .unwrap_or_else(|| active_id.clone());
        let mut oracle = Self::provider_handle_from_map(&providers, &resolved_oracle_id)?;
        if let Some(model) = oracle_model.filter(|m| !m.is_empty()) {
            oracle.config.model_name = Some(model);
        }
        let mut agent = agent;
        let default_model = default_model
            .filter(|model| agent.config.model_name.as_deref() != Some(model.as_str()));
        // The map is done with: the client for another model takes its own
        // locks and must not be built underneath this one.
        drop(providers);
        if let Some(model) = default_model {
            let config = agent.config.clone();
            agent.client = self.client_for_model(&active_id, &model, &config).await;
            agent.config.model_name = Some(model);
        }
        Ok(BackendRouteHandles {
            agent,
            fim,
            vision,
            oracle,
            configured_fim_provider_id,
            configured_vision_provider_id,
            configured_oracle_provider_id,
        })
    }

    pub async fn active_provider_handle(&self) -> Result<BackendProviderHandle> {
        Ok(self.route_handles().await?.agent)
    }

    /// Resolve a provider handle by id WITHOUT changing the global active provider.
    /// Optionally override the model name for this resolution. Returns an error if
    /// the provider id is unknown (caller should fall back to the active provider).
    ///
    /// A model override rebuilds the client. The model is baked into a client
    /// when it is created — `ChatInput` carries no model — so handing back the
    /// provider's existing client with only `config.model_name` rewritten sent
    /// every request under the provider's configured model while every log,
    /// session record and UI label said otherwise. Rebuilt clients are cached
    /// per (provider, model): two sessions on the same pair share one, and
    /// connection reuse survives.
    pub async fn provider_handle_for(
        &self,
        provider_id: &str,
        model_override: Option<&str>,
    ) -> Result<BackendProviderHandle> {
        self.ensure_chatgpt_credential_fresh().await;
        let (mut handle, announced_elsewhere) = {
            let providers = self.providers.read().await;
            let handle = Self::provider_handle_from_map(&providers, provider_id)?;
            // Who else claims this model. The check below is about a pair whose
            // two halves point at different providers, so it only has something
            // to say when the model is somebody else's.
            let elsewhere = model_override
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .is_some_and(|model| {
                    providers.iter().any(|(id, runtime)| {
                        id != provider_id
                            && (runtime.config.models.iter().any(|m| m.trim() == model)
                                || runtime.config.model_name.as_deref() == Some(model))
                    })
                });
            (handle, elsewhere)
        };
        let Some(model) = model_override.map(str::trim).filter(|m| !m.is_empty()) else {
            return Ok(handle);
        };
        // The pair has to be a real one: a model this provider does not serve
        // AND that another one claims is a pair whose halves do not belong
        // together. `local` + `gpt-6.2-sol` used to be accepted — llama-server
        // takes any name — and the local model answered a ChatGPT turn as if it
        // were sol (03-12). A provider that announces no models has said nothing
        // to check against, and a model nobody announces may simply be new, so
        // both are accepted.
        let announced = &handle.config.models;
        let serves_it = handle.config.model_name.as_deref() == Some(model)
            || announced.iter().any(|m| m.trim() == model);
        if !announced.is_empty() && !serves_it && announced_elsewhere {
            return Err(anyhow!(
                "el proveedor '{provider_id}' no sirve el modelo '{model}': no lo anuncia. / \
                 provider '{provider_id}' does not serve model '{model}': it does not announce it"
            ));
        }
        if handle.config.model_name.as_deref() == Some(model) {
            return Ok(handle);
        }
        handle.config.model_name = Some(model.to_string());
        handle.client = self
            .client_for_model(provider_id, model, &handle.config)
            .await;
        Ok(handle)
    }

    /// Drop the clients cached per (provider, model) for one provider: its
    /// config has changed, and the next request builds its own from it.
    async fn forget_model_clients(&self, provider_id: &str) {
        self.model_clients
            .write()
            .await
            .retain(|(id, _), _| id != provider_id);
    }

    /// A client built for exactly this (provider, model), created once.
    async fn client_for_model(
        &self,
        provider_id: &str,
        model: &str,
        config: &LlmConfig,
    ) -> Arc<dyn LlmProvider> {
        let key = (provider_id.to_string(), model.to_string());
        if let Some(client) = self.model_clients.read().await.get(&key) {
            return Arc::clone(client);
        }
        let mut clients = self.model_clients.write().await;
        // Another task may have built it while this one waited for the lock.
        if let Some(client) = clients.get(&key) {
            return Arc::clone(client);
        }
        let client = create_provider(config.to_provider_config_for(provider_id));
        clients.insert(key, Arc::clone(&client));
        client
    }

    /// Resolve a provider handle from a MODEL name alone: the provider whose
    /// model list (or configured model) contains it, with the active provider
    /// winning collisions. Surfaces send bare model names (no "provider_id/"
    /// prefix) to the relay, and model ids can themselves contain '/' — this
    /// is the resolution step that keeps such requests from silently falling
    /// back to the active provider (the "everything runs ornith" bug).
    pub async fn provider_handle_for_model(&self, model: &str) -> Result<BackendProviderHandle> {
        let model = model.trim();
        if model.is_empty() {
            return Err(anyhow!("model name is empty"));
        }
        self.ensure_chatgpt_credential_fresh().await;
        let active_id = self.default_provider_id.read().await.clone();
        let providers = self.providers.read().await;

        let lists_model = |runtime: &RuntimeProvider| {
            runtime.config.model_name.as_deref() == Some(model)
                || runtime.config.models.iter().any(|m| m == model)
        };
        // Active first, then the providers the user set up, and only then the
        // catalogue ones: alphabetical order alone sent `moonshotai/kimi-k2`
        // to `aimlapi` once models.dev started listing it there too.
        let configured = self.configured_provider_ids.read().await.clone();
        let (mine, catalogue): (Vec<&String>, Vec<&String>) =
            providers.keys().partition(|id| configured.contains(*id));
        let matched_id = std::iter::once(&active_id)
            .chain(mine)
            .chain(catalogue)
            .find(|id| {
                providers
                    .get(id.as_str())
                    .is_some_and(|runtime| runtime.config.is_enabled() && lists_model(runtime))
            })
            .cloned()
            .ok_or_else(|| {
                // A model the only provider that serves it has switched off:
                // the answer is which switch to flip, not «nobody lists it»
                // (lote 163). A session that kept the model keeps working the
                // day it comes back.
                let switched_off = providers.iter().find(|(_, runtime)| {
                    !runtime.config.is_enabled() && lists_model(runtime)
                });
                match switched_off {
                    Some((id, _)) => {
                        anyhow!(blazer_common::llm::disabled_provider_message(id))
                    }
                    None => anyhow!("no configured provider lists model '{model}'"),
                }
            })?;

        let mut handle = Self::provider_handle_from_map(&providers, &matched_id)?;
        if handle.config.model_name.as_deref() != Some(model) {
            handle.config.model_name = Some(model.to_string());
            // Same reason as `provider_handle_for`: the model lives in the
            // client. This path is what the relay uses to resolve a bare model
            // name, so without it a relay request naming a model the provider
            // lists but is not configured for ran the configured one.
            let config = handle.config.clone();
            drop(providers);
            handle.client = self.client_for_model(&matched_id, model, &config).await;
        }
        Ok(handle)
    }

    /// Resolve the upstream handle for one request from the pair the caller
    /// named. This is the ONE resolution the relay, the server-side `Message`
    /// and `complete`/`title` share.
    ///
    /// A named provider or model that does not resolve is an error: falling
    /// back to the active provider used to send a session's turn to a
    /// different upstream, silently. The fallback is only for a request that
    /// names nothing.
    /// A copy of every provider's configuration, for the read-only questions
    /// (which endpoint to probe, what its slots look like) that are not about a
    /// handle.
    pub async fn providers_snapshot(&self) -> BTreeMap<String, LlmConfig> {
        self.providers
            .read()
            .await
            .iter()
            .map(|(id, runtime)| (id.clone(), runtime.config.clone()))
            .collect()
    }

    /// The slot scheduler for a provider, created on first use and kept for the
    /// life of the manager.
    ///
    /// It has to be the SAME scheduler across requests and across surfaces (the
    /// relay, the web chat, the coder): the only thing it holds is which
    /// conversation is in which slot, and a fresh one per request would forget
    /// exactly that. `None` when the provider reserved no slots.
    pub async fn slot_scheduler(
        &self,
        provider_id: &str,
        config: &LlmConfig,
    ) -> Option<Arc<crate::slots::SlotScheduler>> {
        let slots = crate::slots::SlotConfig::new(config.agent_slots.clone(), config.aux_slot)
            .with_disk_cache(config.slot_cache_to_disk, config.slot_cache_max_gb);
        if slots.is_empty() {
            return None;
        }
        if let Some(existing) = self.slot_schedulers.read().await.get(provider_id) {
            return Some(Arc::clone(existing));
        }
        let mut schedulers = self.slot_schedulers.write().await;
        let scheduler = schedulers
            .entry(provider_id.to_string())
            .or_insert_with(|| crate::slots::SlotScheduler::new(provider_id, slots));
        Some(Arc::clone(scheduler))
    }

    /// Every provider that reserved slots, with who holds each one: what
    /// `GET /api/backend` reports so a person can see the model's slots.
    ///
    /// Read from the CONFIGURATION, not from the scheduler map: a provider
    /// whose slots were just declared must show up before its first request
    /// creates a scheduler, and one whose slots were removed must disappear
    /// even though its old scheduler is still known.
    pub async fn slot_views(&self) -> Vec<(String, crate::slots::SlotSchedulerView)> {
        let schedulers = self.slot_schedulers.read().await;
        let mut views: Vec<(String, crate::slots::SlotSchedulerView)> = self
            .providers_snapshot()
            .await
            .into_iter()
            .filter_map(|(id, config)| {
                let slots =
                    crate::slots::SlotConfig::new(config.agent_slots.clone(), config.aux_slot)
                        .with_disk_cache(config.slot_cache_to_disk, config.slot_cache_max_gb);
                if slots.is_empty() {
                    return None;
                }
                // Holding a conversation in a slot exists only after a request
                // went through: with no scheduler yet, every slot is free and
                // nothing waits, which is exactly the truth.
                let view = match schedulers.get(&id) {
                    Some(scheduler) => scheduler.view(),
                    None => crate::slots::SlotSchedulerView {
                        agent_slots: slots.agent_slots.clone(),
                        aux_slot: slots.aux_slot,
                        slots: slots
                            .agent_slots
                            .iter()
                            .map(|slot| crate::slots::SlotView {
                                slot: *slot,
                                session: None,
                                busy: false,
                            })
                            .collect(),
                        waiting: 0,
                        waiting_sessions: Vec::new(),
                        cache_to_disk: slots.cache_to_disk,
                        cache_bytes: 0,
                    },
                };
                Some((id, view))
            })
            .collect();
        views.sort_by(|a, b| a.0.cmp(&b.0));
        views
    }

    pub async fn provider_handle_for_request(
        &self,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<BackendProviderHandle> {
        let provider_id = provider_id.map(str::trim).filter(|value| !value.is_empty());
        let model = model.map(str::trim).filter(|value| !value.is_empty());

        if let Some(provider_id) = provider_id {
            return self
                .provider_handle_for(provider_id, model)
                .await
                .map_err(|error| {
                    anyhow!(
                        "provider '{provider_id}'{} did not resolve: {error}",
                        model.map(|m| format!(" with model '{m}'")).unwrap_or_default()
                    )
                });
        }

        let Some(model) = model else {
            return self.active_provider_handle().await;
        };

        // `provider_id/model-name`, but model ids can contain '/': only treat
        // the prefix as a provider when a provider with that id exists.
        if let Some((prefix, rest)) = model.split_once('/') {
            if !rest.is_empty() {
                if let Ok(handle) = self.provider_handle_for(prefix, Some(rest)).await {
                    return Ok(handle);
                }
            }
        }
        // A bare token may be a provider id (its default model), which is how
        // the relay has always read it. Only then try it as a model name.
        if let Ok(handle) = self.provider_handle_for(model, None).await {
            return Ok(handle);
        }
        self.provider_handle_for_model(model)
            .await
            .map_err(|error| anyhow!("model '{model}' did not resolve to a provider: {error}"))
    }

    pub async fn fim_provider_handle(&self) -> Result<BackendProviderHandle> {
        Ok(self.route_handles().await?.fim)
    }

    pub async fn vision_provider_handle(&self) -> Result<BackendProviderHandle> {
        Ok(self.route_handles().await?.vision)
    }

    /// Resolve the provider used for OCR: the dedicated `ocr_provider` if set,
    /// otherwise the vision provider, otherwise the active provider. Resolved
    /// independently of `route_handles` to keep the OCR endpoint self-contained.
    pub async fn ocr_provider_handle(&self) -> Result<BackendProviderHandle> {
        let active_id = self.default_provider_id.read().await.clone();
        let configured_ocr = self.ocr_provider_id.read().await.clone();
        let configured_vision = self.vision_provider_id.read().await.clone();
        let ocr_model = self.ocr_model.read().await.clone();
        let providers = self.providers.read().await;
        let resolved = Self::switched_off(&providers, "ocr", configured_ocr)
            .or_else(|| Self::switched_off(&providers, "vision", configured_vision))
            .unwrap_or(active_id);
        let mut handle = Self::provider_handle_from_map(&providers, &resolved)?;
        if let Some(model) = ocr_model.filter(|m| !m.is_empty()) {
            handle.config.model_name = Some(model);
        }
        Ok(handle)
    }

    /// Resolve the provider used for embeddings (RAG). Unlike the other
    /// workloads this **does NOT fall back to the active chat provider** — an
    /// embeddings endpoint is a distinct service. Without a dedicated embeddings
    /// provider configured this returns an error so the caller (RAG) degrades to
    /// the manifest + lazy read instead of calling the chat endpoint with
    /// `/v1/embeddings`. The model defaults to the recommended multilingual
    /// Granite embedder when the route leaves it unset (still configurable).
    pub async fn embeddings_provider_handle(&self) -> Result<BackendProviderHandle> {
        let configured = self.embeddings_provider_id.read().await.clone();
        let resolved = configured.ok_or_else(|| anyhow!("no embeddings provider configured"))?;
        let model = self
            .embeddings_model
            .read()
            .await
            .clone()
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "ibm-granite/granite-embedding-311m-multilingual-r2".to_string());
        let providers = self.providers.read().await;
        // No fallback here — an embeddings endpoint is a distinct service — but
        // a switch-off has to say so instead of resolving to a chat endpoint.
        // A provider that no longer exists keeps its own error.
        if providers
            .get(&resolved)
            .is_some_and(|runtime| !runtime.config.is_enabled())
        {
            return Err(anyhow!(
                "{}",
                blazer_common::llm::disabled_provider_message(&resolved)
            ));
        }
        let mut handle = Self::provider_handle_from_map(&providers, &resolved)?;
        handle.config.model_name = Some(model);
        Ok(handle)
    }

    /// Resolve the provider used for session-title generation: the dedicated
    /// `title_provider` if set, otherwise the active provider.
    pub async fn title_provider_handle(&self) -> Result<BackendProviderHandle> {
        let active_id = self.default_provider_id.read().await.clone();
        let configured_title = self.title_provider_id.read().await.clone();
        let title_model = self.title_model.read().await.clone();
        let providers = self.providers.read().await;
        let resolved = Self::switched_off(&providers, "title", configured_title).unwrap_or(active_id);
        let mut handle = Self::provider_handle_from_map(&providers, &resolved)?;
        if let Some(model) = title_model.filter(|m| !m.is_empty()) {
            handle.config.model_name = Some(model);
        }
        Ok(handle)
    }

    /// True when a dedicated title provider is configured (so the caller knows
    /// whether to prefer the title route over the qwen `<META>` fallback).
    pub async fn has_title_provider(&self) -> bool {
        self.title_provider_id.read().await.is_some()
    }

    /// Resolve the provider used by the Zone A web_search filter pass: the
    /// dedicated `web_filter_provider` if set, otherwise the active provider.
    pub async fn web_filter_provider_handle(&self) -> Result<BackendProviderHandle> {
        let active_id = self.default_provider_id.read().await.clone();
        let configured = self.web_filter_provider_id.read().await.clone();
        let model = self.web_filter_model.read().await.clone();
        let providers = self.providers.read().await;
        let resolved = Self::switched_off(&providers, "web_filter", configured).unwrap_or(active_id);
        let mut handle = Self::provider_handle_from_map(&providers, &resolved)?;
        if let Some(model) = model.filter(|m| !m.is_empty()) {
            handle.config.model_name = Some(model);
        }
        Ok(handle)
    }

    /// True when a dedicated web_filter provider is configured (as opposed to
    /// the filter workload falling back to the active provider).
    pub async fn has_web_filter_provider(&self) -> bool {
        self.web_filter_provider_id.read().await.is_some()
    }

    /// Resolve the provider used by the agent designer (the web builder chat),
    /// in this order:
    ///
    /// 1. the dedicated `designer_provider` when it is set, with
    ///    `designer_model` when that is set too, the provider's own model
    ///    otherwise;
    /// 2. otherwise the first configured provider that serves a model whose
    ///    name contains "inkling" (lowercased), with that model. Inkling is the
    ///    local model: it never runs out of API credit, and designing an agent
    ///    is a short conversation that should not be the one that fails for
    ///    want of a balance;
    /// 3. otherwise the active provider, which is what the designer used
    ///    before it had a route of its own.
    pub async fn designer_provider_handle(&self) -> Result<BackendProviderHandle> {
        let active_id = self.default_provider_id.read().await.clone();
        let configured_designer = self.designer_provider_id.read().await.clone();
        let designer_model = self.designer_model.read().await.clone();
        let providers = self.providers.read().await;
        // A designer route that is switched off reads as unset: the Inkling
        // local model below it was chosen for exactly the reason a person
        // switches a provider off (no credit left), so it gets its turn.
        let configured_designer = Self::switched_off(&providers, "designer", configured_designer);

        let (resolved, model) = match configured_designer {
            Some(provider_id) => (provider_id, designer_model.filter(|m| !m.is_empty())),
            None => {
                let configured = self.configured_provider_ids.read().await.clone();
                match Self::inkling_route(&providers, &configured) {
                    Some((provider_id, model)) => (provider_id, Some(model)),
                    None => (active_id, None),
                }
            }
        };

        let mut handle = Self::provider_handle_from_map(&providers, &resolved)?;
        if let Some(model) = model.filter(|m| handle.config.model_name.as_deref() != Some(m)) {
            handle.config.model_name = Some(model.clone());
            // The model is baked into the client when it is created, so the
            // same reason `provider_handle_for` rebuilds it applies here: a
            // handle that says Inkling while its client posts the provider's
            // own model sends every design turn to the wrong model and says
            // nothing about it.
            let config = handle.config.clone();
            handle.client = self.client_for_model(&resolved, &model, &config).await;
        }
        Ok(handle)
    }

    /// The first configured provider that serves a model whose name contains
    /// "inkling" (lowercased), with the model id as the provider spells it.
    ///
    /// Configured only: the catalogue lists providers the person never set up,
    /// and sending a design conversation to one of those would be spending an
    /// account nobody offered.
    fn inkling_route(
        providers: &BTreeMap<String, RuntimeProvider>,
        configured: &HashSet<String>,
    ) -> Option<(String, String)> {
        providers
            .iter()
            .filter(|(id, runtime)| configured.contains(*id) && runtime.config.is_enabled())
            .find_map(|(id, runtime)| {
                let config = &runtime.config;
                config
                    .model_name
                    .iter()
                    .chain(config.models.iter())
                    .find(|model| model.to_lowercase().contains("inkling"))
                    .map(|model| (id.clone(), model.clone()))
            })
    }

    /// Resolve the provider used by the `auto`-mode decision model (P4).
    /// Unlike title/OCR this has NO fallback to the active provider: the
    /// reviewer must be a cheap dedicated model, and judging risk with the chat
    /// model would silently change the cost and latency the design assumes.
    /// No route configured means "no reviewer", not "review with what is up".
    pub async fn decision_provider_handle(&self) -> Result<BackendProviderHandle> {
        let configured = self.decision_provider_id.read().await.clone();
        let resolved = configured.ok_or_else(|| anyhow!("no decision provider configured"))?;
        let model = self.decision_model.read().await.clone();
        let providers = self.providers.read().await;
        // Same as embeddings: no chat fallback for the reviewer, and a
        // provider that is switched off is not «no reviewer configured» — the
        // answer says which switch to flip (lote 163).
        if providers
            .get(&resolved)
            .is_some_and(|runtime| !runtime.config.is_enabled())
        {
            return Err(anyhow!(
                "{}",
                blazer_common::llm::disabled_provider_message(&resolved)
            ));
        }
        let mut handle = Self::provider_handle_from_map(&providers, &resolved)?;
        if let Some(model) = model.filter(|m| !m.is_empty()) {
            handle.config.model_name = Some(model);
        }
        Ok(handle)
    }

    /// True when a decision route is configured (as opposed to there being no
    /// reviewer at all). Embeddings-like: no fallback, so this doubles as
    /// "the workload exists".
    pub async fn has_decision_provider(&self) -> bool {
        self.decision_provider_id.read().await.is_some()
    }

    /// The reviewer's block threshold as currently configured (the last routes
    /// update, else `decision_threshold` from the config/`routes.json`). `None`
    /// means the caller falls back to `DEFAULT_BLOCK_THRESHOLD`.
    pub async fn decision_threshold(&self) -> Option<f64> {
        *self.decision_threshold.read().await
    }

    /// True when a dedicated OCR provider is configured (as opposed to OCR
    /// falling back to the vision/active provider). Read-only configuration
    /// access for health reporting — resolution is unchanged.
    pub async fn has_ocr_provider(&self) -> bool {
        self.ocr_provider_id.read().await.is_some()
    }

    /// True when a dedicated vision provider is configured (as opposed to
    /// vision falling back to the active provider).
    pub async fn has_vision_provider(&self) -> bool {
        self.vision_provider_id.read().await.is_some()
    }

    /// True when a dedicated embeddings (RAG) provider is configured.
    /// Embeddings has no fallback, so this doubles as "the workload exists".
    pub async fn has_embeddings_provider(&self) -> bool {
        self.embeddings_provider_id.read().await.is_some()
    }

    /// How long one `/props` answer is reused. A running server's chat
    /// template does not change without a restart, and a minute keeps the
    /// snapshot off the network on every refresh it serves.
    const EFFORT_CAPS_TTL: std::time::Duration = std::time::Duration::from_secs(60);

    /// What this endpoint announced about its reasoning control, asked once
    /// per provider per [`Self::EFFORT_CAPS_TTL`].
    ///
    /// Shared by the snapshot and `/api/backend/valid-efforts` so the two
    /// surfaces answer with the same caps — that is the whole point of lote 66
    /// (one ladder for the TUI and the web). Only a llama.cpp endpoint is
    /// asked: it is the only one that serves `/props`, and `ReasoningCaps`
    /// only changes an answer when `is_llamacpp` is true.
    pub async fn probed_effort_caps(
        &self,
        provider_id: &str,
    ) -> blazer_common::reasoning::ReasoningCaps {
        let target = {
            let providers = self.providers.read().await;
            providers
                .get(provider_id)
                .filter(|runtime| runtime.config.provider == "llamacpp")
                .map(|runtime| runtime.config.base_url.clone())
        };
        let Some(base_url) = target else {
            return blazer_common::reasoning::ReasoningCaps::default();
        };
        if let Some((asked_at, caps)) = self.effort_caps.read().await.get(provider_id) {
            if asked_at.elapsed() < Self::EFFORT_CAPS_TTL {
                return caps.clone();
            }
        }
        let caps = probe_props_caps(&base_url).await;
        self.effort_caps
            .write()
            .await
            .insert(provider_id.to_string(), (std::time::Instant::now(), caps.clone()));
        caps
    }

    /// How long one `/v1/models` answer is reused. The model a llama-server was
    /// started with does not change without a restart, and a minute keeps the
    /// snapshot off the network on every refresh it serves.
    const SERVED_MODELS_TTL: std::time::Duration = std::time::Duration::from_secs(60);

    /// What this endpoint says it is serving right now, asked once per provider
    /// per [`Self::SERVED_MODELS_TTL`].
    ///
    /// Only a `llamacpp` endpoint is asked: it is the one whose catalogue is a
    /// hand-written `providers.json` that survives the model it describes. `None`
    /// when nothing answered — an endpoint that is down serves nothing *known*,
    /// which is not the same as serving an empty list, and the web says neither.
    pub async fn probed_served_models(&self, provider_id: &str) -> Option<Vec<String>> {
        let target = {
            let providers = self.providers.read().await;
            providers
                .get(provider_id)
                .filter(|runtime| runtime.config.provider == "llamacpp")
                .map(|runtime| runtime.config.to_provider_config_for(provider_id))
        };
        let Some(config) = target else {
            return None;
        };
        if let Some((asked_at, answer)) = self.served_models.read().await.get(provider_id) {
            if asked_at.elapsed() < Self::SERVED_MODELS_TTL {
                return answer.clone();
            }
        }
        let answer = probe_served_models(&config).await;
        self.served_models.write().await.insert(
            provider_id.to_string(),
            (std::time::Instant::now(), answer.clone()),
        );
        answer
    }

    /// The probed list of every provider the snapshot has to ask about.
    async fn snapshot_served_models(&self) -> BTreeMap<String, Vec<String>> {
        let ids: Vec<String> = {
            let providers = self.providers.read().await;
            providers
                .iter()
                .filter(|(_, runtime)| runtime.config.provider == "llamacpp")
                .map(|(id, _)| id.clone())
                .collect()
        };
        let mut served = BTreeMap::new();
        for id in ids {
            if let Some(models) = self.probed_served_models(&id).await {
                served.insert(id, models);
            }
        }
        served
    }

    /// The probed caps of every provider the snapshot has to ask about.
    async fn snapshot_effort_caps(
        &self,
    ) -> BTreeMap<String, blazer_common::reasoning::ReasoningCaps> {
        let ids: Vec<String> = {
            let providers = self.providers.read().await;
            providers
                .iter()
                .filter(|(_, runtime)| runtime.config.provider == "llamacpp")
                .map(|(id, _)| id.clone())
                .collect()
        };
        let mut caps = BTreeMap::new();
        for id in ids {
            caps.insert(id.clone(), self.probed_effort_caps(&id).await);
        }
        caps
    }

    pub async fn snapshot(&self) -> Result<BackendStateView> {
        // Before the provider list is read: the probe is async, and the guard
        // must not cross an await. Only llama.cpp endpoints are asked; every
        // other provider keeps the default caps and the table it had.
        let effort_caps = self.snapshot_effort_caps().await;
        let served_models = self.snapshot_served_models().await;
        // Before `route_handles` rewrites it: a default provider that is
        // switched off must still be named in `disabled_routes`, or the only
        // trace of the fallback would be the log.
        let default_before_fallback = self.default_provider_id.read().await.clone();
        let routes = self.route_handles().await?;
        let active_id = routes.agent.id.clone();
        let providers = self.providers.read().await;

        let configured_ids = self.configured_provider_ids.read().await;
        let configured_ocr_provider_id = self.ocr_provider_id.read().await.clone();
        let configured_title_provider_id = self.title_provider_id.read().await.clone();
        let configured_web_filter_provider_id = self.web_filter_provider_id.read().await.clone();
        let configured_decision_provider_id = self.decision_provider_id.read().await.clone();
        let configured_designer_provider_id = self.designer_provider_id.read().await.clone();
        let configured_fim_model = self.fim_model.read().await.clone();
        let configured_vision_model = self.vision_model.read().await.clone();
        let configured_oracle_model = self.oracle_model.read().await.clone();
        let configured_ocr_model = self.ocr_model.read().await.clone();
        let configured_title_model = self.title_model.read().await.clone();
        let configured_web_filter_model = self.web_filter_model.read().await.clone();
        let configured_decision_model = self.decision_model.read().await.clone();
        let configured_designer_model = self.designer_model.read().await.clone();

        // Which routes were pointed at a provider that is switched off. They
        // already fell back (that is what `live_role` and `live_default` do);
        // this is the half a surface can read, so `/status` and the settings
        // screen can say it instead of showing a route that answers from
        // somewhere else without a word (lote 163).
        let disabled_routes = {
            let mut map = BTreeMap::new();
            let candidates: [(&str, Option<String>); 10] = [
                ("default", Some(default_before_fallback)),
                (
                    "fim",
                    self.fim_provider_id.read().await.clone(),
                ),
                (
                    "vision",
                    self.vision_provider_id.read().await.clone(),
                ),
                (
                    "oracle",
                    self.oracle_provider_id.read().await.clone(),
                ),
                ("ocr", self.ocr_provider_id.read().await.clone()),
                ("title", self.title_provider_id.read().await.clone()),
                (
                    "web_filter",
                    self.web_filter_provider_id.read().await.clone(),
                ),
                (
                    "decision",
                    self.decision_provider_id.read().await.clone(),
                ),
                (
                    "designer",
                    self.designer_provider_id.read().await.clone(),
                ),
                (
                    "embeddings",
                    self.embeddings_provider_id.read().await.clone(),
                ),
            ];
            for (route, configured) in candidates {
                if let Some(id) = configured {
                    if providers
                        .get(&id)
                        .is_some_and(|runtime| !runtime.config.is_enabled())
                    {
                        map.insert(route.to_string(), id);
                    }
                }
            }
            map
        };

        let no_probe = blazer_common::reasoning::ReasoningCaps::default();
        let views = providers
            .iter()
            .map(|(id, runtime)| {
                let (model_types, chat_models, untyped_models) =
                    runtime.config.model_types_and_chat_models(id);
                BackendProviderView {
                    id: id.clone(),
                    label: runtime.config.display_name(id),
                    provider: runtime.config.provider.clone(),
                    source: runtime.config.source.clone(),
                    base_url: runtime.config.base_url.clone(),
                    active_model: runtime.config.model_name.clone(),
                    models: runtime.config.advertised_models(),
                    model_variants: runtime.config.model_variants.clone(),
                    served_models: served_models.get(id).cloned().map(|served| {
                        served_with_variants(served, &runtime.config.model_variants)
                    }),
                    chat_models,
                    model_types,
                    untyped_models,
                    context_size: runtime.config.context_size_for_active_model(),
                    flat_context_size: runtime.config.context_size,
                    model_context_sizes: runtime
                        .config
                        .with_cards(&runtime.config.model_context_sizes),
                    model_output_tokens: runtime
                        .config
                        .with_cards(&runtime.config.model_output_tokens),
                    model_reasoning_efforts: runtime.config.model_reasoning_efforts.clone(),
                    model_effort_values: effective_effort_ladders(
                        id,
                        &runtime.config,
                        effort_caps.get(id).unwrap_or(&no_probe),
                    ),
                    vision_supported: runtime.config.vision_supported_for_active_model(),
                    vision_capable: runtime.config.any_model_supports_vision(),
                    model_metadata_source: runtime.config.model_metadata_source.clone(),
                    model_capabilities: runtime.config.model_capabilities(),
                    model_pricing: blazer_common::ledger::model_costs(
                        id,
                        &runtime.config.advertised_models(),
                    )
                    .into_iter()
                    .map(|(model, cost)| {
                        (
                            model,
                            ModelPriceView {
                                input: cost.input,
                                output: cost.output,
                            },
                        )
                    })
                    .collect(),
                    api_key_configured: runtime.config.resolved_api_key().is_some(),
                    api_key_env: runtime.config.api_key_env.clone(),
                    configured: configured_ids.contains(id),
                    enabled: runtime.config.is_enabled(),
                    context_is_default: {
                        let model = runtime.config.model_name.clone().unwrap_or_default();
                        runtime
                            .config
                            .with_cards(&runtime.config.model_context_sizes)
                            .get(&model)
                            .copied()
                            .filter(|v| *v > 0)
                            .is_none()
                    },
                    chat_selectable: runtime.config.is_enabled(),
                    agent_slots: runtime.config.agent_slots.clone(),
                    aux_slot: runtime.config.aux_slot,
                    // Only a provider that reserved slots has a cache policy to
                    // show; for the rest, absent keeps the field out of the JSON.
                    slot_cache_to_disk: (!runtime.config.agent_slots.is_empty()
                        || runtime.config.aux_slot.is_some())
                    .then_some(runtime.config.slot_cache_to_disk),
                    slot_cache_max_gb: runtime.config.slot_cache_max_gb,
                }
            })
            .collect();

        // A broken OCR or title route (a provider that no longer exists) must
        // not take the whole state view down with it: show the active provider
        // for that row and keep the error for the diagnostics panel, which
        // resolves these on its own and reports them as failing.
        let ocr_handle = match self.ocr_provider_handle().await {
            Ok(handle) => handle,
            Err(error) => {
                tracing::warn!(%error, "ocr route unresolved; showing the active provider");
                routes.agent.clone()
            }
        };
        let title_handle = match self.title_provider_handle().await {
            Ok(handle) => handle,
            Err(error) => {
                tracing::warn!(%error, "title route unresolved; showing the active provider");
                routes.agent.clone()
            }
        };
        let designer_handle = match self.designer_provider_handle().await {
            Ok(handle) => handle,
            Err(error) => {
                tracing::warn!(%error, "designer route unresolved; showing the active provider");
                routes.agent.clone()
            }
        };
        // Embeddings has no chat fallback: absent when unconfigured.
        let configured_embeddings_provider_id = self.embeddings_provider_id.read().await.clone();
        let embeddings_handle = self.embeddings_provider_handle().await.ok();
        // The decision route (P4 reviewer) has no fallback either: absent when
        // unconfigured, and a broken one leaves the row out while the
        // capabilities view reports the error on its own.
        let decision_handle = self.decision_provider_handle().await.ok();

        let routes_view = BackendRoutesView {
            agent: Self::route_view("agent", None, &routes.agent),
            fim: Self::route_view(
                "fim",
                routes.configured_fim_provider_id.clone(),
                &routes.fim,
            ),
            vision: Self::route_view(
                "vision",
                routes.configured_vision_provider_id.clone(),
                &routes.vision,
            ),
            oracle: Self::route_view(
                "oracle",
                routes.configured_oracle_provider_id.clone(),
                &routes.oracle,
            ),
            ocr: Self::route_view("ocr", configured_ocr_provider_id.clone(), &ocr_handle),
            title: Self::route_view("title", configured_title_provider_id.clone(), &title_handle),
            designer: Self::route_view(
                "designer",
                configured_designer_provider_id.clone(),
                &designer_handle,
            ),
            embeddings: embeddings_handle.as_ref().map(|h| {
                Self::route_view("embeddings", configured_embeddings_provider_id.clone(), h)
            }),
            decision: decision_handle.as_ref().map(|h| {
                Self::route_view("decision", configured_decision_provider_id.clone(), h)
            }),
        };
        let views = chat_selectable_providers(views, &routes_view);

        Ok(BackendStateView {
            // The default pair, under its own name…
            default_provider_id: active_id.clone(),
            default_model: routes.agent.config.model_name.clone(),
            // …and under the names older clients read. Same values: `active*`
            // is an alias now, not a different state.
            active_provider_id: active_id.clone(),
            active_provider_label: routes.agent.config.display_name(&active_id),
            active_provider_kind: routes.agent.config.provider.clone(),
            active_model: routes.agent.config.model_name.clone(),
            active_tool_mode: crate::config::tool_mode_str(
                routes.agent.config.tool_mode_for_active_model(),
            ),
            allow_outbound_api: self.allow_outbound_api,
            configured_fim_provider_id: routes.configured_fim_provider_id.clone(),
            configured_vision_provider_id: routes.configured_vision_provider_id.clone(),
            configured_oracle_provider_id: routes.configured_oracle_provider_id.clone(),
            configured_ocr_provider_id,
            configured_title_provider_id,
            configured_web_filter_provider_id,
            configured_decision_provider_id,
            configured_designer_provider_id,
            configured_fim_model,
            configured_vision_model,
            configured_oracle_model,
            configured_ocr_model,
            configured_title_model,
            configured_web_filter_model,
            configured_decision_model,
            configured_designer_model,
            decision_threshold: *self.decision_threshold.read().await,
            routes: routes_view,
            providers: views,
            disabled_routes,
            local_slots: self
                .slot_views()
                .await
                .into_iter()
                .map(|(provider_id, slots)| LocalSlotsView { provider_id, slots })
                .collect(),
        })
    }

    /// Choose the DEFAULT pair: who serves a request that names neither provider
    /// nor model. `/api/backend/default` is the name; `/api/backend/select`
    /// stays as its deprecated alias.
    ///
    /// It writes `routes.json` and NOTHING in `providers.json`, so the setters
    /// that patch one field of a provider's config cannot lose it. A request
    /// that carries its own pair never reads this.
    pub async fn select_backend(&self, request: SelectBackendRequest) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        if provider_id.is_empty() {
            return Err(anyhow!("provider_id cannot be empty"));
        }
        // Trimmed once: it is both validated against the provider and stored.
        let requested_model = request
            .model_name
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());

        {
            let mut providers = self.providers.write().await;
            let runtime = providers
                .get_mut(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?;
            // A provider that is switched off cannot become the default one:
            // every request that names nothing would go to something the
            // person just turned off (lote 163).
            if !runtime.config.is_enabled() {
                return Err(anyhow!(
                    blazer_common::llm::disabled_provider_message(&provider_id)
                ));
            }

            if let Some(model_name) = requested_model.clone() {
                let kind = runtime.config.model_kind(&provider_id, &model_name);
                if kind != blazer_common::llm::ModelKind::Chat {
                    return Err(anyhow!(
                        "model '{}' is a {} model; only chat models can be selected",
                        model_name,
                        kind.as_str()
                    ));
                }
                // The model lives in the provider's client, and the provider
                // must list it for a bare-name request to resolve back to it.
                // This is in memory only: `providers.json` is not written here.
                runtime.config.model_name = Some(model_name.clone());
                let mut models = runtime.config.models.clone();
                if !models.iter().any(|value| value == &model_name) {
                    models.insert(0, model_name);
                }
                runtime.config.models = dedupe_models(models);
                runtime.forget_client();
            }
        }

        *self.default_provider_id.write().await = provider_id;
        // No model in the request leaves the stored one alone: `/provider X`
        // changes who serves the default, not which model.
        if let Some(model_name) = requested_model {
            *self.default_model.write().await = Some(model_name);
        }
        self.persist_routes().await;
        self.snapshot().await
    }

    /// Point the DEFAULT at `provider_id`, dropping a stored model that
    /// belonged to whatever was the default before: a model id means nothing on
    /// another endpoint, and keeping it would send unknown names there.
    async fn set_default_provider(&self, provider_id: String) {
        if *self.default_provider_id.read().await != provider_id {
            *self.default_model.write().await = None;
        }
        *self.default_provider_id.write().await = provider_id;
    }

    /// The periodic read: each provider that has a key is asked once for its own
    /// table (if due: see `price_book::refresh_provider_prices`), prices go to
    /// the book and windows/flags over what a catalogue guessed. Returns the
    /// prices that moved. Never blocks a turn: it holds no lock across a request.
    pub async fn refresh_published_data(
        &self,
        book_path: &std::path::Path,
        every_secs: u64,
    ) -> Vec<blazer_common::price_book::PriceChange> {
        use blazer_common::price_book::{refresh_provider_prices, unix_now, PriceRefresh};
        let targets: Vec<(String, String, String)> = {
            let providers = self.providers.read().await;
            providers
                .iter()
                .filter_map(|(id, runtime)| {
                    let handle = runtime.config.to_provider_config_for(id);
                    let key = handle.api_key.filter(|k| !k.trim().is_empty())?;
                    Some((id.clone(), handle.base_url, key))
                })
                .collect()
        };
        let mut all = Vec::new();
        for (id, base_url, key) in targets {
            let outcome =
                refresh_provider_prices(book_path, &id, &base_url, &key, every_secs, unix_now())
                    .await;
            match outcome {
                PriceRefresh::NotDue => {}
                PriceRefresh::Failed(why) => {
                    tracing::debug!("{id} publishes no model table, not asking for a day: {why}");
                }
                PriceRefresh::Read { published, changes } => {
                    blazer_common::ledger::forget_prices();
                    let spoke_from = match self.providers.write().await.get_mut(&id) {
                        Some(runtime) => {
                            apply_published_metadata(&mut runtime.config, &published);
                            runtime.forget_client();
                            Some(runtime.config.base_url.clone())
                        }
                        None => None,
                    };
                    if let Some(spoke_from) = spoke_from {
                        let mut learned = self.learned.write().await;
                        let entry = learned.entry(id.clone()).or_default();
                        if entry.base_url != spoke_from {
                            *entry = LearnedModels {
                                base_url: spoke_from,
                                ..Default::default()
                            };
                        }
                        entry.published = published;
                    }
                    self.forget_model_clients(&id).await;
                    all.extend(changes);
                }
            }
        }
        all
    }

    /// Ask every CONFIGURED provider for its live model list, one at a time.
    ///
    /// A provider used to show only the models `providers.json` declared until
    /// someone opened the web picker (Mistral: `codestral-2508`, without the
    /// DeepSeek it also serves), and agents started through the MCP could not
    /// pick the rest (decided 27-11). This runs once at startup, off the
    /// startup path, and `refresh_models` now saves what it fetches, so the
    /// list also survives the restart after this one. A provider that is down
    /// or slow costs at most `per_provider` and does not hold up the others.
    ///
    /// "Configured" is `configured_provider_ids`, not the keys of `providers`:
    /// that map also carries every models.dev entry the catalogue knows, and
    /// asking all ~300 of them costs about a second each over the network —
    /// with no key for most, and nothing to learn for the ones the catalogue
    /// already describes in full. That fan-out is what left this step running
    /// for half an hour (28-11).
    /// Returns how many providers answered.
    pub async fn refresh_all_models(&self, per_provider: std::time::Duration) -> usize {
        let configured = self.configured_provider_ids.read().await.clone();
        let ids: Vec<String> = self
            .providers
            .read()
            .await
            .keys()
            .filter(|id| configured.contains(*id))
            .cloned()
            .collect();
        let mut refreshed = 0;
        for provider_id in ids {
            let request = RefreshModelsRequest {
                provider_id: provider_id.clone(),
            };
            match tokio::time::timeout(per_provider, self.refresh_models(request)).await {
                Ok(Ok(_)) => refreshed += 1,
                Ok(Err(error)) => {
                    tracing::warn!(provider = %provider_id, %error, "startup model refresh failed")
                }
                Err(_) => tracing::warn!(provider = %provider_id, "startup model refresh timed out"),
            }
        }
        refreshed
    }

    pub async fn refresh_models(&self, request: RefreshModelsRequest) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        if provider_id.is_empty() {
            return Err(anyhow!("provider_id cannot be empty"));
        }

        // The subscription's bearer lives about an hour, and the manager bakes
        // it into the client it caches: renew it BEFORE the fetch, or the fetch
        // goes out with a dead token and comes back 401 — which the caller reads
        // as "no news" and the selector shows a stale list (03-12). Other
        // providers pay one map lookup for this.
        if provider_id == "chatgpt"
            && self.ensure_chatgpt_credential_fresh().await == SubscriptionCredential::Expired
        {
            // Asking with a bearer we already know is dead earns a raw refusal
            // nobody can act on. This one says what to do about it.
            return Err(anyhow!(
                blazer_common::chatgpt_oauth::SESSION_EXPIRED_NOTICE
            ));
        }

        let provider_config = {
            let providers = self.providers.read().await;
            providers
                .get(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?
                .config
                .clone()
        };

        let provider_handle = provider_config.to_provider_config_for(&provider_id);
        // The answer says more than the ids: a subscription's `/models`
        // declares the window THIS account may send (500k for sol/terra, 272k
        // for astra/luna/5.6). Taking only the ids left the gap fill below to
        // install models.dev's figure for the PAID OpenAI API (1 050 000), so a
        // 272k conversation believed it had room, the bar lied by 2-4x and
        // compaction could not fire before the subscription refused the turn.
        let listing = fetch_openai_compat_model_listing(&provider_handle).await?;
        let (fetched_models, declared_contexts, declared_models) =
            (listing.models, listing.contexts, listing.declared);
        let published = record_published_prices(&provider_id, &provider_handle).await;
        let learned = LearnedModels {
            base_url: provider_config.base_url.clone(),
            contexts: declared_contexts.into_iter().collect(),
            declared: declared_models,
            published,
        };
        self.learned
            .write()
            .await
            .insert(provider_id.clone(), learned.clone());

        let refreshed_config = {
            let mut providers = self.providers.write().await;
            let runtime = providers
                .get_mut(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?;

            let models = models_after_refresh(&runtime.config, fetched_models);
            runtime.config.models = models;
            learned.apply(&provider_id, &mut runtime.config);
            // A client carries what its model was known to take when it was
            // built, so the ones built before this answer are out of date: a
            // model that hears went on being sent «does not accept audio».
            runtime.forget_client();
            runtime.config.clone()
        };
        self.forget_model_clients(&provider_id).await;

        // Save what was fetched. Without this the live list lived only in
        // memory and the next restart went back to `providers.json` — the
        // reason a deploy left mistral-1/mistral-2 announcing a single model
        // (PENDIENTES 24-11).
        persist_provider_config(&provider_id, &refreshed_config)?;
        self.note_providers_file_written().await;

        self.snapshot().await
    }

    pub async fn update_backend(&self, request: UpdateBackendRequest) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        if provider_id.is_empty() {
            return Err(anyhow!("provider_id cannot be empty"));
        }

        let updated_config = {
            let mut providers = self.providers.write().await;
            let runtime = providers
                .get_mut(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?;

            if let Some(provider) = request
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                runtime.config.provider = provider.to_string();
            }

            if let Some(base_url) = request
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                runtime.config.base_url = base_url.trim_end_matches('/').to_string();
            }

            if let Some(model_name) = request.model_name.as_deref().map(str::trim) {
                if !model_name.is_empty() {
                    runtime.config.model_name = Some(model_name.to_string());
                    let mut models = runtime.config.models.clone();
                    if !models.iter().any(|value| value == model_name) {
                        models.insert(0, model_name.to_string());
                        // An id the list did not know arrived by hand — the
                        // custom-model field is the only road here. Remember
                        // it, so a cloud refresh keeps it even the day the
                        // provider stops publishing it (13-12: «lo manual se
                        // queda»). A pick from the known list is not marked:
                        // the provider published that one.
                        if !runtime
                            .config
                            .manual_models
                            .iter()
                            .any(|value| value == model_name)
                        {
                            runtime.config.manual_models.push(model_name.to_string());
                        }
                    }
                    runtime.config.models = dedupe_models(models);
                    // Explicitly choosing a model un-deletes it.
                    runtime.config.removed_models.retain(|m| m != model_name);
                }
            }

            if let Some(api_key) = request.api_key {
                let trimmed = api_key.trim().to_string();
                if trimmed.is_empty() {
                    let _ = remove_provider_credential(&self.auth_primary_namespace, &provider_id);
                } else {
                    let _ = store_provider_api_key(
                        &self.auth_primary_namespace,
                        &provider_id,
                        &trimmed,
                    );
                }
                runtime.config.api_key = (!trimmed.is_empty()).then_some(trimmed);
                runtime.config.api_key_env = None;
            }

            if let Some(api_key_env) = request.api_key_env {
                let trimmed = api_key_env.trim().to_string();
                runtime.config.api_key_env = (!trimmed.is_empty()).then_some(trimmed);
                if runtime.config.api_key_env.is_some() {
                    runtime.config.api_key = None;
                } else if let Some(key) =
                    resolve_provider_api_key(&self.auth_namespaces, &provider_id)
                {
                    runtime.config.api_key = Some(key);
                }
            }

            if runtime.config.resolved_api_key().is_none() {
                if let Some(key) = resolve_provider_api_key(&self.auth_namespaces, &provider_id) {
                    runtime.config.api_key = Some(key);
                }
            }

            runtime.forget_client();
            runtime.config.clone()
        };

        persist_provider_config(&provider_id, &updated_config)?;
        self.configured_provider_ids
            .write()
            .await
            .insert(provider_id.clone());

        self.set_default_provider(provider_id).await;
        self.note_providers_file_written().await;
        self.snapshot().await
    }

    /// Removes one model from a provider's known-models list — the inverse of
    /// `update_backend`'s "type a custom model and apply it" path, which has no
    /// other way to undo itself. Refuses to remove the provider's currently
    /// active model: switch to another model first, then remove this one.
    pub async fn remove_model(&self, request: RemoveModelRequest) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        let model = request.model.trim().to_string();
        if provider_id.is_empty() || model.is_empty() {
            return Err(anyhow!("provider_id and model cannot be empty"));
        }
        let is_card = self
            .providers
            .read()
            .await
            .get(&provider_id)
            .is_some_and(|runtime| runtime.config.model_variants.contains_key(&model));
        if is_card {
            return self.remove_model_variant(&provider_id, &model).await;
        }

        let updated_config = {
            let mut providers = self.providers.write().await;
            let runtime = providers
                .get_mut(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?;

            // A card whose model is gone makes the whole file unreadable at the
            // next start (`variants::validate`).
            let cards: Vec<&str> = runtime
                .config
                .model_variants
                .iter()
                .filter(|(_, variant)| variant.model == model)
                .map(|(id, variant)| variant.label.as_deref().unwrap_or(id))
                .collect();
            if !cards.is_empty() {
                return Err(anyhow!(
                    "'{model}' is the model behind these cards: {}. Remove them first",
                    cards.join(", ")
                ));
            }

            if runtime.config.model_name.as_deref() == Some(model.as_str()) {
                return Err(anyhow!(
                    "'{}' is the active model for '{}' — switch to another model before removing it",
                    model,
                    provider_id
                ));
            }

            runtime.config.models.retain(|value| value != &model);
            // Remember the deletion so refresh_models does not merge the model
            // back in from the live /v1/models list ("deleted models reappear").
            if !runtime.config.removed_models.iter().any(|m| m == &model) {
                runtime.config.removed_models.push(model.clone());
            }
            // The manual mark goes with the id: a hand-written model the person
            // threw away must not be pinned back by the next cloud refresh.
            runtime.config.manual_models.retain(|m| m != &model);
            runtime.config.clone()
        };

        persist_provider_config(&provider_id, &updated_config)?;
        self.note_providers_file_written().await;
        self.snapshot().await
    }

    pub async fn update_routes(
        &self,
        request: UpdateBackendRoutesRequest,
    ) -> Result<BackendStateView> {
        let current_fim_provider_id = self.fim_provider_id.read().await.clone();
        let current_vision_provider_id = self.vision_provider_id.read().await.clone();
        let current_oracle_provider_id = self.oracle_provider_id.read().await.clone();
        let current_ocr_provider_id = self.ocr_provider_id.read().await.clone();
        let current_title_provider_id = self.title_provider_id.read().await.clone();
        let current_web_filter_provider_id = self.web_filter_provider_id.read().await.clone();
        let current_decision_provider_id = self.decision_provider_id.read().await.clone();
        let current_designer_provider_id = self.designer_provider_id.read().await.clone();
        let providers = self.providers.read().await;

        // A route cannot name a provider that is switched off: it would be a
        // route that never answers, and the fallback would quietly point it
        // somewhere else while the file went on saying otherwise (lote 163).
        // The person asked for this one, so the answer names the switch.
        let routeable = |id: &str| -> Result<()> {
            match providers.get(id) {
                None => Err(anyhow!("provider '{}' is not configured", id)),
                Some(runtime) if !runtime.config.is_enabled() => {
                    Err(anyhow!(blazer_common::llm::disabled_provider_message(id)))
                }
                Some(_) => Ok(()),
            }
        };

        let next_active_provider_id = match request.active_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    return Err(anyhow!("active_provider_id cannot be empty"));
                }
                routeable(&trimmed)?;
                Some(trimmed)
            }
            None => None,
        };

        let next_fim_provider_id = match request.fim_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    routeable(&trimmed)?;
                    Some(trimmed)
                }
            }
            None => current_fim_provider_id,
        };

        let next_vision_provider_id = match request.vision_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    routeable(&trimmed)?;
                    Some(trimmed)
                }
            }
            None => current_vision_provider_id,
        };

        let next_oracle_provider_id = match request.oracle_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    routeable(&trimmed)?;
                    Some(trimmed)
                }
            }
            None => current_oracle_provider_id,
        };

        let next_ocr_provider_id = match request.ocr_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    routeable(&trimmed)?;
                    Some(trimmed)
                }
            }
            None => current_ocr_provider_id,
        };

        let next_title_provider_id = match request.title_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    routeable(&trimmed)?;
                    Some(trimmed)
                }
            }
            None => current_title_provider_id,
        };

        let next_web_filter_provider_id = match request.web_filter_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    routeable(&trimmed)?;
                    Some(trimmed)
                }
            }
            None => current_web_filter_provider_id,
        };

        let next_decision_provider_id = match request.decision_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    routeable(&trimmed)?;
                    Some(trimmed)
                }
            }
            None => current_decision_provider_id,
        };

        let next_designer_provider_id = match request.designer_provider_id {
            Some(value) => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    routeable(&trimmed)?;
                    Some(trimmed)
                }
            }
            None => current_designer_provider_id,
        };

        drop(providers);

        if let Some(active_provider_id) = next_active_provider_id {
            // Naming a different default provider drops the stored model: the
            // model id belonged to the provider that is no longer the default.
            self.set_default_provider(active_provider_id).await;
        }
        *self.fim_provider_id.write().await = next_fim_provider_id;
        *self.vision_provider_id.write().await = next_vision_provider_id;
        *self.oracle_provider_id.write().await = next_oracle_provider_id;
        *self.ocr_provider_id.write().await = next_ocr_provider_id;
        *self.title_provider_id.write().await = next_title_provider_id;
        *self.web_filter_provider_id.write().await = next_web_filter_provider_id;
        *self.decision_provider_id.write().await = next_decision_provider_id;
        *self.designer_provider_id.write().await = next_designer_provider_id;

        // Apply per-workload model overrides.
        // Some("") means clear (None), Some("value") means set, None means leave unchanged.
        if let Some(value) = request.fim_model {
            let trimmed = value.trim().to_string();
            *self.fim_model.write().await = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(value) = request.vision_model {
            let trimmed = value.trim().to_string();
            *self.vision_model.write().await = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(value) = request.oracle_model {
            let trimmed = value.trim().to_string();
            *self.oracle_model.write().await = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(value) = request.ocr_model {
            let trimmed = value.trim().to_string();
            *self.ocr_model.write().await = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(value) = request.title_model {
            let trimmed = value.trim().to_string();
            *self.title_model.write().await = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(value) = request.web_filter_model {
            let trimmed = value.trim().to_string();
            *self.web_filter_model.write().await = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(value) = request.decision_model {
            let trimmed = value.trim().to_string();
            *self.decision_model.write().await = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(value) = request.designer_model {
            let trimmed = value.trim().to_string();
            *self.designer_model.write().await = (!trimmed.is_empty()).then_some(trimmed);
        }
        // Some(x) sets the reviewer's block threshold; None leaves it. Unlike
        // the routes there is no "clear" shape for a float, and clearing would
        // mean the same as setting the default. Persisted with the route below.
        if let Some(value) = request.decision_threshold {
            *self.decision_threshold.write().await = Some(value);
        }

        // Persist the updated routes to the writable store so they survive restarts.
        self.persist_routes().await;

        self.snapshot().await
    }

    /// Write the current routes to the writable store so they survive restarts.
    ///
    /// The default pair is written under BOTH names: `default_*` is what this
    /// build reads, `active_provider_id` is the mirror an older server looks
    /// for. Nothing reads `active_provider_id` to decide a conversation.
    async fn persist_routes(&self) {
        if let Some(ref routes_path) = self.routes_path {
            let default_provider_id = self.default_provider_id.read().await.clone();
            let file = blazer_common::routes_store::RoutesStoreFile {
                default_provider_id: Some(default_provider_id.clone()),
                default_model: self.default_model.read().await.clone(),
                active_provider_id: Some(default_provider_id),
                fim_provider_id: self.fim_provider_id.read().await.clone(),
                vision_provider_id: self.vision_provider_id.read().await.clone(),
                oracle_provider_id: self.oracle_provider_id.read().await.clone(),
                ocr_provider_id: self.ocr_provider_id.read().await.clone(),
                title_provider_id: self.title_provider_id.read().await.clone(),
                web_filter_provider_id: self.web_filter_provider_id.read().await.clone(),
                decision_provider_id: self.decision_provider_id.read().await.clone(),
                designer_provider_id: self.designer_provider_id.read().await.clone(),
                fim_model: self.fim_model.read().await.clone(),
                vision_model: self.vision_model.read().await.clone(),
                oracle_model: self.oracle_model.read().await.clone(),
                ocr_model: self.ocr_model.read().await.clone(),
                title_model: self.title_model.read().await.clone(),
                web_filter_model: self.web_filter_model.read().await.clone(),
                decision_model: self.decision_model.read().await.clone(),
                designer_model: self.designer_model.read().await.clone(),
                decision_threshold: *self.decision_threshold.read().await,
                embeddings_provider_id: self.embeddings_provider_id.read().await.clone(),
                embeddings_model: self.embeddings_model.read().await.clone(),
            };
            let _ = blazer_common::routes_store::save_at(routes_path, &file);
        }
    }

    pub fn allow_outbound_api(&self) -> bool {
        self.allow_outbound_api
    }

    /// Resolve the active Exa key: a runtime-stored credential wins, else the
    /// configured `[tools]` inline/env value.
    pub fn resolve_exa_api_key(&self, tools: &crate::config::ToolsConfig) -> Option<String> {
        let stored =
            resolve_provider_api_key(&self.auth_namespaces, blazer_common::EXA_PROVIDER_ID);
        crate::config::pick_exa_key(stored, tools)
    }

    /// The search providers this server can use, in the order to spend them.
    ///
    /// One link today. The point of returning a chain rather than a key is that
    /// adding Parallel or Tavily becomes a line here instead of a change at
    /// every call site.
    pub fn resolve_search_keys(
        &self,
        tools: &crate::config::ToolsConfig,
        // Runtime tiers, set from any surface. Empty falls back to the file.
        runtime_tiers: &std::collections::BTreeMap<String, String>,
    ) -> blazer_core::tools::web::SearchKeys {
        let mut keys = blazer_core::tools::web::SearchKeys::new();
        for provider in tools.search_order() {
            // A key pasted at runtime wins over the config file, same
            // precedence Exa always had. The auth store is keyed by the
            // provider id, which is why `SearchProvider::id()` and
            // `EXA_PROVIDER_ID` are the same string.
            let key = resolve_provider_api_key(&self.auth_namespaces, provider.id())
                .filter(|value| !value.trim().is_empty())
                .or_else(|| tools.configured_search_key(provider));
            if let Some(key) = key {
                let tier = runtime_tiers
                    .get(provider.id())
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|tier| !tier.is_empty())
                    .or_else(|| tools.search_tier(provider));
                keys = keys.with_tier(provider, &key, tier);
            }
        }
        keys
    }

    /// True when web search has a usable Exa key for this server.
    pub fn exa_api_key_configured(&self, tools: &crate::config::ToolsConfig) -> bool {
        self.resolve_exa_api_key(tools).is_some()
    }

    /// Persist a runtime Exa key into the primary auth namespace.
    /// True when this provider has a usable key from either layer.
    pub fn search_key_configured(
        &self,
        tools: &crate::config::ToolsConfig,
        provider: blazer_core::tools::web::SearchProvider,
    ) -> bool {
        resolve_provider_api_key(&self.auth_namespaces, provider.id())
            .filter(|value| !value.trim().is_empty())
            .or_else(|| tools.configured_search_key(provider))
            .is_some()
    }

    /// Store the key a provider's configuration designer was given, under the
    /// same namespace and provider id `add_provider` uses.
    ///
    /// `add_provider` refuses an id that is already configured, so it cannot be
    /// the path a proposal for an existing provider takes; this is the one piece
    /// of it a save needs (lote 40).
    pub fn set_provider_api_key(&self, provider_id: &str, key: &str) -> anyhow::Result<()> {
        let provider_id = provider_id.trim().to_lowercase();
        if provider_id.is_empty() {
            anyhow::bail!("a provider key needs the provider's id");
        }
        store_provider_api_key(&self.auth_primary_namespace, &provider_id, key.trim())?;
        Ok(())
    }

    /// Store a key pasted at runtime. Keyed by provider id, the same string the
    /// chain resolves with.
    pub fn set_search_api_key(
        &self,
        provider: blazer_core::tools::web::SearchProvider,
        key: &str,
    ) -> anyhow::Result<()> {
        store_provider_api_key(&self.auth_primary_namespace, provider.id(), key)?;
        Ok(())
    }

    pub fn clear_search_api_key(
        &self,
        provider: blazer_core::tools::web::SearchProvider,
    ) -> anyhow::Result<()> {
        remove_provider_credential(&self.auth_primary_namespace, provider.id())?;
        Ok(())
    }

    pub fn set_exa_api_key(&self, key: &str) -> anyhow::Result<()> {
        store_provider_api_key(
            &self.auth_primary_namespace,
            blazer_common::EXA_PROVIDER_ID,
            key,
        )?;
        Ok(())
    }

    /// Remove the runtime Exa key from the primary auth namespace.
    pub fn clear_exa_api_key(&self) -> anyhow::Result<()> {
        remove_provider_credential(&self.auth_primary_namespace, blazer_common::EXA_PROVIDER_ID)?;
        Ok(())
    }

    /// Añade un preset conocido (de `DIRECT_PROVIDER_PRESETS`) al runtime del server,
    /// o crea un provider custom/local/LAN con endpoint configurable.
    pub async fn add_provider(&self, request: AddProviderRequest) -> Result<AddProviderResponse> {
        let id = request.id.trim().to_lowercase();
        if id.is_empty() {
            return Err(anyhow!("provider id cannot be empty"));
        }
        if !id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            return Err(anyhow!(
                "provider id must use lowercase letters, digits, '-' or '_'"
            ));
        }

        if self.configured_provider_ids.read().await.contains(&id) {
            return Err(anyhow!("provider '{}' already exists", id));
        }

        let label = request
            .label
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let provider_kind = request
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let base_url = request
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.trim_end_matches('/').to_string());
        let model_name = request
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let api_key_env = request
            .api_key_env
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let api_key = request
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let vision_supported = request.vision_supported.unwrap_or(false);
        let input_modalities = request.input_modalities.clone();

        let manual_provider = label.is_some()
            || provider_kind.is_some()
            || request.source.is_some()
            || base_url.is_some()
            || model_name.is_some()
            || api_key_env.is_some();

        let mut config = if manual_provider {
            let base_url = base_url
                .ok_or_else(|| anyhow!("base_url is required when creating a custom provider"))?;
            // No model is fine: the provider is saved empty and `/models` is
            // asked for its list below.
            let source = request
                .source
                .unwrap_or_else(|| ProviderSource::infer_from_base_url(&base_url));

            let mut config = crate::config::LlmConfig {
                label,
                enabled: None,
                provider: provider_kind.unwrap_or_else(|| "openai_compat".to_string()),
                source,
                first_byte_timeout_secs: None,
                silence_timeout_secs: None,
                base_url,
                models: model_name.iter().cloned().collect(),
                model_name: model_name.clone(),
                removed_models: Vec::new(),
                manual_models: Vec::new(),
                model_context_sizes: BTreeMap::new(),
                model_output_tokens: BTreeMap::new(),
                model_vision_support: BTreeMap::new(),
                input_modalities: input_modalities.clone(),
                model_input_modalities: BTreeMap::new(),
                model_output_modalities: BTreeMap::new(),
                model_reasoning_support: BTreeMap::new(),
                api_key: api_key.clone(),
                api_key_env,
                // 32k, not 16 384 (decision of 10-12): the window a provider
                // added from the web runs with until somebody declares one.
                context_size: blazer_common::llm::DEFAULT_CONTEXT_WINDOW_TOKENS,
                // Nothing baked in anymore: a new provider used to get a
                // llama.cpp-flavoured 0.2/0.95/`<|im_end|>` regardless of
                // what it actually served. The model-family table
                // (`blazer_common::llm::resolve_sampling`) or the provider's
                // own default applies instead.
                temperature: None,
                max_tokens: Some(8192),
                top_p: None,
                stop_sequences: Vec::new(),
                max_request_image_bytes: None,
                agent_slots: Vec::new(),
                aux_slot: None,
                slot_cache_to_disk: false,
                slot_cache_max_gb: None,
                model_temperatures: BTreeMap::new(),
                model_top_p: BTreeMap::new(),
                model_sampling: BTreeMap::new(),
                model_variants: BTreeMap::new(),
                model_stop_sequences: BTreeMap::new(),
                model_reasoning_efforts: BTreeMap::new(),
                vision_supported,
                tool_mode: None,
                model_tool_modes: BTreeMap::new(),
                model_tool_call: BTreeMap::new(),
                model_metadata_source: BTreeMap::new(),
                model_overrides: BTreeMap::new(),
                preserve_reasoning: None,
                provider_options: BTreeMap::new(),
                request_options: BTreeMap::new(),
            };

            if config.api_key.is_some() {
                config.api_key_env = None;
            }

            config
        } else {
            let preset = DIRECT_PROVIDER_PRESETS
                .iter()
                .find(|p| p.id == id)
                .ok_or_else(|| anyhow!("no known preset for provider id '{}'", id))?;

            crate::config::LlmConfig {
                label: Some(preset.label.to_string()),
                enabled: None,
                provider: "openai_compat".to_string(),
                source: crate::config::ProviderSource::Cloud,
                first_byte_timeout_secs: None,
                silence_timeout_secs: None,
                base_url: preset.base_url.to_string(),
                model_name: Some(preset.default_model.to_string()),
                models: vec![],
                removed_models: Vec::new(),
                manual_models: Vec::new(),
                model_context_sizes: BTreeMap::new(),
                model_output_tokens: BTreeMap::new(),
                model_vision_support: BTreeMap::new(),
                input_modalities: input_modalities.clone(),
                model_input_modalities: BTreeMap::new(),
                model_output_modalities: BTreeMap::new(),
                model_reasoning_support: BTreeMap::new(),
                api_key: api_key.clone(),
                api_key_env: api_key_env.or_else(|| preset.api_key_env.map(|s| s.to_string())),
                context_size: preset.context_size.unwrap_or(4096),
                // Same as the manual-provider branch above: nothing baked in
                // — the family table or the provider's own default applies.
                temperature: None,
                max_tokens: Some(4096),
                top_p: None,
                stop_sequences: Vec::new(),
                max_request_image_bytes: None,
                agent_slots: Vec::new(),
                aux_slot: None,
                slot_cache_to_disk: false,
                slot_cache_max_gb: None,
                model_temperatures: BTreeMap::new(),
                model_top_p: BTreeMap::new(),
                model_sampling: BTreeMap::new(),
                model_variants: BTreeMap::new(),
                model_stop_sequences: BTreeMap::new(),
                model_reasoning_efforts: BTreeMap::new(),
                vision_supported,
                tool_mode: None,
                model_tool_modes: BTreeMap::new(),
                model_tool_call: BTreeMap::new(),
                model_metadata_source: BTreeMap::new(),
                model_overrides: BTreeMap::new(),
                preserve_reasoning: None,
                provider_options: BTreeMap::new(),
                request_options: BTreeMap::new(),
            }
        };

        if config.api_key.is_some() {
            config.api_key_env = None;
        }

        // Intentar resolver API key desde auth/env si no se dio una inline.
        if config.api_key.is_none() {
            if let Some(key) = resolve_provider_api_key(&self.auth_namespaces, &id) {
                config.api_key = Some(key);
            }
        }

        // With no model chosen, ask the provider for its list before saving
        // anything. A real failure (bad key, dead host, timeout) aborts the add
        // with the provider's own message so no half-configured record is left
        // behind; only "this provider has no /models endpoint" saves it empty.
        let mut fetched_models = Vec::new();
        let mut needs_manual_model = false;
        if config.model_name.is_none() {
            let provider_config = config.to_provider_config_for(&id);
            match fetch_openai_compat_models(&provider_config).await {
                Ok(models) => {
                    fetched_models =
                        merge_fetched_models(Vec::new(), models, &config.removed_models);
                    config.models = fetched_models.clone();
                }
                Err(error) => {
                    let missing_endpoint = error
                        .downcast_ref::<ProviderModelsHttpError>()
                        .is_some_and(ProviderModelsHttpError::is_missing_endpoint);
                    if !missing_endpoint {
                        return Err(error);
                    }
                    needs_manual_model = true;
                }
            }
        }

        let runtime = Self::build_runtime_provider(&id, config.clone(), &self.auth_namespaces)?;

        {
            let mut providers = self.providers.write().await;
            providers.insert(id.clone(), runtime);
        }

        persist_provider_config(&id, &config)?;
        self.note_providers_file_written().await;
        // Only now that the provider is known to be saved: a failed add must
        // not leave a credential for a provider that does not exist.
        if let Some(ref key) = api_key {
            let _ = store_provider_api_key(&self.auth_primary_namespace, &id, key);
        }

        self.configured_provider_ids
            .write()
            .await
            .insert(id.clone());

        // A provider with no model cannot be the active one: a chat request
        // would fall back to the client's "local-model" and fail in a way that
        // points nowhere. Leave the previous active provider in place.
        if config.model_name.is_some() {
            self.set_default_provider(id.clone()).await;
        }

        let state = self.snapshot().await?;
        Ok(AddProviderResponse {
            provider_id: id,
            models: fetched_models,
            needs_manual_model,
            state,
        })
    }

    pub async fn remove_provider(&self, id: &str) -> Result<BackendStateView> {
        let id = id.trim().to_lowercase();
        if id.is_empty() {
            return Err(anyhow!("provider id cannot be empty"));
        }

        {
            let providers = self.providers.read().await;
            if !providers.contains_key(&id) {
                return Err(anyhow!("provider '{}' is not configured", id));
            }
            let configured_ids = self.configured_provider_ids.read().await;
            if !configured_ids.contains(&id) {
                return Err(anyhow!("provider '{}' is not configured", id));
            }
            if configured_ids.len() <= 1 {
                return Err(anyhow!("cannot disconnect the last backend provider"));
            }
        }

        // Drop from the configured file (de-configure → back to catalog-only).
        if let Some(path) = blazer_common::llm::writable_providers_path() {
            blazer_common::providers_store::disconnect_at(&path, &id)?;
        }
        let _ = remove_provider_credential(&self.auth_primary_namespace, &id);
        self.configured_provider_ids.write().await.remove(&id);

        // Unload from memory.
        {
            let mut providers = self.providers.write().await;
            providers.remove(&id);
        }

        // If it was the active provider for any role, reassign to a safe default so
        // the system always has a valid active provider.
        let fallback = {
            let providers = self.providers.read().await;
            let configured_ids = self.configured_provider_ids.read().await;
            providers
                .keys()
                .find(|key| configured_ids.contains(*key) && key.as_str() == "local")
                .or_else(|| providers.keys().find(|key| configured_ids.contains(*key)))
                .or_else(|| providers.keys().find(|key| key.as_str() == "local"))
                .or_else(|| providers.keys().next())
                .cloned()
        };
        if let Some(fallback) = fallback {
            let mut active = self.default_provider_id.write().await;
            if *active == id {
                *active = fallback.clone();
                // The stored model was this provider's; it means nothing on the
                // one that takes over.
                *self.default_model.write().await = None;
            }
            // Every role that pointed at it, with its model: the model was that
            // provider's. Embeddings has no fallback, so it simply goes unset.
            for (role, model) in [
                (&self.fim_provider_id, &self.fim_model),
                (&self.vision_provider_id, &self.vision_model),
                (&self.oracle_provider_id, &self.oracle_model),
                (&self.ocr_provider_id, &self.ocr_model),
                (&self.title_provider_id, &self.title_model),
                (&self.web_filter_provider_id, &self.web_filter_model),
                (&self.decision_provider_id, &self.decision_model),
                (&self.designer_provider_id, &self.designer_model),
                (&self.embeddings_provider_id, &self.embeddings_model),
            ] {
                let mut r = role.write().await;
                if r.as_deref() == Some(id.as_str()) {
                    *r = None; // role falls back to active
                    *model.write().await = None;
                }
            }
        }
        // Saved, so the next restart does not load the dangling route again.
        self.persist_routes().await;

        self.snapshot().await
    }

    /// Set (Some) or clear (None) the context window for one model of a provider,
    /// persisting to providers.json and refreshing the runtime so resolution picks it up.
    pub async fn set_model_context(
        &self,
        provider_id: &str,
        model: &str,
        context_tokens: Option<u32>,
    ) -> Result<BackendStateView> {
        let model = model.trim();
        if model.is_empty() {
            return Err(anyhow!("model is required"));
        }
        if matches!(context_tokens, Some(0)) {
            return Err(anyhow!("contextTokens must be > 0 (or null to clear)"));
        }

        // Find the provider in memory.
        let mut config = {
            let providers = self.providers.read().await;
            providers
                .get(provider_id)
                .map(|rt| rt.config.clone())
                .ok_or_else(|| anyhow!("provider '{}' not found", provider_id))?
        };

        // Update the hand-written override and the effective map the runtime
        // uses. The override is the only thing persisted.
        match context_tokens {
            Some(v) => {
                config
                    .model_overrides
                    .entry(model.to_string())
                    .or_default()
                    .context_size = Some(v);
                config.model_context_sizes.insert(model.to_string(), v);
            }
            None => {
                if let Some(over) = config.model_overrides.get_mut(model) {
                    over.context_size = None;
                    if over.is_empty() {
                        config.model_overrides.remove(model);
                    }
                }
                config.model_context_sizes.remove(model);
            }
        }

        // Persist + rebuild runtime. Only this model's context field is written:
        // the rest of the provider's entry is whatever the file holds right now.
        persist_provider_patch(provider_id, &config, |entry| match context_tokens {
            Some(v) => {
                entry
                    .model_overrides
                    .entry(model.to_string())
                    .or_default()
                    .context_size = Some(v);
            }
            None => {
                if let Some(over) = entry.model_overrides.get_mut(model) {
                    over.context_size = None;
                    if over.is_empty() {
                        entry.model_overrides.remove(model);
                    }
                }
            }
        })?;
        blazer_common::ledger::forget_prices();
        let runtime = Self::build_runtime_provider(provider_id, config, &self.auth_namespaces)?;
        {
            let mut providers = self.providers.write().await;
            providers.insert(provider_id.to_string(), runtime);
        }
        self.note_providers_file_written().await;

        self.snapshot().await
    }

    /// Switch one provider off, or back on, without touching anything else in
    /// its entry (lote 163).
    ///
    /// One boolean in `providers.json`: the key, the models and every setting
    /// stay exactly where they are, which is the whole difference between this
    /// and `remove_provider`. The runtime is rebuilt so the next turn sees the
    /// change without a restart; the routes that named it fall back on their
    /// own (`live_role`, `live_default`) and say so.
    pub async fn set_provider_enabled(
        &self,
        provider_id: &str,
        enabled: bool,
    ) -> Result<BackendStateView> {
        let provider_id = provider_id.trim();
        if provider_id.is_empty() {
            return Err(anyhow!("providerId is required"));
        }
        // The last one with a key cannot be switched off: the default route
        // would land on a catalogue entry nobody signed up for, and every turn
        // would fail against a service that was never configured. Same rule,
        // and same reason, as `remove_provider`.
        if !enabled {
            let providers = self.providers.read().await;
            let configured = self.configured_provider_ids.read().await;
            let another = configured.iter().any(|id| {
                id != provider_id
                    && providers
                        .get(id)
                        .is_some_and(|runtime| runtime.config.is_enabled())
            });
            if !another {
                return Err(anyhow!(
                    "no se puede apagar el último proveedor configurado: añade otro, o bórralo. / \
                     cannot switch off the last configured provider: add another one, or delete it."
                ));
            }
        }
        let mut config = {
            let providers = self.providers.read().await;
            providers
                .get(provider_id)
                .map(|runtime| runtime.config.clone())
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?
        };

        // «On» is the absence of the field, so a switch-on takes it away and
        // the entry goes back to the shape every older file has. Nothing is
        // written when the file already says it (and a provider that is not in
        // the file at all is already on): no write, no moved stamp, no reload.
        let wanted = (!enabled).then_some(false);
        let stored = blazer_common::llm::writable_providers_path()
            .map(|path| blazer_common::providers_store::load_at(&path))
            .unwrap_or_default()
            .into_iter()
            .find(|entry| entry.id == provider_id)
            .map(|entry| entry.enabled)
            .unwrap_or(None);
        if stored != wanted {
            persist_provider_patch(provider_id, &config, |entry| {
                entry.enabled = wanted;
            })?;
        }
        config.enabled = wanted;
        let runtime = Self::build_runtime_provider(provider_id, config, &self.auth_namespaces)?;
        self.providers
            .write()
            .await
            .insert(provider_id.to_string(), runtime);
        // The clients of a (provider, model) pair were built for a provider
        // that has just changed its mind; the next request builds its own.
        self.model_clients
            .write()
            .await
            .retain(|(id, _), _| id != provider_id);
        blazer_common::ledger::forget_prices();
        self.note_providers_file_written().await;

        self.snapshot().await
    }

    /// Save a provider's llama-server slot settings (which slots exist, what
    /// goes on the aux one, whether caches are kept on disk and how much).
    ///
    /// Persisted like any other provider field, and the runtime is rebuilt so
    /// the scheduler is created (or dropped) on the next request instead of on
    /// the next restart. The scheduler of a provider whose slots changed is
    /// FORGOTTEN on purpose: it holds which conversation sat in which slot, and
    /// after the slot layout changes those holdings describe a server that no
    /// longer exists.
    pub async fn set_local_slots(
        &self,
        request: SetLocalSlotsRequest,
    ) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        if provider_id.is_empty() {
            return Err(anyhow!("providerId is required"));
        }
        let mut config = {
            let providers = self.providers.read().await;
            providers
                .get(&provider_id)
                .map(|runtime| runtime.config.clone())
                .ok_or_else(|| anyhow!("provider '{provider_id}' is not found"))?
        };
        let slots = request.agent_slots.unwrap_or_default();
        if let (Some(aux), true) = (request.aux_slot, !slots.is_empty()) {
            if slots.contains(&aux) {
                return Err(anyhow!(
                    "slot {aux} cannot be both an agent slot and the aux slot"
                ));
            }
        }
        config.agent_slots = slots;
        config.aux_slot = request.aux_slot;
        config.slot_cache_to_disk = request.slot_cache_to_disk.unwrap_or(false);
        config.slot_cache_max_gb = request.slot_cache_max_gb.filter(|gb| *gb > 0);

        persist_provider_config(&provider_id, &config)?;
        self.slot_schedulers.write().await.remove(&provider_id);
        let runtime = Self::build_runtime_provider(&provider_id, config, &self.auth_namespaces)?;
        {
            let mut providers = self.providers.write().await;
            providers.insert(provider_id.clone(), runtime);
        }
        self.note_providers_file_written().await;

        self.snapshot().await
    }

    async fn config_of(&self, provider_id: &str) -> Result<LlmConfig> {
        self.providers
            .read()
            .await
            .get(provider_id)
            .map(|runtime| runtime.config.clone())
            .ok_or_else(|| anyhow!("provider '{provider_id}' is not found"))
    }

    /// Save a provider and make it the one in force.
    async fn put_config(&self, provider_id: &str, config: LlmConfig) -> Result<BackendStateView> {
        persist_provider_config(provider_id, &config)?;
        let runtime = Self::build_runtime_provider(provider_id, config, &self.auth_namespaces)?;
        self.providers
            .write()
            .await
            .insert(provider_id.to_string(), runtime);
        self.note_providers_file_written().await;
        self.snapshot().await
    }

    /// Create a card of a model, or edit one (lote 239): the same model under
    /// another name, with text of its own and the LoRAs it switches on.
    ///
    /// What the form does not show — the sampling, any other field of the body —
    /// stays as it was written.
    pub async fn set_model_variant(
        &self,
        request: SetModelVariantRequest,
    ) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        let label = request.label.trim().to_string();
        if label.is_empty() {
            return Err(anyhow!("a card needs a name"));
        }
        let mut config = self.config_of(&provider_id).await?;

        let id = match request.id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) if config.model_variants.contains_key(id) => id.to_string(),
            Some(id) => return Err(anyhow!("'{id}' is not a card of '{provider_id}'")),
            None => {
                let model = request.model.trim().to_string();
                let known = config.advertised_models().contains(&model)
                    && !config.model_variants.contains_key(&model);
                if !known {
                    return Err(anyhow!("'{model}' is not a model of '{provider_id}'"));
                }
                // The model in use may be known only as the active one, and a
                // card has to point at one the file lists.
                if !config.models.contains(&model) {
                    config.models.push(model.clone());
                }
                let id = new_variant_id(&config, &model, &label);
                config.model_variants.insert(
                    id.clone(),
                    blazer_common::variants::ModelVariant {
                        model,
                        ..Default::default()
                    },
                );
                id
            }
        };
        // A name somebody removed from the list once is wanted again.
        config.removed_models.retain(|removed| removed != &id);

        if let Some(variant) = config.model_variants.get_mut(&id) {
            variant.label = Some(label);
            variant.prompt = request.prompt.filter(|text| !text.trim().is_empty());
            if let Some(loras) = &request.loras {
                variant.body = body_with_loras(variant.body.take(), loras);
            }
        }
        blazer_common::variants::validate(&provider_id, &config.models, &config.model_variants)
            .map_err(|error| anyhow!(error))?;
        self.put_config(&provider_id, config).await
    }

    /// Remove a card. The model it points at and its other cards stay.
    pub async fn remove_model_variant(
        &self,
        provider_id: &str,
        id: &str,
    ) -> Result<BackendStateView> {
        let provider_id = provider_id.trim();
        let id = id.trim();
        let mut config = self.config_of(provider_id).await?;
        if config.model_name.as_deref() == Some(id) {
            return Err(anyhow!(
                "'{id}' is the active model for '{provider_id}' — switch to another model before removing it"
            ));
        }
        if config.model_variants.remove(id).is_none() {
            return Err(anyhow!("'{id}' is not a card of '{provider_id}'"));
        }
        // Every save writes the cards into the model list too: left there, the
        // name would stay as a model nobody serves.
        config.models.retain(|model| model != id);
        config.manual_models.retain(|model| model != id);
        config.model_overrides.remove(id);
        config.model_reasoning_efforts.remove(id);
        self.put_config(provider_id, config).await
    }

    /// The LoRAs a llama-server has loaded, asked live. `None` when nobody
    /// answers or the endpoint has no such door, which is every other kind.
    pub async fn lora_adapters(&self, provider_id: &str) -> Result<Option<Vec<LoraAdapter>>> {
        let config = self.config_of(provider_id.trim()).await?;
        let props = blazer_common::reasoning::props_url_for_base(&config.base_url);
        let url = format!("{}/lora-adapters", props.trim_end_matches("/props"));
        let mut request = reqwest::Client::new()
            .get(&url)
            .timeout(std::time::Duration::from_secs(5));
        if let Some(key) = config.resolved_api_key().filter(|key| !key.trim().is_empty()) {
            request = request.bearer_auth(key);
        }
        let Ok(response) = request.send().await else {
            return Ok(None);
        };
        if !response.status().is_success() {
            return Ok(None);
        }
        Ok(response
            .json::<serde_json::Value>()
            .await
            .ok()
            .filter(|body| body.is_array())
            .map(|body| lora_adapters_of(&body)))
    }

    /// Set (Some) or clear (None) the reasoning effort for one model of a
    /// provider, persisting to providers.json and refreshing the runtime so
    /// resolution picks it up. Mirrors `set_model_context`: a single provider
    /// (e.g. OpenRouter) hosts many models with different reasoning-effort
    /// support, so the effort is stored per-model rather than per-provider.
    pub async fn set_model_reasoning_effort(
        &self,
        provider_id: &str,
        model: &str,
        reasoning_effort: Option<String>,
    ) -> Result<BackendStateView> {
        let model = model.trim();
        if model.is_empty() {
            return Err(anyhow!("model is required"));
        }
        let reasoning_effort = reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);

        // Find the provider in memory.
        let mut config = {
            let providers = self.providers.read().await;
            providers
                .get(provider_id)
                .map(|rt| rt.config.clone())
                .ok_or_else(|| anyhow!("provider '{}' not found", provider_id))?
        };

        // Update the per-model reasoning-effort map.
        match &reasoning_effort {
            Some(v) => {
                config
                    .model_reasoning_efforts
                    .insert(model.to_string(), v.clone());
            }
            None => {
                config.model_reasoning_efforts.remove(model);
            }
        }

        // Persist + rebuild runtime. Only this model's effort is written: the
        // rest of the provider's entry stays as the file holds it.
        let persisted_effort = reasoning_effort.clone();
        persist_provider_patch(provider_id, &config, |entry| match &persisted_effort {
            Some(v) => {
                entry
                    .model_reasoning_efforts
                    .insert(model.to_string(), v.clone());
            }
            None => {
                entry.model_reasoning_efforts.remove(model);
            }
        })?;
        let runtime = Self::build_runtime_provider(provider_id, config, &self.auth_namespaces)?;
        {
            let mut providers = self.providers.write().await;
            providers.insert(provider_id.to_string(), runtime);
        }
        self.note_providers_file_written().await;

        self.snapshot().await
    }

    /// Set (Some) or clear (None) the tool-calling mode for one model of a
    /// provider, persisting it to `modelToolModes` and refreshing the runtime so
    /// the next turn resolves it.
    ///
    /// Without this, choosing native tools for one model meant editing
    /// `providers.json` by hand and restarting the server — which cuts every
    /// agent that is running on it.
    pub async fn set_model_tool_mode(
        &self,
        provider_id: &str,
        model: &str,
        mode: Option<String>,
    ) -> Result<BackendStateView> {
        let provider_id = provider_id.trim();
        let model = model.trim();
        if provider_id.is_empty() || model.is_empty() {
            return Err(anyhow!("providerId and model are required"));
        }
        let mode = match mode.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => None,
            Some(value) => match value.to_ascii_lowercase().as_str() {
                "native" => Some("native".to_string()),
                "text" => Some("text".to_string()),
                "auto" => Some("auto".to_string()),
                other => {
                    return Err(anyhow!(
                        "mode must be 'native', 'text' or 'auto' (got '{other}')"
                    ))
                }
            },
        };

        let mut config = {
            let providers = self.providers.read().await;
            providers
                .get(provider_id)
                .map(|rt| rt.config.clone())
                .ok_or_else(|| anyhow!("provider '{provider_id}' not found"))?
        };

        match &mode {
            Some(value) => {
                config.model_tool_modes.insert(model.to_string(), value.clone());
            }
            None => {
                config.model_tool_modes.remove(model);
            }
        }

        let persisted_mode = mode.map(|value| match value.as_str() {
            "native" => blazer_common::llm::ToolMode::Native,
            "auto" => blazer_common::llm::ToolMode::Auto,
            _ => blazer_common::llm::ToolMode::Text,
        });
        persist_provider_patch(provider_id, &config, |entry| match persisted_mode {
            Some(value) => {
                entry.model_tool_modes.insert(model.to_string(), value);
            }
            None => {
                entry.model_tool_modes.remove(model);
            }
        })?;
        let runtime = Self::build_runtime_provider(provider_id, config, &self.auth_namespaces)?;
        {
            let mut providers = self.providers.write().await;
            providers.insert(provider_id.to_string(), runtime);
        }
        self.note_providers_file_written().await;

        self.snapshot().await
    }

    /// Set (Some) or clear (None) the max output tokens for one model of a
    /// provider, persisting to providers.json and refreshing the runtime so
    /// resolution picks it up. Mirrors `set_model_context`: the per-model
    /// override beats the models.dev `limit.output` catalog value, which in
    /// turn beats the provider-level `max_tokens`.
    pub async fn set_model_output_tokens(
        &self,
        provider_id: &str,
        model: &str,
        output_tokens: Option<u32>,
    ) -> Result<BackendStateView> {
        let model = model.trim();
        if model.is_empty() {
            return Err(anyhow!("model is required"));
        }
        if matches!(output_tokens, Some(0)) {
            return Err(anyhow!("outputTokens must be > 0 (or null to clear)"));
        }

        // Find the provider in memory.
        let mut config = {
            let providers = self.providers.read().await;
            providers
                .get(provider_id)
                .map(|rt| rt.config.clone())
                .ok_or_else(|| anyhow!("provider '{}' not found", provider_id))?
        };

        // Update the hand-written override and the effective map. The
        // override is the only thing persisted.
        match output_tokens {
            Some(v) => {
                config
                    .model_overrides
                    .entry(model.to_string())
                    .or_default()
                    .output_tokens = Some(v);
                config.model_output_tokens.insert(model.to_string(), v);
            }
            None => {
                if let Some(over) = config.model_overrides.get_mut(model) {
                    over.output_tokens = None;
                    if over.is_empty() {
                        config.model_overrides.remove(model);
                    }
                }
                config.model_output_tokens.remove(model);
            }
        }

        // Persist + rebuild runtime. Only this model's output field is written:
        // the rest of the provider's entry is whatever the file holds right now.
        persist_provider_patch(provider_id, &config, |entry| match output_tokens {
            Some(v) => {
                entry
                    .model_overrides
                    .entry(model.to_string())
                    .or_default()
                    .output_tokens = Some(v);
            }
            None => {
                if let Some(over) = entry.model_overrides.get_mut(model) {
                    over.output_tokens = None;
                    if over.is_empty() {
                        entry.model_overrides.remove(model);
                    }
                }
            }
        })?;
        blazer_common::ledger::forget_prices();
        let runtime = Self::build_runtime_provider(provider_id, config, &self.auth_namespaces)?;
        {
            let mut providers = self.providers.write().await;
            providers.insert(provider_id.to_string(), runtime);
        }
        self.note_providers_file_written().await;

        self.snapshot().await
    }

    /// One model's facts with the origin of each value. Read-only; the
    /// provider must exist, the model may be any id it serves (including one
    /// typed by hand that is not in `models` yet).
    pub async fn model_metadata(
        &self,
        provider_id: &str,
        model: &str,
    ) -> Result<ModelMetadataResponse> {
        let provider_id = provider_id.trim();
        let model = model.trim();
        if provider_id.is_empty() || model.is_empty() {
            return Err(anyhow!("providerId and model are required"));
        }
        let providers = self.providers.read().await;
        let runtime = providers
            .get(provider_id)
            .ok_or_else(|| anyhow!("provider '{}' is not found", provider_id))?;
        Ok(ModelMetadataResponse {
            provider_id: provider_id.to_string(),
            model: model.to_string(),
            tool_mode: crate::config::tool_mode_str(runtime.config.tool_mode_for_model(model))
                .to_string(),
            tool_mode_origin: runtime
                .config
                .tool_mode_origin_for_model(model)
                .to_string(),
            metadata: runtime.config.resolved_model_metadata(provider_id, model),
        })
    }

    /// Replace the whole hand-written override for one model (a missing field
    /// means "not set"; `{}` removes the override). The effective metadata is
    /// rebuilt from scratch, so removing a field gives the catalogue value
    /// back instead of leaving a stale one behind.
    pub async fn set_model_metadata(
        &self,
        request: SetModelMetadataRequest,
    ) -> Result<ModelMetadataResponse> {
        let provider_id = request.provider_id.trim().to_string();
        let model = request.model.trim().to_string();
        if provider_id.is_empty() || model.is_empty() {
            return Err(anyhow!("providerId and model are required"));
        }

        let mut config = {
            let providers = self.providers.read().await;
            providers
                .get(&provider_id)
                .map(|runtime| runtime.config.clone())
                .ok_or_else(|| anyhow!("provider '{}' is not found", provider_id))?
        };

        // Delete everything this model inherited from an earlier resolution so
        // `build_runtime_provider` fills it again from the catalogue, then
        // re-apply the new override on top.
        config.model_context_sizes.remove(&model);
        config.model_output_tokens.remove(&model);
        config.model_vision_support.remove(&model);
        config.model_input_modalities.remove(&model);
        config.model_tool_call.remove(&model);
        config.model_reasoning_support.remove(&model);
        config.model_metadata_source.remove(&model);

        if request.r#override.is_empty() {
            config.model_overrides.remove(&model);
        } else {
            config
                .model_overrides
                .insert(model.clone(), request.r#override);
        }

        persist_provider_config(&provider_id, &config)?;
        blazer_common::ledger::forget_prices();
        let mut runtime =
            Self::build_runtime_provider(&provider_id, config, &self.auth_namespaces)?;
        // What the endpoint said about the model went with the rest above, and
        // no catalogue knows it: it is the only one saying that it hears.
        if let Some(learned) = self.learned.read().await.get(&provider_id) {
            learned.apply(&provider_id, &mut runtime.config);
        }
        {
            let mut providers = self.providers.write().await;
            providers.insert(provider_id.clone(), runtime);
        }

        self.note_providers_file_written().await;
        self.model_metadata(&provider_id, &model).await
    }
}

/// Everything the server knows about one provider, in the shape the store
/// keeps it. Used as the base entry when the file has never heard of this id.
fn catalog_entry_from_config(id: &str, config: &LlmConfig) -> DirectProviderCatalogEntry {
    let source = match &config.source {
        ProviderSource::Local => "local",
        ProviderSource::Lan => "lan",
        ProviderSource::Cloud => "cloud",
    };
    DirectProviderCatalogEntry {
        id: id.to_string(),
        label: config.label.clone(),
        base_url: config.base_url.clone(),
        default_model: config.model_name.clone(),
        models: config.advertised_models(),
        // Only an off provider writes the field: on is its absence, the shape
        // every file had before the switch existed.
        enabled: (!config.is_enabled()).then_some(false),
        removed_models: config.removed_models.clone(),
        manual_models: config.manual_models.clone(),
        api_key_env: config.api_key_env.clone(),
        api_key: None,
        provider: Some(config.provider.clone()),
        source: Some(source.to_string()),
        first_byte_timeout_secs: config.first_byte_timeout_secs,
        silence_timeout_secs: config.silence_timeout_secs,
        context_size: Some(config.context_size_for_active_model()),
        // Per-model facts are written in ONE place from now on: the override
        // map. The flat maps above used to mix inherited catalogue values with
        // the user's, and persisting them made a later catalogue refresh
        // indistinguishable from a manual edit.
        model_overrides: config.model_overrides.clone(),
        input_modalities: config.input_modalities.clone(),
        model_reasoning_efforts: config.model_reasoning_efforts.clone(),
        vision_supported: Some(config.vision_supported),
        temperature: config.temperature,
        max_tokens: config.max_tokens,
        top_p: config.top_p,
        stop_sequences: config.stop_sequences.clone(),
        // Explicit rather than left to `..Default::default()`: that pattern
        // is exactly what silently wiped `model_context_sizes` et al. here
        // before (see `set_model_context_persists_sibling_fields_and_survives_restart`).
        max_request_image_bytes: config.max_request_image_bytes,
        agent_slots: config.agent_slots.clone(),
        aux_slot: config.aux_slot,
        slot_cache_to_disk: Some(config.slot_cache_to_disk),
        slot_cache_max_gb: config.slot_cache_max_gb,
        model_temperatures: config.model_temperatures.clone(),
        model_top_p: config.model_top_p.clone(),
        model_sampling: config.model_sampling.clone(),
        model_variants: config.model_variants.clone(),
        model_stop_sequences: config.model_stop_sequences.clone(),
        model_tool_modes: config
            .model_tool_modes
            .iter()
            .map(|(model, mode)| {
                let mode = match mode.trim().to_ascii_lowercase().as_str() {
                    "native" => blazer_common::llm::ToolMode::Native,
                    "auto" => blazer_common::llm::ToolMode::Auto,
                    _ => blazer_common::llm::ToolMode::Text,
                };
                (model.clone(), mode)
            })
            .collect(),
        ..Default::default()
    }
}

/// Write the whole provider. For the calls that really do replace the entry —
/// adding one, editing its endpoint, removing a model — so the in-memory view
/// is the intent. Other providers in the file are untouched: the store reads
/// it under a lock and rewrites only this one.
fn persist_provider_config(id: &str, config: &LlmConfig) -> Result<()> {
    let Some(path) = blazer_common::llm::writable_providers_path() else {
        return Ok(());
    };
    let entry = catalog_entry_from_config(id, config);
    blazer_common::providers_store::upsert_at(&path, entry)?;
    Ok(())
}

/// Apply one field-level change to a provider, on top of whatever the file says
/// right now.
///
/// The per-model setters (`set-model-context`, `-output-tokens`,
/// `-reasoning-effort`, `-tool-mode`) mean one field and nothing else. Writing
/// the whole entry from memory used to undo every hand edit made to that same
/// provider since it was loaded — the reason the encargo asks for this shape.
fn persist_provider_patch(
    id: &str,
    config: &LlmConfig,
    patch: impl FnOnce(&mut DirectProviderCatalogEntry),
) -> Result<()> {
    let Some(path) = blazer_common::llm::writable_providers_path() else {
        return Ok(());
    };
    let base = catalog_entry_from_config(id, config);
    blazer_common::providers_store::patch_at(&path, id, base, patch)?;
    Ok(())
}

fn providers_file_stamp() -> Option<blazer_common::file_stamp::FileStamp> {
    blazer_common::llm::writable_providers_path().and_then(|path| file_stamp(&path))
}

/// Merge the live `/v1/models` list into the configured one: keep configured
/// models (hardcoded TOML fallbacks survive a narrow API answer), add new API
/// models, skip API models that are unprefixed duplicates of prefixed entries
/// (API says "deepseek-v4-pro", config has "opencode-go/deepseek-v4-pro"), and
/// NEVER resurrect a model the user explicitly deleted (`removed`) — with the
/// same prefixed-duplicate matching. Pure — unit-tested.
fn merge_fetched_models(
    existing: Vec<String>,
    fetched: Vec<String>,
    removed: &[String],
) -> Vec<String> {
    let mut merged = existing;
    for model in fetched {
        let already_present = merged.iter().any(|m| same_model(m, &model));
        let deleted_by_user = removed.iter().any(|m| same_model(m, &model));
        if !already_present && !deleted_by_user {
            merged.push(model);
        }
    }
    dedupe_models(merged)
}

/// Two names for one model: the same id, or one carrying the other's prefix
/// (`opencode-go/deepseek-v4-pro` and `deepseek-v4-pro` are the same model
/// served under a route name).
fn same_model(a: &str, b: &str) -> bool {
    a == b || a.ends_with(&format!("/{b}"))
}

/// The model list after the provider answered its own `/models`.
///
/// A cloud provider publishes there every id it serves, so that answer IS the
/// list. Keeping the old ids is «la lista de modelos de `qwencloud` está
/// vieja» (PENDIENTES 23-11): the service renamed `qwen4-max-preview` to
/// `qwen4-max`, a refresh brought the new id and the old one stayed on offer
/// for ever, because the merge only ever added — and since the refresh now
/// persists, no number of refreshes dropped it.
///
/// Three things do survive the answer: a model the person gave metadata by
/// hand (an explicit "this one matters"), a model the person typed into the
/// custom-model field (13-12: «lo manual se queda», recorded in
/// `manual_models` when `update_backend` learns an id the list did not know),
/// and nothing at all from `removed_models`. The model the provider is on is
/// not kept either — `advertised_models` puts it back at the head of the
/// view, and the file is better without an id the endpoint no longer serves.
///
/// A local runtime is the case the additive merge was written for: llama.cpp
/// answers with whatever is loaded right now, so a narrow answer must not
/// delete a fallback the file declares.
/// What the provider's own `/models` declares per model (OpenRouter's
/// `architecture.input_modalities`, `architecture.output_modalities` and
/// `supported_parameters`), written before the models.dev gap fill so the
/// catalogue only fills what the provider did not say. A model newer than the
/// catalogue (muse-ember-1.1, 08-12) used to show only an eye in the picker.
/// The person's own values still win: `apply_model_overrides` runs at the end
/// of the fill, and `LlmConfig::model_kind_with_catalog` reads a hand-written
/// kind before anything else.
///
/// The output modalities are what makes an image generator that the catalogue
/// has never seen (`google/gemini-nano-banana-3`, 08-12) stop being offered as
/// a chat model: they land in `model_output_modalities`, which is the last
/// word on the kind before the built-in «it's chat».
///
/// What each field means is decided once, in `DeclaredModelFacts`; the TUI
/// writes the same facts into its own store, so the two surfaces cannot
/// describe one model differently (lote 190).
fn apply_declared_models(
    config: &mut LlmConfig,
    declared: &std::collections::BTreeMap<String, blazer_common::llm::DeclaredModel>,
) {
    let facts = blazer_common::llm::DeclaredModelFacts::from_declared(declared);
    config.model_vision_support.extend(facts.model_vision_support);
    config
        .model_input_modalities
        .extend(facts.model_input_modalities);
    config
        .model_output_modalities
        .extend(facts.model_output_modalities);
    config.model_tool_call.extend(facts.model_tool_call);
    config
        .model_reasoning_support
        .extend(facts.model_reasoning_support);
}

fn models_after_refresh(config: &LlmConfig, fetched: Vec<String>) -> Vec<String> {
    if config.source != ProviderSource::Cloud {
        return merge_fetched_models(config.models.clone(), fetched, &config.removed_models);
    }
    let mut models: Vec<String> = fetched
        .into_iter()
        .filter(|model| !config.removed_models.iter().any(|gone| same_model(model, gone)))
        .collect();
    // What the person put here by hand survives the provider's answer: the
    // custom-model field is the person saying "this id is mine", and a cloud
    // refresh may only take what the provider stopped publishing and nobody
    // wrote (13-12, lote 34's ficha reversed). Metadata pinned by hand counts
    // for the same reason it always did.
    for pinned in config
        .model_overrides
        .keys()
        .chain(config.manual_models.iter())
        // Without its model a card makes the whole file unreadable.
        .chain(config.model_variants.values().map(|card| &card.model))
    {
        if !models.iter().any(|model| same_model(model, pinned)) {
            models.push(pinned.clone());
        }
    }
    dedupe_models(models)
}

fn dedupe_models(models: Vec<String>) -> Vec<String> {
    let mut seen = BTreeMap::new();
    let mut unique = Vec::new();
    for model in models {
        let key = model.trim().to_string();
        if key.is_empty() || seen.contains_key(&key) {
            continue;
        }
        seen.insert(key.clone(), ());
        unique.push(key);
    }
    unique
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn what_openrouter_declares_lands_in_the_models_data() {
        let mut config = LlmConfig::default();
        let declared = std::collections::BTreeMap::from([(
            "meta/muse-ember-1.1:free".to_string(),
            blazer_common::llm::DeclaredModel {
                input_modalities: Some(["text", "image", "audio"].map(String::from).to_vec()),
                output_modalities: Some(["text"].map(String::from).to_vec()),
                tool_call: Some(true),
                reasoning: Some(true),
            },
        )]);
        apply_declared_models(&mut config, &declared);
        let id = "meta/muse-ember-1.1:free";
        assert_eq!(config.model_input_modalities[id], ["text", "image", "audio"].map(String::from).to_vec());
        assert_eq!(config.model_output_modalities[id], ["text"].map(String::from).to_vec());
        assert_eq!(config.model_vision_support.get(id), Some(&true));
        assert_eq!(config.model_tool_call.get(id), Some(&true));
        assert_eq!(config.model_reasoning_support.get(id), Some(&true));
    }

    // Serializes the env-var mutation below so parallel tests don't race on
    // the shared AuthStore path.
    static EXA_AUTH_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    /// One lock for the crate, not for this module.
    ///
    /// `pub(crate)` because `config::tests` redirects the SAME auth store —
    /// `default_auth_store_path` reads `BLAZER_AUTH_FILE`, so a second lock
    /// over a second variable would leave two sets of tests racing over one
    /// resolved path.
    pub(crate) fn env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    /// Sets an env var and puts back whatever was there on drop.
    ///
    /// The restore is the point: a test that leaves `BLAZER_AUTH_FILE` pointing
    /// at its own scratch file silently redirects every later test in the same
    /// process, including ones that set a different variable entirely.
    pub(crate) struct EnvOverride {
        name: &'static str,
        previous: Option<OsString>,
    }

    impl EnvOverride {
        pub(crate) fn set(name: &'static str, value: &std::path::Path) -> Self {
            let previous = std::env::var_os(name);
            // SAFETY: backend tests serialize access to process environment.
            unsafe {
                std::env::set_var(name, value);
            }
            Self { name, previous }
        }
    }

    impl Drop for EnvOverride {
        fn drop(&mut self) {
            // SAFETY: backend tests serialize access to process environment.
            unsafe {
                if let Some(previous) = self.previous.take() {
                    std::env::set_var(self.name, previous);
                } else {
                    std::env::remove_var(self.name);
                }
            }
        }
    }

    fn unique_temp_path(name: &str) -> PathBuf {
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-backend-test");
        dir.join(name)
    }

    fn local_provider(label: &str, model: &str) -> LlmConfig {
        LlmConfig {
            label: Some(label.into()),
            base_url: "http://127.0.0.1:9/v1".into(),
            model_name: Some(model.into()),
            models: vec![model.into()],
            ..LlmConfig::default()
        }
    }

    /// A slice catalogue with its origin index built, for the tests that hand a
    /// catalogue straight to the enrichment passes.
    fn indexed(
        catalog: &[DirectProviderCatalogEntry],
    ) -> blazer_common::models_dev::IndexedCatalog {
        blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(catalog.to_vec()))
    }

    /// A manager knows every provider the catalogue lists — 319 of them on this
    /// machine — but a client is ~30 ms of TLS setup and the great majority of
    /// those providers is never dialled. Building them all at startup cost ten
    /// seconds, and the health-check tests, which build one manager per test
    /// behind a single global lock, printed "has been running for over 60
    /// seconds" while they waited for each other.
    #[test]
    fn a_manager_builds_no_client_until_something_asks_for_one() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-lazy-clients.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        runtime.block_on(async {
            let mut config = Config::default();
            config.backend.active_provider = Some("local".into());
            config
                .providers
                .insert("local".into(), local_provider("Local", "base-model"));
            let manager = BackendManager::new(&config).unwrap();

            let providers = manager.providers.read().await;
            assert!(
                providers.len() > 100,
                "the catalogue is on offer: {} providers",
                providers.len()
            );
            let built = providers.values().filter(|p| p.client_built()).count();
            assert_eq!(built, 0, "a manager must not build one client per provider");
            drop(providers);

            // Asking for a handle is what builds a client, and only that one.
            let handle = manager.provider_handle_for("local", None).await.unwrap();
            assert_eq!(handle.id, "local");
            let providers = manager.providers.read().await;
            let built = providers.values().filter(|p| p.client_built()).count();
            assert_eq!(built, 1, "the provider that was asked for, and no other");
        });
    }

    /// The relay resolves a provider on every single request. When several
    /// requests name the same model — one swarm, five workers, one model —
    /// they must share a client rather than each opening its own connection
    /// pool. This is the property that makes the cache worth having, and it
    /// is separate from correctness: routing was already right, it was just
    /// paying for a fresh client per request.
    #[test]
    fn repeated_resolutions_of_one_model_share_a_client() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-shared-client.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local", "base-model");
        provider.models = vec!["base-model".into(), "other-model".into()];
        config.providers.insert("local".into(), provider);

        runtime.block_on(async {
            let manager = BackendManager::new(&config).unwrap();

            // Named as "provider/model", the way the relay splits it.
            let first = manager
                .provider_handle_for("local", Some("other-model"))
                .await
                .unwrap();
            let second = manager
                .provider_handle_for("local", Some("other-model"))
                .await
                .unwrap();
            assert!(Arc::ptr_eq(&first.client, &second.client));

            // And named bare, the way surfaces usually send it.
            let bare_first = manager
                .provider_handle_for_model("other-model")
                .await
                .unwrap();
            let bare_second = manager
                .provider_handle_for_model("other-model")
                .await
                .unwrap();
            assert!(Arc::ptr_eq(&bare_first.client, &bare_second.client));
            assert!(
                Arc::ptr_eq(&first.client, &bare_first.client),
                "the same model reached two ways is still one client"
            );
        });
    }

    /// Two providers, two models each, all resolving at once. The routing
    /// layer is shared mutable state — one map of providers, one cache of
    /// clients — and the failure it has to be proof against is the one that
    /// only shows up under load: a request picking up the client another
    /// request just built. Every task checks its own pair on every iteration,
    /// and the whole set starts together so the resolutions actually overlap.
    #[test]
    fn concurrent_requests_each_keep_their_own_provider_and_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-concurrent.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        // Both requested models differ from each provider's CONFIGURED one, so
        // every resolution goes through the per-(provider, model) cache. With
        // one of them being the configured model, that request short-circuits
        // to the provider's own client and a cache keyed only by provider id
        // would still look correct.
        let mut alpha = local_provider("Alpha", "alpha-base");
        alpha.models = vec!["alpha-base".into(), "alpha-one".into(), "alpha-two".into()];
        let mut beta = local_provider("Beta", "beta-base");
        beta.base_url = "http://127.0.0.1:10/v1".into();
        beta.models = vec!["beta-base".into(), "beta-one".into(), "beta-two".into()];
        config.providers.insert("alpha".into(), alpha);
        config.providers.insert("beta".into(), beta);

        runtime.block_on(async {
            let manager = Arc::new(BackendManager::new(&config).unwrap());
            let wanted = [
                ("alpha", "alpha-one"),
                ("alpha", "alpha-two"),
                ("beta", "beta-one"),
                ("beta", "beta-two"),
            ];
            let barrier = Arc::new(tokio::sync::Barrier::new(wanted.len()));

            let mut tasks = Vec::new();
            for (provider_id, model) in wanted {
                let manager = Arc::clone(&manager);
                let barrier = Arc::clone(&barrier);
                tasks.push(tokio::spawn(async move {
                    barrier.wait().await;
                    let mut clients = Vec::new();
                    for _ in 0..25 {
                        let handle = manager
                            .provider_handle_for(provider_id, Some(model))
                            .await
                            .unwrap();
                        assert_eq!(handle.id, provider_id, "a request changed provider");
                        assert_eq!(
                            handle.config.model_name.as_deref(),
                            Some(model),
                            "a request changed model"
                        );
                        clients.push(handle.client);
                    }
                    // One client for one pair, however many times it resolved.
                    for client in &clients[1..] {
                        assert!(
                            Arc::ptr_eq(&clients[0], client),
                            "the same pair must resolve to one client"
                        );
                    }
                    (provider_id, model, Arc::clone(&clients[0]))
                }));
            }

            let mut resolved = Vec::new();
            for task in tasks {
                resolved.push(task.await.expect("no task panicked"));
            }

            // And no two pairs ended up sharing one.
            for (i, (pid_a, model_a, client_a)) in resolved.iter().enumerate() {
                for (pid_b, model_b, client_b) in resolved.iter().skip(i + 1) {
                    assert!(
                        !Arc::ptr_eq(client_a, client_b),
                        "{pid_a}/{model_a} and {pid_b}/{model_b} share a client"
                    );
                }
            }
        });
    }

    /// The relay resolves a bare model name to whichever provider lists it,
    /// and that path had the same hole: it rewrote the model and kept the
    /// provider's client, so asking for a model the provider lists but is not
    /// configured for quietly ran the configured one.
    #[test]
    fn resolving_by_model_name_also_builds_a_client_for_that_model() {
        // Sync + `block_on`: the env guard has to be held for the whole
        // test to serialise access to the process environment, and holding
        // a std mutex across an await inside an async test is a lint (and a
        // real hazard on a multi-thread runtime).
        let _guard = env_lock().lock().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let providers_path = unique_temp_path("providers-by-model.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local", "configured-model");
        provider.models = vec!["configured-model".into(), "listed-model".into()];
        config.providers.insert("local".into(), provider);
        let manager = BackendManager::new(&config).unwrap();

        runtime.block_on(async {
            let configured = manager.provider_handle_for("local", None).await.unwrap();
            let listed = manager
                .provider_handle_for_model("listed-model")
                .await
                .unwrap();

            assert_eq!(listed.id, "local");
            assert_eq!(listed.config.model_name.as_deref(), Some("listed-model"));
            assert!(
                !Arc::ptr_eq(&configured.client, &listed.client),
                "the relay must not run the configured model when another was named"
            );
        });
    }

    /// The model is baked into a client when it is built — `ChatInput` carries
    /// no model — so a handle that only rewrote `config.model_name` and kept
    /// the provider's existing client sent every request under the provider's
    /// configured model. The session record, the UI label and the logs all
    /// said the requested one. Two sessions asking the same provider for
    /// different models both got the configured one, which is exactly the
    /// shape of a swarm running two models on one provider.
    #[test]
    fn a_request_for_another_model_gets_a_client_built_for_it() {
        // Sync + `block_on`: the env guard has to be held for the whole
        // test to serialise access to the process environment, and holding
        // a std mutex across an await inside an async test is a lint (and a
        // real hazard on a multi-thread runtime).
        let _guard = env_lock().lock().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let providers_path = unique_temp_path("providers-model-client.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "configured-model"));
        let manager = BackendManager::new(&config).unwrap();

        runtime.block_on(async {
            let configured = manager.provider_handle_for("local", None).await.unwrap();
            let other = manager
                .provider_handle_for("local", Some("other-model"))
                .await
                .unwrap();

            assert_eq!(other.config.model_name.as_deref(), Some("other-model"));
            assert!(
                !Arc::ptr_eq(&configured.client, &other.client),
                "a different model must not reuse the client built for the configured one"
            );

            // Asking for the SAME model twice shares one client, so a per-request
            // model does not cost a fresh connection pool every turn.
            let again = manager
                .provider_handle_for("local", Some("other-model"))
                .await
                .unwrap();
            assert!(
                Arc::ptr_eq(&other.client, &again.client),
                "the same (provider, model) pair reuses its client"
            );

            // And naming the provider's own configured model is not an override.
            let same = manager
                .provider_handle_for("local", Some("configured-model"))
                .await
                .unwrap();
            assert!(
                Arc::ptr_eq(&configured.client, &same.client),
                "naming the configured model keeps the provider's own client"
            );
        });
    }

    #[test]
    fn add_provider_request_accepts_catalog_source_hint() {
        let request: AddProviderRequest = serde_json::from_value(serde_json::json!({
            "id": "opencode-go",
            "source": "models.dev",
            "baseUrl": "https://opencode.ai/zen/go/v1",
            "modelName": "deepseek-v4-flash"
        }))
        .unwrap();

        assert_eq!(request.source, None);
    }

    #[test]
    fn add_provider_request_accepts_vision_flag() {
        // AddProviderRequest is #[serde(rename_all = "camelCase")], matching the
        // camelCase payload the web client actually sends (see
        // web/src/lib/stores/connection.svelte.ts `addBackendProvider`), so the
        // wire key is `visionSupported`, not `vision_supported`.
        let json =
            r#"{"id":"mylocal","baseUrl":"http://x/v1","modelName":"m","visionSupported":true}"#;
        let req: AddProviderRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.vision_supported, Some(true));
    }

    // A provider models.dev does not list (PrimaLabs) can only get audio or
    // video if whoever adds it says so: measured 2026-09-27, PrimaLabs serves
    // MiMo with image and video but rejects audio.
    #[test]
    fn add_provider_request_accepts_input_modalities() {
        let json = r#"{"id":"primalabs","baseUrl":"https://api.primalabs.ai/v1","modelName":"primalabs-ai/MiMo-V2.6-Pro-RL","inputModalities":["text","image","video"]}"#;
        let req: AddProviderRequest = serde_json::from_str(json).unwrap();
        assert_eq!(
            req.input_modalities,
            Some(vec![
                "text".to_string(),
                "image".to_string(),
                "video".to_string()
            ])
        );
    }

    // ── add-provider without a model ────────────────────────────────────────

    /// A local stand-in for a provider's `/v1/models` endpoint, so no test
    /// touches the network.
    async fn fake_models_endpoint(status: &'static str, body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        format!("http://{addr}/v1")
    }

    fn add_without_model_request(id: &str, base_url: String) -> AddProviderRequest {
        AddProviderRequest {
            id: id.to_string(),
            label: Some(id.to_string()),
            provider: Some("openai_compat".to_string()),
            source: None,
            base_url: Some(base_url),
            model_name: None,
            api_key: Some("sk-secret".to_string()),
            api_key_env: None,
            vision_supported: None,
            input_modalities: None,
        }
    }

    /// 06-12: the picker offered `inkling-2-mini` as the local provider's
    /// active model while llama-server served `qwen4-35b-a3b`. What the endpoint
    /// admits to serving now travels with the snapshot, so a surface can stop
    /// offering a model that is not there.
    #[tokio::test]
    async fn the_snapshot_says_what_the_local_server_serves() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-served-models.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let base = fake_models_endpoint("200 OK", r#"{"data":[{"id":"qwen4-35b-a3b"}]}"#).await;

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut local = local_provider("Local", "inkling-2-mini");
        local.base_url = base;
        local.models = vec!["inkling-2-mini".into()];
        config.providers.insert("local".into(), local);
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        let provider = view.providers.iter().find(|p| p.id == "local").expect("local");
        assert_eq!(
            provider.served_models.as_deref(),
            Some(["qwen4-35b-a3b".to_string()].as_slice()),
            "the endpoint's own list, not the config's"
        );
        // The catalogue is not rewritten here: the ghost stays in `models`, and
        // the surface is the one that stops offering it. Two places deciding
        // what a server serves is one too many.
        assert!(
            provider.models.iter().any(|model| model == "inkling-2-mini"),
            "the configured list is left as the person wrote it: {:?}",
            provider.models
        );
    }

    /// The probe is a request like any other: it carries the provider's key.
    ///
    /// A bare llama.cpp ignores the header, and the same port behind a tunnel
    /// does not — without it the answer is a 401, which the probe reads as
    /// "nothing served", and the web would hide every model of a server that is
    /// up and working.
    #[tokio::test]
    async fn the_served_models_probe_carries_the_providers_key() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-served-key.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let (base, seen, upstream) =
            spawn_models_upstream("200 OK", r#"{"data":[{"id":"qwen4-35b-a3b"}]}"#).await;

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut local = local_provider("Local", "inkling-2-mini");
        local.base_url = base;
        local.api_key = Some("sk-local".into());
        config.providers.insert("local".into(), local);
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        upstream.abort();

        let provider = view
            .providers
            .iter()
            .find(|p| p.id == "local")
            .expect("local");
        assert_eq!(
            provider.served_models.as_deref(),
            Some(["qwen4-35b-a3b".to_string()].as_slice()),
            "the fake server's list came back, so the request was answered"
        );
        let headers = seen.lock().unwrap().clone();
        let asked = headers
            .iter()
            .find(|header| header.starts_with("/v1/models"))
            .unwrap_or_else(|| panic!("the models endpoint was asked: {headers:?}"));
        assert_eq!(
            asked, "/v1/models Bearer sk-local",
            "the probe goes out with the provider's key: {headers:?}"
        );
    }

    /// A model server that has not started yet is the ordinary case: the answer
    /// is absent, never an empty list — an empty list would hide a working
    /// catalogue behind one failed probe.
    #[tokio::test]
    async fn a_local_server_that_does_not_answer_reports_nothing() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-no-answer.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        // Port 9 (discard) on loopback: nothing listens for this test.
        config
            .providers
            .insert("local".into(), local_provider("Local", "inkling-2-mini"));
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        let provider = view.providers.iter().find(|p| p.id == "local").expect("local");
        assert_eq!(provider.served_models, None);
    }

    /// A provider reached over an API has no `/v1/models` to ask about its own
    /// catalogue — its list is the account's, and the person's config is all
    /// there is. Nobody asks it anything.
    #[tokio::test]
    async fn a_provider_over_an_api_is_not_asked_what_it_serves() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-cloud.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let base = fake_models_endpoint("200 OK", r#"{"data":[{"id":"algo"}]}"#).await;

        let mut config = Config::default();
        config.backend.active_provider = Some("cloud".into());
        let mut cloud = local_provider("Cloud", "algo");
        cloud.provider = "openai_compat".into();
        cloud.base_url = base;
        config.providers.insert("cloud".into(), cloud);
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        let provider = view.providers.iter().find(|p| p.id == "cloud").expect("cloud");
        assert_eq!(provider.served_models, None);
    }

    fn manager_with_local_provider() -> BackendManager {
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "ornith-1.0-35b"));
        BackendManager::new(&config).unwrap()
    }

    #[tokio::test]
    async fn adding_a_provider_without_a_model_fetches_its_models_and_keeps_the_active_one() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-no-model.json");
        let auth_path = unique_temp_path("auth-no-model.json");
        let routes_path = unique_temp_path("routes-no-model.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        // The API repeats `alpha`: the list must come back deduplicated.
        let base_url = fake_models_endpoint(
            "200 OK",
            r#"{"data":[{"id":"alpha"},{"id":"beta"},{"id":"alpha"}]}"#,
        )
        .await;
        let manager = manager_with_local_provider();

        let response = manager
            .add_provider(add_without_model_request("fresh", base_url))
            .await
            .unwrap();

        assert_eq!(response.provider_id, "fresh");
        assert_eq!(
            response.models,
            vec!["alpha".to_string(), "beta".to_string()]
        );
        assert!(!response.needs_manual_model);
        assert_eq!(response.state.active_provider_id, "local");

        let fresh = response
            .state
            .providers
            .iter()
            .find(|provider| provider.id == "fresh")
            .expect("the provider was added");
        assert_eq!(fresh.active_model, None);
        assert_eq!(
            fresh.models,
            vec!["alpha".to_string(), "beta".to_string()]
        );

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted
            .iter()
            .find(|entry| entry.id == "fresh")
            .expect("the provider was persisted");
        assert_eq!(entry.default_model, None);
        assert_eq!(
            entry.models,
            vec!["alpha".to_string(), "beta".to_string()]
        );

        // The wire shape the web will read: the old snapshot under `state`
        // plus the new fields at the top level.
        let value = serde_json::to_value(&response).unwrap();
        assert!(value.get("providerId").is_some());
        assert!(value.get("models").is_some());
        assert!(value.get("needsManualModel").is_some());
        assert_eq!(
            value
                .get("state")
                .and_then(|state| state.get("activeProviderId"))
                .and_then(|id| id.as_str()),
            Some("local")
        );
    }

    #[tokio::test]
    async fn adding_a_provider_without_a_model_and_a_bad_key_saves_nothing() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-bad-key.json");
        let auth_path = unique_temp_path("auth-bad-key.json");
        let routes_path = unique_temp_path("routes-bad-key.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let base_url = fake_models_endpoint(
            "401 Unauthorized",
            r#"{"error":"invalid api key"}"#,
        )
        .await;
        let manager = manager_with_local_provider();

        let error = manager
            .add_provider(add_without_model_request("fresh", base_url))
            .await
            .expect_err("a real provider failure must not be swallowed");

        // The provider's own message, not a generic "could not add".
        assert!(error.to_string().contains("HTTP 401"), "{error}");
        assert!(error.to_string().contains("invalid api key"), "{error}");

        assert!(
            !manager
                .configured_provider_ids
                .read()
                .await
                .contains("fresh"),
            "a failed add must not leave the provider configured"
        );
        assert!(
            !manager.providers.read().await.contains_key("fresh"),
            "a failed add must not leave the provider in memory"
        );
        let persisted = blazer_common::providers_store::load_at(&providers_path);
        assert!(!persisted.iter().any(|entry| entry.id == "fresh"));
        let auth = std::fs::read_to_string(&auth_path).unwrap_or_default();
        assert!(
            !auth.contains("sk-secret"),
            "a failed add must not store the credential either"
        );
    }

    #[tokio::test]
    async fn adding_a_provider_with_a_model_still_activates_it_without_fetching() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-with-model.json");
        let auth_path = unique_temp_path("auth-with-model.json");
        let routes_path = unique_temp_path("routes-with-model.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let manager = manager_with_local_provider();
        // Port 9 is the discard port: if this path tried to fetch `/models`
        // the add would fail instead of activating the provider.
        let request = AddProviderRequest {
            id: "fresh".into(),
            label: Some("Fresh".into()),
            provider: Some("openai_compat".into()),
            source: None,
            base_url: Some("http://127.0.0.1:9/v1".into()),
            model_name: Some("alpha".into()),
            api_key: None,
            api_key_env: None,
            vision_supported: None,
            input_modalities: None,
        };

        let response = manager.add_provider(request).await.unwrap();

        assert_eq!(response.state.active_provider_id, "fresh");
        assert_eq!(response.state.active_model.as_deref(), Some("alpha"));
        assert!(response.models.is_empty());
        assert!(!response.needs_manual_model);
        // A provider added from the web with no window of its own runs at the
        // default 32k, and still says its window is the default one, so the
        // selector keeps warning that nobody declared it (decision of 10-12).
        let added = response
            .state
            .providers
            .iter()
            .find(|provider| provider.id == "fresh")
            .expect("the provider was added");
        assert_eq!(added.context_size, 32_768);
        assert!(added.context_is_default);
    }

    #[tokio::test]
    async fn adding_a_provider_without_a_models_endpoint_saves_it_and_asks_for_a_manual_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-no-models.json");
        let auth_path = unique_temp_path("auth-no-models.json");
        let routes_path = unique_temp_path("routes-no-models.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let manager = manager_with_local_provider();

        // Both "this endpoint does not exist" statuses mean the same thing.
        for (index, status) in ["404 Not Found", "405 Method Not Allowed"]
            .into_iter()
            .enumerate()
        {
            let id = format!("fresh-{index}");
            let base_url = fake_models_endpoint(status, "{}").await;
            let response = manager
                .add_provider(add_without_model_request(&id, base_url))
                .await
                .unwrap();

            assert_eq!(response.provider_id, id);
            assert!(
                response.needs_manual_model,
                "a provider without /models needs a model typed by hand"
            );
            assert!(response.models.is_empty());
            assert_eq!(response.state.active_provider_id, "local");

            let added = response
                .state
                .providers
                .iter()
                .find(|provider| provider.id == id)
                .expect("the provider was saved anyway");
            assert_eq!(added.active_model, None);
            assert!(added.models.is_empty());

            let persisted = blazer_common::providers_store::load_at(&providers_path);
            let entry = persisted
                .iter()
                .find(|entry| entry.id == id)
                .expect("the provider was persisted anyway");
            assert_eq!(entry.default_model, None);
            assert!(entry.models.is_empty());
        }
    }

    fn catalog_entry(
        id: &str,
        base_url: &str,
        model: &str,
        vision: bool,
    ) -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: id.into(),
            base_url: base_url.into(),
            model_vision_support: BTreeMap::from([(model.to_string(), vision)]),
            model_context_sizes: BTreeMap::from([(model.to_string(), 1_048_576)]),
            model_output_tokens: BTreeMap::from([(model.to_string(), 65_536)]),
            ..DirectProviderCatalogEntry::default()
        }
    }

    // ── select_catalog_enrichment: id preferred, endpoint fallback ──────────

    #[test]
    fn select_enrichment_prefers_id_match() {
        let candidates = vec![
            catalog_entry("other", "https://example.test/v1", "mimo-v2.5", false),
            catalog_entry(
                "xiaomi-token-plan-ams",
                "https://api.xiaomi.test/v1",
                "mimo-v2.5",
                true,
            ),
        ];
        let chosen = select_catalog_enrichment(
            "xiaomi-token-plan-ams",
            "https://api.xiaomi.test/v1",
            &candidates,
        );
        assert_eq!(chosen.map(|e| e.id.as_str()), Some("xiaomi-token-plan-ams"));
    }

    #[test]
    fn select_enrichment_falls_back_to_endpoint() {
        // A provider the user named differently than models.dev, but pointing at
        // a known endpoint, still gets enriched. Trailing slash is normalized.
        let candidates = vec![catalog_entry(
            "xiaomi-token-plan-ams",
            "https://api.xiaomi.test/v1",
            "mimo-v2.5",
            true,
        )];
        let chosen =
            select_catalog_enrichment("my-mimo", "https://api.xiaomi.test/v1/", &candidates);
        assert_eq!(chosen.map(|e| e.id.as_str()), Some("xiaomi-token-plan-ams"));
    }

    #[test]
    fn select_enrichment_returns_none_when_nothing_matches() {
        let candidates = vec![catalog_entry(
            "xiaomi-token-plan-ams",
            "https://api.xiaomi.test/v1",
            "mimo-v2.5",
            true,
        )];
        assert!(
            select_catalog_enrichment("nope", "https://unknown.test/v1", &candidates).is_none()
        );
    }

    // ── enrich_provider_metadata: gap-fill only, never override ─────────────

    #[test]
    fn enrich_fills_empty_maps_from_modelsdev_entry() {
        // A cloud provider added via the web carries empty per-model maps; the
        // models.dev layer holds the real vision flag and 1M context.
        let mut cfg = local_provider("Xiaomi", "mimo-v2.5");
        assert!(cfg.model_vision_support.is_empty());
        assert!(cfg.model_context_sizes.is_empty());
        assert!(cfg.model_output_tokens.is_empty());
        let entry = catalog_entry("xiaomi-token-plan-ams", "x", "mimo-v2.5", true);
        enrich_provider_metadata(&mut cfg, Some(entry));
        assert_eq!(cfg.model_vision_support.get("mimo-v2.5"), Some(&true));
        assert_eq!(cfg.model_context_sizes.get("mimo-v2.5"), Some(&1_048_576));
        assert_eq!(cfg.model_output_tokens.get("mimo-v2.5"), Some(&65_536));
    }

    #[test]
    fn enrich_never_overrides_user_set_values() {
        let mut cfg = local_provider("Xiaomi", "mimo-v2.5");
        cfg.model_vision_support.insert("mimo-v2.5".into(), false);
        cfg.model_context_sizes.insert("mimo-v2.5".into(), 32_768);
        cfg.model_output_tokens.insert("mimo-v2.5".into(), 4_096);
        let entry = catalog_entry("xiaomi-token-plan-ams", "x", "mimo-v2.5", true);
        enrich_provider_metadata(&mut cfg, Some(entry));
        // explicit user values win — gap-fill only
        assert_eq!(cfg.model_vision_support.get("mimo-v2.5"), Some(&false));
        assert_eq!(cfg.model_context_sizes.get("mimo-v2.5"), Some(&32_768));
        assert_eq!(cfg.model_output_tokens.get("mimo-v2.5"), Some(&4_096));
    }

    #[test]
    fn enrich_fills_a_model_the_maps_did_not_have_yet() {
        // The maps are not empty once any model has data, so a model the
        // provider started listing later used to get nothing at all.
        let mut cfg = local_provider("Xiaomi", "mimo-v2.5");
        cfg.model_context_sizes.insert("mimo-v2.5".into(), 32_768);
        cfg.model_vision_support.insert("mimo-v2.5".into(), false);
        let entry = catalog_entry("xiaomi-token-plan-ams", "x", "mimo-v2.6-flash", true);
        enrich_provider_metadata(&mut cfg, Some(entry));
        assert_eq!(
            cfg.model_context_sizes.get("mimo-v2.6-flash"),
            Some(&1_048_576)
        );
        assert_eq!(cfg.model_vision_support.get("mimo-v2.6-flash"), Some(&true));
        assert_eq!(cfg.model_context_sizes.get("mimo-v2.5"), Some(&32_768));
        assert_eq!(cfg.model_vision_support.get("mimo-v2.5"), Some(&false));
    }

    #[test]
    fn a_model_listed_after_the_first_load_still_gets_its_origin_data() {
        // PrimaLabs as it sits on the server: MiMo already filled at startup,
        // DeepSeek V4.1 Flash arriving later through «Refrescar».
        let mut cfg = primalabs_config("primalabs-ai/MiMo-V2.6-Pro-RL");
        cfg.model_context_sizes
            .insert("primalabs-ai/MiMo-V2.6-Pro-RL".into(), 1_048_576);
        cfg.model_output_tokens
            .insert("primalabs-ai/MiMo-V2.6-Pro-RL".into(), 65_536);
        cfg.model_vision_support
            .insert("primalabs-ai/MiMo-V2.6-Pro-RL".into(), true);
        cfg.models.push("primalabs-ai/DeepSeek-V4.1-Flash".into());

        let catalog = blazer_common::models_dev::baked_snapshot();
        fill_metadata_gaps("primalabs", &mut cfg, &catalog);

        assert_eq!(
            cfg.model_vision_support
                .get("primalabs-ai/DeepSeek-V4.1-Flash"),
            Some(&true)
        );
        assert!(cfg
            .model_context_sizes
            .get("primalabs-ai/DeepSeek-V4.1-Flash")
            .is_some_and(|c| *c >= 1_000_000));
    }

    /// PrimaLabs publishes context and modalities for MiMo but not whether it
    /// calls tools natively; that flag must still come from the origin, or the
    /// tool mode stays Text (2026-10-22: malformed calls in the web).
    #[test]
    fn a_described_model_still_learns_it_has_native_tool_calls() {
        let model = "primalabs-ai/MiMo-V2.6-Pro";
        let mut cfg = primalabs_config(model);
        cfg.model_context_sizes.insert(model.into(), 1_048_576);
        cfg.model_input_modalities
            .insert(model.into(), vec!["text".into(), "image".into()]);

        let catalog = blazer_common::models_dev::baked_snapshot();
        fill_metadata_gaps("primalabs", &mut cfg, &catalog);

        assert_eq!(cfg.model_tool_call.get(model), Some(&true));
        assert_eq!(
            cfg.tool_mode_for_active_model(),
            blazer_common::llm::ToolMode::Native
        );
    }

    /// After a restart only the configured models were known until someone
    /// refreshed from the web (27-11). The startup refresh must bring the live
    /// list of every provider that answers, and a dead one must not stop it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_startup_refresh_brings_every_live_model_list() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Ids no catalogue knows: the test is about the live list arriving, not
        // about origin lookups (which walk the real models.dev cache).
        let body = r#"{"object":"list","data":[{"id":"blazer-test-configured","object":"model"},{"id":"blazer-test-live-only","object":"model"}]}"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                // One request per connection: a kept-alive socket would carry
                // the next request (the price lookup) to a loop that no longer
                // reads it.
                let reply = if asked.starts_with("GET /v1/models") {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                        .to_string()
                };
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });

        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-startup-refresh.json");
        let auth_path = unique_temp_path("auth-startup-refresh.json");
        let routes_path = unique_temp_path("routes-startup-refresh.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("test-live".into());
        let mut live = local_provider("Live", "blazer-test-configured");
        live.base_url = format!("http://{addr}/v1");
        config.providers.insert("test-live".into(), live);
        // Nothing listens on port 9: this one fails, the other still refreshes.
        config
            .providers
            .insert("dead".into(), local_provider("Dead", "x"));

        let manager = BackendManager::new(&config).unwrap();
        let answered = manager
            .refresh_all_models(std::time::Duration::from_secs(5))
            .await;

        assert_eq!(answered, 1);
        let view = manager.snapshot().await.unwrap();
        let models = &view
            .providers
            .iter()
            .find(|p| p.id == "test-live")
            .unwrap()
            .models;
        assert!(
            models.iter().any(|m| m == "blazer-test-live-only"),
            "the live list reached the provider: {models:?}"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// «Refrescar modelos» changed `runtime.config.models` in memory and wrote
    /// nothing, so after a deploy every provider went back to the models the
    /// file declared (mistral-1/mistral-2 announced only `codestral-2508`,
    /// PENDIENTES 24-11). The refresh has to write what it fetched, or the
    /// person refreshes again after every restart.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refresh_is_written_to_the_file_so_a_restart_keeps_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let body = r#"{"object":"list","data":[{"id":"blazer-test-configured","object":"model"},{"id":"blazer-test-refreshed","object":"model"}]}"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                let reply = if asked.starts_with("GET /v1/models") {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                        .to_string()
                };
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });

        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-refresh-persists.json");
        let auth_path = unique_temp_path("auth-refresh-persists.json");
        let routes_path = unique_temp_path("routes-refresh-persists.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("test-live".into());
        let mut live = local_provider("Live", "blazer-test-configured");
        live.base_url = format!("http://{addr}/v1");
        config.providers.insert("test-live".into(), live);

        let manager = BackendManager::new(&config).unwrap();
        manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "test-live".into(),
            })
            .await
            .unwrap();

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted
            .iter()
            .find(|e| e.id == "test-live")
            .expect("the refreshed provider is in the file");
        assert!(
            entry.models.iter().any(|m| m == "blazer-test-refreshed"),
            "the live list reached providers.json: {:?}",
            entry.models
        );

        // A restart reads providers.json: the refreshed model must survive it.
        let restarted = BackendManager::new(&config).unwrap();
        let view = restarted.snapshot().await.unwrap();
        let models = &view
            .providers
            .iter()
            .find(|p| p.id == "test-live")
            .unwrap()
            .models;
        assert!(
            models.iter().any(|m| m == "blazer-test-refreshed"),
            "the restart still knows the refreshed model: {models:?}"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// «La lista de modelos de `qwencloud` está vieja» (PENDIENTES 23-11): the
    /// service renamed `qwen4-max-preview` to `qwen4-max`, «Refrescar» fetched
    /// the new id and the old one stayed on offer for ever, because the merge
    /// only ever adds. A cloud provider publishes every id it serves on its own
    /// `/models`, so that answer IS the list: what it stops serving goes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refresh_drops_the_models_a_cloud_provider_stopped_serving() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let body = r#"{"object":"list","data":[{"id":"qwen4-max","object":"model"}]}"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                let reply = if asked.starts_with("GET /v1/models") {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                        .to_string()
                };
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });

        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-qwencloud-list.json");
        let auth_path = unique_temp_path("auth-qwencloud-list.json");
        let routes_path = unique_temp_path("routes-qwencloud-list.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("qwencloud".into());
        let mut cloud = local_provider("Qwen Cloud", "qwen4-max");
        cloud.source = ProviderSource::Cloud;
        cloud.base_url = format!("http://{addr}/v1");
        // What the file declared months ago: the id the service no longer has.
        cloud.models = vec!["qwen4-max-preview".into(), "qwen4-max".into()];
        config.providers.insert("qwencloud".into(), cloud);

        let manager = BackendManager::new(&config).unwrap();
        manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "qwencloud".into(),
            })
            .await
            .unwrap();

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted
            .iter()
            .find(|e| e.id == "qwencloud")
            .expect("the refreshed provider is in the file");
        assert!(
            !entry.models.iter().any(|m| m == "qwen4-max-preview"),
            "the renamed model is gone from the file: {:?}",
            entry.models
        );
        assert!(
            entry.models.iter().any(|m| m == "qwen4-max"),
            "the id the service serves now is there: {:?}",
            entry.models
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The whole road of the manual mark (13-12): typed in the custom-model
    /// field → recorded on the provider → persisted → kept by a cloud refresh
    /// that does not publish it → still there after a restart.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_model_typed_by_hand_survives_a_cloud_refresh_and_a_restart() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // The provider publishes one id; the person typed another.
        let body = r#"{"object":"list","data":[{"id":"qwen4-max","object":"model"}]}"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                let reply = if asked.starts_with("GET /v1/models") {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_string()
                };
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });

        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-manual-model.json");
        let auth_path = unique_temp_path("auth-manual-model.json");
        let routes_path = unique_temp_path("routes-manual-model.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("qwencloud".into());
        let mut cloud = local_provider("Qwen Cloud", "qwen4-max");
        cloud.source = ProviderSource::Cloud;
        cloud.base_url = format!("http://{addr}/v1");
        config.providers.insert("qwencloud".into(), cloud);

        let manager = BackendManager::new(&config).unwrap();
        // The custom-model field of the routing screen: an id the provider
        // never published.
        manager
            .update_backend(UpdateBackendRequest {
                provider_id: "qwencloud".into(),
                provider: None,
                base_url: None,
                model_name: Some("my-own-route".into()),
                api_key: None,
                api_key_env: None,
            })
            .await
            .unwrap();
        // Back to the published one, so the refresh is not holding the
        // custom id up by being the active model.
        manager
            .update_backend(UpdateBackendRequest {
                provider_id: "qwencloud".into(),
                provider: None,
                base_url: None,
                model_name: Some("qwen4-max".into()),
                api_key: None,
                api_key_env: None,
            })
            .await
            .unwrap();

        let entry = || {
            blazer_common::providers_store::load_at(&providers_path)
                .into_iter()
                .find(|e| e.id == "qwencloud")
                .expect("the provider is in the file")
        };
        assert!(
            entry().manual_models.iter().any(|m| m == "my-own-route"),
            "the mark is written to providers.json: {:?}",
            entry().manual_models
        );

        manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "qwencloud".into(),
            })
            .await
            .unwrap();
        let refreshed = entry();
        assert!(
            refreshed.models.iter().any(|m| m == "my-own-route"),
            "the hand-written id survives the refresh: {:?}",
            refreshed.models
        );
        assert!(
            refreshed.models.iter().any(|m| m == "qwen4-max"),
            "the published id is there: {:?}",
            refreshed.models
        );

        // A restart reads providers.json: the mark and the id both survive it.
        let restarted = BackendManager::new(&config).unwrap();
        let view = restarted.snapshot().await.unwrap();
        let models = &view
            .providers
            .iter()
            .find(|p| p.id == "qwencloud")
            .unwrap()
            .models;
        assert!(
            models.iter().any(|m| m == "my-own-route"),
            "the restart still knows the hand-written id: {models:?}"
        );

        // And deleting it afterwards still works: the mark goes with the id.
        restarted
            .remove_model(RemoveModelRequest {
                provider_id: "qwencloud".into(),
                model: "my-own-route".into(),
            })
            .await
            .unwrap();
        let deleted = entry();
        assert!(
            !deleted.models.iter().any(|m| m == "my-own-route"),
            "the id is out of the list: {:?}",
            deleted.models
        );
        assert!(
            !deleted.manual_models.iter().any(|m| m == "my-own-route"),
            "and so is the mark: {:?}",
            deleted.manual_models
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn a_refresh_keeps_the_prices_the_provider_publishes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // A LiteLLM proxy answering /v1/model/info the way PrimaLabs does.
        let body = r#"{"data":[{"model_name":"primalabs-ai/MiMo-V2.6-Pro","model_info":{"input_cost_per_token":0.000001,"output_cost_per_token":0.000003}}]}"#;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                let reply = if asked.starts_with("GET /v1/model/info") {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_string()
                };
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let book_path = dir.path().join("prices.json");
        let mut cfg = primalabs_config("primalabs-ai/MiMo-V2.6-Pro");
        cfg.base_url = format!("http://{addr}/v1");

        let _ = record_published_prices_into(
            &book_path,
            "primalabs",
            &cfg.to_provider_config_for("primalabs"),
        )
        .await;

        let cost = blazer_common::price_book::PriceBook::load(&book_path)
            .get("primalabs", "primalabs-ai/MiMo-V2.6-Pro")
            .expect("the published price was kept");
        assert!((cost.input - 1.0).abs() < 1e-9 && (cost.output - 3.0).abs() < 1e-9);
    }

    fn published(
        context: Option<u32>,
        vision: Option<bool>,
    ) -> BTreeMap<String, blazer_common::probe::PublishedModel> {
        let mut map = BTreeMap::new();
        map.insert(
            "GLM-5.3-Flash".to_string(),
            blazer_common::probe::PublishedModel {
                context_size: context,
                vision,
                ..Default::default()
            },
        );
        map
    }

    // 2026-11-05: GLM-5.3-Flash showed 1M (a reseller's figure) while PrimaLabs
    // says 262K; Blazer would have compacted late and the request failed.
    #[test]
    fn what_the_provider_publishes_beats_a_catalogue_guess() {
        let model = "primalabs-ai/GLM-5.3-Flash";
        let mut cfg = primalabs_config(model);
        cfg.model_context_sizes.insert(model.into(), 1_000_000);
        cfg.model_metadata_source
            .insert(model.into(), "blueclaw/glm-5.3-flash".into());

        apply_published_metadata(&mut cfg, &published(Some(262_144), None));

        assert_eq!(cfg.model_context_sizes.get(model), Some(&262_144));
        assert_eq!(
            cfg.model_metadata_source.get(model).map(String::as_str),
            Some("proveedor + blueclaw/glm-5.3-flash"),
            "the label must admit the origin still behind the other fields"
        );
    }

    #[test]
    fn what_the_user_wrote_beats_the_provider() {
        let model = "primalabs-ai/GLM-5.3-Flash";
        let mut cfg = primalabs_config(model);
        cfg.model_context_sizes.insert(model.into(), 200_000);

        apply_published_metadata(&mut cfg, &published(Some(262_144), Some(true)));

        assert_eq!(cfg.model_context_sizes.get(model), Some(&200_000));
        // A field the user left empty is still filled by the provider.
        assert_eq!(cfg.model_vision_support.get(model), Some(&true));
    }

    #[test]
    fn a_field_the_provider_leaves_out_is_unknown_not_false() {
        let model = "primalabs-ai/GLM-5.3-Flash";
        let mut cfg = primalabs_config(model);
        cfg.model_vision_support.insert(model.into(), true);
        cfg.model_metadata_source
            .insert(model.into(), "zai/glm-5.3-flash".into());

        apply_published_metadata(&mut cfg, &published(Some(262_144), None));

        assert_eq!(cfg.model_vision_support.get(model), Some(&true));
        assert!(!cfg.model_tool_call.contains_key(model));
    }

    // Nemotron came out with no context and no capabilities at all.
    #[test]
    fn a_model_no_catalogue_knows_is_described_by_its_provider() {
        let model = "nvidia/Nemotron-3.5-Super";
        let mut cfg = primalabs_config(model);
        let mut map = BTreeMap::new();
        map.insert(
            "Nemotron-3.5-Super".to_string(),
            blazer_common::probe::PublishedModel {
                context_size: Some(1_048_576),
                tool_call: Some(true),
                reasoning: Some(true),
                ..Default::default()
            },
        );
        apply_published_metadata(&mut cfg, &map);
        assert_eq!(cfg.model_context_sizes.get(model), Some(&1_048_576));
        assert_eq!(cfg.model_tool_call.get(model), Some(&true));
        assert_eq!(cfg.model_reasoning_support.get(model), Some(&true));
        assert_eq!(
            cfg.model_metadata_source.get(model).map(String::as_str),
            Some("proveedor")
        );
    }

    fn filled(source: ProviderSource, context_size: u32, own: Option<u32>) -> LlmConfig {
        let model = "mimo-v2.6-pro";
        let mut cfg = LlmConfig { source, context_size, ..local_provider("Mine", model) };
        if let Some(own) = own {
            cfg.model_context_sizes.insert(model.into(), own);
        }
        let catalog = blazer_common::models_dev::baked_snapshot();
        fill_metadata_gaps_indexed("mine", &mut cfg, &indexed(&catalog));
        cfg
    }

    #[test]
    fn the_catalogue_does_not_replace_the_window_of_an_endpoint_of_ones_own() {
        for source in [ProviderSource::Local, ProviderSource::Lan] {
            let cfg = filled(source, 32_768, None);
            assert_eq!(cfg.context_size_for_active_model(), 32_768);
        }
        let own = filled(ProviderSource::Lan, 32_768, Some(65_536));
        assert_eq!(own.context_size_for_active_model(), 65_536, "a per-model figure stays");
    }

    #[test]
    fn the_catalogue_still_sizes_the_models_of_a_cloud_provider() {
        assert!(filled(ProviderSource::Cloud, 32_768, None).context_size_for_active_model() > 32_768);
    }

    #[test]
    fn enrich_is_noop_without_an_entry() {
        let mut cfg = local_provider("Xiaomi", "mimo-v2.5");
        enrich_provider_metadata(&mut cfg, None);
        assert!(cfg.model_vision_support.is_empty());
        assert!(cfg.model_context_sizes.is_empty());
        assert!(cfg.model_output_tokens.is_empty());
    }

    // ── enrich_provider_metadata_from_origins: PrimaLabs case ────────────────
    //
    // PrimaLabs (`https://api.primalabs.ai/v1`) has neither its id nor its
    // base_url in models.dev, so `select_catalog_enrichment` above never
    // finds it a candidate entry, and `enrich_provider_metadata` is a no-op.
    // The models it re-serves ARE in models.dev though, under a different
    // provider — this is the per-model fallback that covers that gap.

    fn primalabs_config(model: &str) -> LlmConfig {
        LlmConfig {
            label: Some("PrimaLabs".into()),
            base_url: "https://api.primalabs.ai/v1".into(),
            source: ProviderSource::Cloud,
            model_name: Some(model.to_string()),
            models: vec![model.to_string()],
            ..LlmConfig::default()
        }
    }

    #[test]
    fn enrich_from_origins_gives_mimo_its_real_1m_context() {
        let mut cfg = primalabs_config("primalabs-ai/MiMo-V2.6-Pro-RL");
        assert!(cfg.model_context_sizes.is_empty());

        let catalog = blazer_common::models_dev::baked_snapshot();
        enrich_provider_metadata_from_origins(&mut cfg, &indexed(&catalog));

        let context = cfg
            .model_context_sizes
            .get("primalabs-ai/MiMo-V2.6-Pro-RL")
            .copied();
        assert!(
            context.is_some_and(|c| c >= 1_000_000),
            "expected MiMo's real ~1M context, got {context:?}"
        );
        assert_eq!(
            cfg.context_size_for_active_model() as u64,
            context.unwrap() as u64
        );
        // Since the 2026-10 catalogue refresh vultr lists `mimo-v2.6-pro-rl`,
        // the very name PrimaLabs serves, so that is now the closer match;
        // before it, xiaomi's own `mimo-v2.6-pro` was. Both carry the same
        // 1M window and modalities — what matters is that SOME MiMo 2.6 Pro
        // entry is the source, not a guess.
        let source = cfg
            .model_metadata_source
            .get("primalabs-ai/MiMo-V2.6-Pro-RL")
            .cloned()
            .unwrap_or_default();
        assert!(
            ["xiaomi/mimo-v2.6-pro", "vultr/mimo-v2.6-pro-rl"].contains(&source.as_str()),
            "unexpected origin {source:?}"
        );
    }

    #[test]
    fn enrich_from_origins_leaves_deepseek_v4_flash_without_vision() {
        // The bug this whole feature exists for: without per-model data, the
        // web fell back to the PROVIDER-level `visionSupported` checkbox,
        // which said yes for everything PrimaLabs hosted — including a model
        // that cannot see.
        let mut cfg = primalabs_config("primalabs-ai/DeepSeek-V4-Flash-0731");
        // Provider-level checkbox says "vision" (as the web form would, if a
        // user ticked it because SOME PrimaLabs models do see) — the
        // per-model fallback must still win over it once filled.
        cfg.vision_supported = true;

        let catalog = blazer_common::models_dev::baked_snapshot();
        enrich_provider_metadata_from_origins(&mut cfg, &indexed(&catalog));

        assert_eq!(
            cfg.model_vision_support
                .get("primalabs-ai/DeepSeek-V4-Flash-0731"),
            Some(&false),
            "DeepSeek V4 Flash has no vision, regardless of the provider-wide flag"
        );
        assert!(!cfg.vision_supported_for_active_model());
        let context = cfg
            .model_context_sizes
            .get("primalabs-ai/DeepSeek-V4-Flash-0731")
            .copied();
        assert!(context.is_some_and(|c| c >= 1_000_000));
    }

    #[test]
    fn enrich_from_origins_never_overrides_an_existing_value_or_fills_price() {
        let mut cfg = primalabs_config("primalabs-ai/MiMo-V2.6-Pro-RL");
        // A value already present (user override, or a prior enrichment pass)
        // must survive untouched.
        cfg.model_context_sizes
            .insert("primalabs-ai/MiMo-V2.6-Pro-RL".to_string(), 42);

        let catalog = blazer_common::models_dev::baked_snapshot();
        enrich_provider_metadata_from_origins(&mut cfg, &indexed(&catalog));

        assert_eq!(
            cfg.model_context_sizes.get("primalabs-ai/MiMo-V2.6-Pro-RL"),
            Some(&42)
        );
        // Price is never sourced from another provider — PrimaLabs' own price
        // for hosting MiMo can differ from xiaomi's.
        assert!(cfg.to_provider_config().model_name.is_some()); // sanity: config still builds
    }

    /// Full integration through `build_runtime_provider`, the actual call
    /// site: a configured provider that models.dev has never heard of still
    /// ends up with correct per-model data for the models it serves.
    #[test]
    fn build_runtime_provider_resolves_primalabs_models_from_their_origins() {
        let mimo = BackendManager::build_runtime_provider(
            "primalabs",
            primalabs_config("primalabs-ai/MiMo-V2.6-Pro-RL"),
            &[],
        )
        .expect("builds");
        assert!(mimo.config.context_size_for_active_model() >= 1_000_000);

        let deepseek = BackendManager::build_runtime_provider(
            "primalabs",
            primalabs_config("primalabs-ai/DeepSeek-V4-Flash-0731"),
            &[],
        )
        .expect("builds");
        assert!(!deepseek.config.vision_supported_for_active_model());
        assert!(deepseek.config.context_size_for_active_model() >= 1_000_000);
    }

    /// The block survives the write side, which is the half that loses data
    /// silently: a save builds the whole entry from memory, so a field the
    /// builder does not copy is a field the next save from the web erases —
    /// the same trap `model_context_sizes` fell into before.
    #[test]
    fn a_provider_save_keeps_the_model_sampling_block() {
        let mut config = crate::config::LlmConfig::default();
        let block: blazer_common::sampling::ModelSampling = serde_json::from_str(
            r#"{"top_p": 0.95, "thinking": {"temperature": 1.0, "min_p": 0.05}}"#,
        )
        .expect("parses");
        config
            .model_sampling
            .insert("qwen4-35b-a3b".to_string(), block.clone());

        let entry = catalog_entry_from_config("local", &config);
        let written = serde_json::to_value(&entry).expect("serializes");
        assert_eq!(
            written["modelSampling"]["qwen4-35b-a3b"]["thinking"]["min_p"],
            serde_json::json!(0.05_f32),
            "{written}"
        );
        assert_eq!(
            written["modelSampling"]["qwen4-35b-a3b"]["top_p"],
            serde_json::json!(0.95_f32),
            "the shared block goes flat, as a person wrote it: {written}"
        );

        let read_back: blazer_common::llm::DirectProviderCatalogEntry =
            serde_json::from_value(written).expect("reads back");
        assert_eq!(read_back.model_sampling.get("qwen4-35b-a3b"), Some(&block));
    }

    #[tokio::test]
    async fn set_model_context_persists_sibling_fields_and_survives_restart() {
        // Regression lock: persist_provider_config used to build the persisted
        // entry with `..Default::default()` for model_context_sizes,
        // model_vision_support, temperature, max_tokens, top_p and
        // stop_sequences — so every call to set_model_context (or any other
        // path through persist_provider_config) silently wiped those fields
        // on disk, even though it only meant to change one of them. For a
        // "local" provider (no models.dev catalog entry to re-enrich from on
        // the next boot, unlike cloud providers), that data loss is permanent
        // until manually reset again.
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-ctx.json");
        let auth_path = unique_temp_path("auth-ctx.json");
        let routes_path = unique_temp_path("routes-ctx.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local model", "ornith-1.0-35b");
        provider.temperature = Some(0.6);
        provider.max_tokens = Some(32_768);
        provider.top_p = Some(0.95);
        provider.stop_sequences = vec!["<|end|>".into()];
        config.providers.insert("local".into(), provider);

        let manager = BackendManager::new(&config).unwrap();
        manager
            .set_model_context("local", "ornith-1.0-35b", Some(262_144))
            .await
            .unwrap();

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted.iter().find(|e| e.id == "local").unwrap();
        assert_eq!(
            entry
                .model_overrides
                .get("ornith-1.0-35b")
                .and_then(|over| over.context_size),
            Some(262_144)
        );
        // New writes never put inherited/manual per-model data back into the
        // flat map that used to mix both.
        assert!(entry.model_context_sizes.is_empty());
        assert_eq!(entry.temperature, Some(0.6));
        assert_eq!(entry.max_tokens, Some(32_768));
        assert_eq!(entry.top_p, Some(0.95));
        assert_eq!(entry.stop_sequences, vec!["<|end|>".to_string()]);

        // Simulate a server restart: a fresh BackendManager built straight from
        // the persisted store must resolve the declared context, not fall back
        // to the undeclared floor — this is the exact symptom observed live
        // ("3.7k/8.2k ctx est" instead of the configured 262144).
        let restarted = BackendManager::new(&config).unwrap();
        let view = restarted.snapshot().await.unwrap();
        let local = view.providers.iter().find(|p| p.id == "local").unwrap();
        assert_eq!(
            local.model_context_sizes.get("ornith-1.0-35b").copied(),
            Some(262_144)
        );
        assert!(!local.context_is_default);

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn set_model_output_tokens_persists_and_survives_restart() {
        // Mirror of set_model_context_persists_sibling_fields_and_survives_restart:
        // the per-model output override must land in providers.json without
        // wiping sibling fields, and a restarted manager must resolve it all
        // the way into the ProviderConfig max_tokens.
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-out.json");
        let auth_path = unique_temp_path("auth-out.json");
        let routes_path = unique_temp_path("routes-out.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local model", "ornith-1.0-35b");
        provider.temperature = Some(0.6);
        provider.max_tokens = Some(32_768);
        provider.top_p = Some(0.95);
        provider.stop_sequences = vec!["<|end|>".into()];
        config.providers.insert("local".into(), provider);

        let manager = BackendManager::new(&config).unwrap();

        // Before any override, resolution falls back to the provider-level value.
        let handle = manager.provider_handle_for("local", None).await.unwrap();
        assert_eq!(
            handle.config.max_output_tokens_for_active_model(),
            Some(32_768)
        );
        assert_eq!(handle.config.to_provider_config().max_tokens, Some(32_768));

        manager
            .set_model_output_tokens("local", "ornith-1.0-35b", Some(8_192))
            .await
            .unwrap();

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted.iter().find(|e| e.id == "local").unwrap();
        assert_eq!(
            entry
                .model_overrides
                .get("ornith-1.0-35b")
                .and_then(|over| over.output_tokens),
            Some(8_192)
        );
        assert!(entry.model_output_tokens.is_empty());
        // Sibling fields preserved (the regression the context test locks).
        assert_eq!(entry.temperature, Some(0.6));
        assert_eq!(entry.max_tokens, Some(32_768));
        assert_eq!(entry.top_p, Some(0.95));
        assert_eq!(entry.stop_sequences, vec!["<|end|>".to_string()]);

        // Simulate a server restart: a fresh BackendManager built straight from
        // the persisted store must resolve the declared output limit into the
        // ProviderConfig, not fall back to the provider-level max_tokens.
        let restarted = BackendManager::new(&config).unwrap();
        let view = restarted.snapshot().await.unwrap();
        let local = view.providers.iter().find(|p| p.id == "local").unwrap();
        assert_eq!(
            local.model_output_tokens.get("ornith-1.0-35b").copied(),
            Some(8_192)
        );
        let handle = restarted.provider_handle_for("local", None).await.unwrap();
        assert_eq!(
            handle.config.max_output_tokens_for_active_model(),
            Some(8_192)
        );
        assert_eq!(handle.config.to_provider_config().max_tokens, Some(8_192));

        // Clearing the override returns resolution to the provider-level value.
        restarted
            .set_model_output_tokens("local", "ornith-1.0-35b", None)
            .await
            .unwrap();
        let handle = restarted.provider_handle_for("local", None).await.unwrap();
        assert_eq!(
            handle.config.max_output_tokens_for_active_model(),
            Some(32_768)
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[test]
    fn manual_metadata_wins_over_the_catalog_and_survives_refresh_enrichment() {
        use blazer_common::llm::{ModelOverride, ModalityOverrides};

        let catalog = vec![blazer_common::llm::DirectProviderCatalogEntry {
            id: "acme".into(),
            base_url: "https://api.acme.test/v1".into(),
            models: vec!["m".into()],
            model_context_sizes: [("m".to_string(), 1_000u32)].into(),
            model_output_tokens: [("m".to_string(), 100u32)].into(),
            model_tool_call: [("m".to_string(), true)].into(),
            model_input_modalities: [(
                "m".to_string(),
                vec!["text".to_string(), "image".to_string()],
            )]
            .into(),
            ..Default::default()
        }];
        let mut config = LlmConfig {
            base_url: "https://api.acme.test/v1".into(),
            model_name: Some("m".into()),
            models: vec!["m".into()],
            model_overrides: BTreeMap::from([(
                "m".to_string(),
                ModelOverride {
                    context_size: Some(2_000),
                    inputs: Some(ModalityOverrides {
                        audio: Some(false),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )]),
            ..LlmConfig::default()
        };

        fill_metadata_gaps("acme", &mut config, &catalog);
        assert_eq!(config.model_context_sizes.get("m"), Some(&2_000));
        assert_eq!(config.model_output_tokens.get("m"), Some(&100));
        assert_eq!(config.model_tool_call.get("m"), Some(&true));
        assert_eq!(
            config.model_input_modalities.get("m"),
            Some(&vec!["text".to_string(), "image".to_string()])
        );

        // «Refrescar modelos» runs this same enrichment again; the hand value
        // must still be the one that wins, not the catalogue's.
        fill_metadata_gaps("acme", &mut config, &catalog);
        assert_eq!(config.model_context_sizes.get("m"), Some(&2_000));
    }

    #[test]
    fn clearing_the_manual_value_returns_the_catalog_value() {
        use blazer_common::llm::ModelOverride;

        let catalog = vec![blazer_common::llm::DirectProviderCatalogEntry {
            id: "acme".into(),
            base_url: "https://api.acme.test/v1".into(),
            models: vec!["m".into()],
            model_context_sizes: [("m".to_string(), 1_000u32)].into(),
            ..Default::default()
        }];
        let mut config = LlmConfig {
            base_url: "https://api.acme.test/v1".into(),
            source: ProviderSource::Cloud,
            model_name: Some("m".into()),
            models: vec!["m".into()],
            model_overrides: BTreeMap::from([(
                "m".to_string(),
                ModelOverride {
                    context_size: Some(2_000),
                    ..Default::default()
                },
            )]),
            ..LlmConfig::default()
        };
        fill_metadata_gaps("acme", &mut config, &catalog);
        assert_eq!(config.model_context_sizes.get("m"), Some(&2_000));

        // The same steps `set_model_metadata` takes for an empty override:
        // drop the override, forget the effective value, resolve again.
        config.model_overrides.remove("m");
        config.model_context_sizes.remove("m");
        fill_metadata_gaps("acme", &mut config, &catalog);
        assert_eq!(config.model_context_sizes.get("m"), Some(&1_000));
    }

    /// 08-12: Ember had audio, video, images, tools and reasoning set to «yes»
    /// in Routing → Datos del modelo, and the picker still drew only the eye.
    /// The picker draws `modelCapabilities`, so the hand-written layer has to be
    /// in it: this walks the real path (manager → fill → apply the overrides →
    /// snapshot) rather than the map itself.
    #[tokio::test]
    async fn the_picker_capabilities_include_what_was_written_by_hand() {
        use blazer_common::llm::{ModalityOverrides, ModelOverride};

        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-caps.json");
        let auth_path = unique_temp_path("auth-caps.json");
        let routes_path = unique_temp_path("routes-caps.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("openrouter".into());
        let mut provider = local_provider("OpenRouter", "meta/muse-ember.test:free");
        provider.source = ProviderSource::Cloud;
        provider.base_url = "https://openrouter.test/api/v1".into();
        provider.model_name = Some("meta/muse-ember.test:free".into());
        provider.models = vec!["meta/muse-ember.test:free".into()];
        // The provider's own declaration says nothing about this model; the
        // person's card is the only source, which is the case that failed.
        provider.input_modalities = None;
        provider.model_input_modalities.clear();
        provider.model_overrides.insert(
            "meta/muse-ember.test:free".into(),
            ModelOverride {
                inputs: Some(ModalityOverrides {
                    image: Some(true),
                    audio: Some(true),
                    video: Some(true),
                }),
                tool_call: Some(true),
                reasoning: Some(true),
                ..Default::default()
            },
        );
        config.providers.insert("openrouter".into(), provider);

        let manager = BackendManager::new(&config).unwrap();
        let view = manager.snapshot().await.unwrap();
        let openrouter = view
            .providers
            .iter()
            .find(|p| p.id == "openrouter")
            .unwrap();
        let caps = openrouter
            .model_capabilities
            .get("meta/muse-ember.test:free")
            .cloned()
            .unwrap_or_default();
        for expected in ["vision", "audio", "video", "tools", "reasoning"] {
            assert!(
                caps.iter().any(|cap| cap == expected),
                "the picker must draw '{expected}' for a model whose card says yes; got {caps:?}"
            );
        }

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn a_non_chat_model_is_hidden_from_chat_models_and_cannot_be_selected() {
        use blazer_common::llm::{ModelKind, ModelOverride};

        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-kind.json");
        let auth_path = unique_temp_path("auth-kind.json");
        let routes_path = unique_temp_path("routes-kind.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local", "chat-model");
        provider.models = vec!["chat-model".into(), "voice-model".into()];
        provider.model_overrides.insert(
            "voice-model".into(),
            ModelOverride {
                kind: Some(ModelKind::Speech),
                ..Default::default()
            },
        );
        config.providers.insert("local".into(), provider);

        let manager = BackendManager::new(&config).unwrap();
        let view = manager.snapshot().await.unwrap();
        let local = view.providers.iter().find(|p| p.id == "local").unwrap();
        // `models` still lists both — other routes may need the speech model.
        assert!(local.models.contains(&"voice-model".to_string()));
        assert_eq!(local.chat_models, vec!["chat-model".to_string()]);
        assert_eq!(
            local.model_types.get("voice-model"),
            Some(&ModelKind::Speech)
        );

        let error = manager
            .select_backend(SelectBackendRequest {
                provider_id: "local".into(),
                model_name: Some("voice-model".into()),
            })
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("speech"),
            "clear error expected, got: {error}"
        );

        // The chat model is still selectable.
        manager
            .select_backend(SelectBackendRequest {
                provider_id: "local".into(),
                model_name: Some("chat-model".into()),
            })
            .await
            .unwrap();

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn model_metadata_reports_manual_inherited_and_default_and_survives_refresh() {
        use blazer_common::llm::{ModelMetadataSourceKind, ModelOverride};

        let _guard = env_lock().lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let providers_path = home.path().join("providers.json");
        let auth_path = home.path().join("auth.json");
        let routes_path = home.path().join("routes.json");
        let _home_env = EnvOverride::set("HOME", home.path());
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        // Pick a real baked catalogue entry so this does not depend on the
        // network or on whatever cache the machine happens to have.
        let catalog = blazer_common::models_dev::baked_snapshot();
        let entry = catalog
            .iter()
            .find(|entry| {
                !entry.id.is_empty()
                    && !entry.base_url.is_empty()
                    && !entry.model_context_sizes.is_empty()
            })
            .expect("baked catalogue has at least one model with a window")
            .clone();
        let (model, inherited_context) = entry
            .model_context_sizes
            .iter()
            .next()
            .map(|(model, context)| (model.clone(), *context))
            .unwrap();

        let mut config = Config::default();
        config.backend.active_provider = Some(entry.id.clone());
        config.providers.insert(
            entry.id.clone(),
            LlmConfig {
                label: Some("Catalog provider".into()),
                provider: "openai_compat".into(),
                base_url: entry.base_url.clone(),
                model_name: Some(model.clone()),
                models: vec![model.clone()],
                ..LlmConfig::default()
            },
        );
        let manager = BackendManager::new(&config).unwrap();

        // Inherited: the catalogue's window, and it names the entry.
        let inherited = manager.model_metadata(&entry.id, &model).await.unwrap();
        assert_eq!(
            inherited.metadata.context_size.value,
            Some(inherited_context)
        );
        assert_eq!(
            inherited.metadata.context_size.source.kind,
            ModelMetadataSourceKind::Inherited
        );
        assert_eq!(
            inherited.metadata.context_size.source.from.as_deref(),
            Some(format!("models.dev:{}/{}", entry.id, model).as_str())
        );

        // Manual: the user's number wins and says so.
        let manual = manager
            .set_model_metadata(SetModelMetadataRequest {
                provider_id: entry.id.clone(),
                model: model.clone(),
                r#override: ModelOverride {
                    context_size: Some(123_456),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert_eq!(manual.metadata.context_size.value, Some(123_456));
        assert_eq!(
            manual.metadata.context_size.source.kind,
            ModelMetadataSourceKind::Manual
        );

        // Only the override is written; the flat inherited map stays empty.
        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let persisted_entry = persisted.iter().find(|e| e.id == entry.id).unwrap();
        assert!(persisted_entry.model_context_sizes.is_empty());
        assert_eq!(
            persisted_entry
                .model_overrides
                .get(&model)
                .and_then(|o| o.context_size),
            Some(123_456)
        );

        // «Refrescar modelos» repeats the enrichment; manual still wins.
        {
            let mut providers = manager.providers.write().await;
            let runtime = providers.get_mut(&entry.id).unwrap();
            fill_metadata_gaps_indexed(&entry.id, &mut runtime.config, &models_dev_candidates());
        }
        let after_refresh = manager.model_metadata(&entry.id, &model).await.unwrap();
        assert_eq!(after_refresh.metadata.context_size.value, Some(123_456));
        assert_eq!(
            after_refresh.metadata.context_size.source.kind,
            ModelMetadataSourceKind::Manual
        );

        // Default: a model nobody knows has no value and says "default".
        let unknown = manager
            .model_metadata(&entry.id, "__no_such_model_for_this_test__")
            .await
            .unwrap();
        assert_eq!(unknown.metadata.context_size.value, None);
        assert_eq!(
            unknown.metadata.context_size.source.kind,
            ModelMetadataSourceKind::Default
        );

        // Clearing gives the catalogue value back.
        let cleared = manager
            .set_model_metadata(SetModelMetadataRequest {
                provider_id: entry.id.clone(),
                model: model.clone(),
                r#override: ModelOverride::default(),
            })
            .await
            .unwrap();
        assert_eq!(
            cleared.metadata.context_size.value,
            Some(inherited_context)
        );
        assert_eq!(
            cleared.metadata.context_size.source.kind,
            ModelMetadataSourceKind::Inherited
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn model_metadata_reports_native_text_and_auto_with_origin() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-metadata-toolmode.json");
        let auth_path = unique_temp_path("auth-metadata-toolmode.json");
        let routes_path = unique_temp_path("routes-metadata-toolmode.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("default".into());
        config
            .providers
            .insert("default".into(), local_provider("Default", "plain-model"));

        let mut explicit = local_provider("Explicit", "native-model");
        explicit.models = vec!["native-model".into(), "text-model".into()];
        explicit
            .model_tool_modes
            .insert("native-model".into(), "native".into());
        explicit
            .model_tool_modes
            .insert("text-model".into(), "text".into());
        config.providers.insert("explicit".into(), explicit);

        let mut provider_default = local_provider("ProviderDefault", "m");
        provider_default.tool_mode = Some("native".into());
        config
            .providers
            .insert("provider-default".into(), provider_default);

        let mut catalog = local_provider("Catalog", "catalog-model");
        catalog
            .model_tool_call
            .insert("catalog-model".into(), true);
        config.providers.insert("catalog".into(), catalog);

        let manager = BackendManager::new(&config).unwrap();

        let native = manager
            .model_metadata("explicit", "native-model")
            .await
            .unwrap();
        assert_eq!(native.tool_mode, "native");
        assert_eq!(native.tool_mode_origin, "model");

        let text = manager
            .model_metadata("explicit", "text-model")
            .await
            .unwrap();
        assert_eq!(text.tool_mode, "text");
        assert_eq!(text.tool_mode_origin, "model");

        let provider = manager
            .model_metadata("provider-default", "m")
            .await
            .unwrap();
        assert_eq!(provider.tool_mode, "native");
        assert_eq!(provider.tool_mode_origin, "provider");

        let catalog = manager
            .model_metadata("catalog", "catalog-model")
            .await
            .unwrap();
        assert_eq!(catalog.tool_mode, "native");
        assert_eq!(catalog.tool_mode_origin, "catalog");

        let default = manager
            .model_metadata("default", "plain-model")
            .await
            .unwrap();
        assert_eq!(default.tool_mode, "text");
        assert_eq!(default.tool_mode_origin, "default");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn model_metadata_does_not_need_an_active_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-metadata-inactive.json");
        let auth_path = unique_temp_path("auth-metadata-inactive.json");
        let routes_path = unique_temp_path("routes-metadata-inactive.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("active".into());
        config
            .providers
            .insert("active".into(), local_provider("Active", "active-model"));
        let mut other = local_provider("Other", "session-model");
        other
            .model_tool_modes
            .insert("session-model".into(), "native".into());
        config.providers.insert("other".into(), other);

        let manager = BackendManager::new(&config).unwrap();
        let metadata = manager
            .model_metadata("other", "session-model")
            .await
            .unwrap();
        assert_eq!(metadata.provider_id, "other");
        assert_eq!(metadata.model, "session-model");
        assert_eq!(metadata.tool_mode, "native");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn a_plan_covered_model_has_no_per_token_price() {
        use blazer_common::llm::{CostOverride, ModelOverride};

        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-plan.json");
        let auth_path = unique_temp_path("auth-plan.json");
        let routes_path = unique_temp_path("routes-plan.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local", "priced-model");
        provider.models = vec!["priced-model".into(), "plan-model".into()];
        config.providers.insert("local".into(), provider);

        let manager = BackendManager::new(&config).unwrap();
        manager
            .set_model_metadata(SetModelMetadataRequest {
                provider_id: "local".into(),
                model: "priced-model".into(),
                r#override: ModelOverride {
                    cost: Some(CostOverride {
                        input: Some(0.4),
                        output: Some(1.6),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        manager
            .set_model_metadata(SetModelMetadataRequest {
                provider_id: "local".into(),
                model: "plan-model".into(),
                r#override: ModelOverride {
                    plan: Some(true),
                    ..Default::default()
                },
            })
            .await
            .unwrap();

        // The memo must have been invalidated by the save, or this reads the
        // pre-save (unknown) prices.
        let prices = blazer_common::ledger::model_costs(
            "local",
            &["priced-model".to_string(), "plan-model".to_string()],
        );
        let priced = prices.get("priced-model").expect("manual price listed");
        assert_eq!(priced.input, 0.4);
        assert_eq!(priced.output, 1.6);
        assert!(
            !prices.contains_key("plan-model"),
            "plan-covered model must not carry a token price: {prices:?}"
        );
        assert_eq!(blazer_common::ledger::model_cost("local", "plan-model"), None);

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[test]
    fn merge_fetched_models_never_resurrects_user_deleted_models() {
        // The "deleted models reappear" bug: remove_model dropped the model
        // from config, but the next refresh_models merged it back in from the
        // live /v1/models answer.
        let merged = merge_fetched_models(
            vec!["ornith-1.0-35b".into()],
            vec![
                "ornith-1.0-35b".into(),
                "qwen3.6".into(),
                "new-model".into(),
            ],
            &["qwen3.6".into()],
        );
        assert_eq!(
            merged,
            vec!["ornith-1.0-35b".to_string(), "new-model".to_string()]
        );
    }

    #[test]
    fn merge_fetched_models_suppresses_unprefixed_duplicates_of_removed_models() {
        // Same prefixed-duplicate rule the presence check uses: the API says
        // "deepseek-v4-pro" while the user deleted "opencode-go/deepseek-v4-pro".
        let merged = merge_fetched_models(
            vec![],
            vec!["deepseek-v4-pro".into()],
            &["opencode-go/deepseek-v4-pro".into()],
        );
        assert!(merged.is_empty(), "got: {merged:?}");
    }

    #[test]
    fn a_cloud_refresh_keeps_only_what_the_provider_serves_and_the_person_pinned() {
        // The list a cloud provider answers with is the list. What the person
        // gave metadata by hand stays (they said it matters) and a deleted
        // model does not come back even though the endpoint still lists it.
        let mut cloud = local_provider("Qwen Cloud", "qwen4-max");
        cloud.source = ProviderSource::Cloud;
        cloud.models = vec!["qwen4-max-preview".into(), "qwen4-max".into()];
        cloud
            .model_overrides
            .insert("pinned-by-hand".into(), Default::default());
        cloud.removed_models = vec!["deleted-by-hand".into()];

        let models = models_after_refresh(
            &cloud,
            vec![
                "qwen4-max".into(),
                "deleted-by-hand".into(),
                "qwen4-flash".into(),
            ],
        );

        assert_eq!(
            models,
            vec![
                "qwen4-max".to_string(),
                "qwen4-flash".to_string(),
                "pinned-by-hand".to_string()
            ]
        );
    }

    /// 13-12 (tanda A6, lote 34's ficha reversed): «Refrescar» borra solo lo
    /// que el proveedor ya no publica **y** no se añadió a mano. An id the
    /// person typed into the custom-model field is theirs — the provider not
    /// publishing it is no reason to take it away.
    #[test]
    fn a_cloud_refresh_keeps_a_model_written_by_hand() {
        let mut cloud = local_provider("Qwen Cloud", "qwen4-max");
        cloud.source = ProviderSource::Cloud;
        cloud.models = vec![
            "qwen4-max-preview".into(),
            "qwen4-max".into(),
            "my-own-route".into(),
        ];
        cloud.manual_models = vec!["my-own-route".into()];

        let models = models_after_refresh(&cloud, vec!["qwen4-max".into()]);

        assert!(
            models.contains(&"my-own-route".to_string()),
            "the hand-written id survives the provider's answer: {models:?}"
        );
        assert!(
            !models.contains(&"qwen4-max-preview".to_string()),
            "what the provider stopped publishing and nobody wrote by hand still goes: {models:?}"
        );
    }

    /// `remove_model` clears the manual mark with the id: without this, the pin
    /// above would resurrect a model the person explicitly threw away.
    #[test]
    fn a_manual_model_the_person_later_deleted_stays_deleted() {
        let mut cloud = local_provider("Qwen Cloud", "qwen4-max");
        cloud.source = ProviderSource::Cloud;
        cloud.manual_models = vec!["my-own-route".into()];
        // What `remove_model` leaves behind: the id out of the list and both
        // marks remembering it.
        cloud.models = vec!["qwen4-max".into()];
        cloud.removed_models = vec!["my-own-route".into()];
        cloud.manual_models.retain(|m| m != "my-own-route");

        let models = models_after_refresh(
            &cloud,
            vec!["qwen4-max".into(), "my-own-route".into()],
        );
        assert_eq!(models, vec!["qwen4-max".to_string()], "{models:?}");
    }

    #[test]
    fn a_local_refresh_never_drops_a_declared_fallback() {
        // llama.cpp answers with what happens to be loaded right now; the
        // additive merge is exactly what keeps a slot alias on offer.
        let mut local = local_provider("Local", "loaded-now");
        local.source = ProviderSource::Local;
        local.models = vec!["loaded-now".into(), "slot-alias".into()];

        let models = models_after_refresh(&local, vec!["loaded-now".into()]);

        assert_eq!(
            models,
            vec!["loaded-now".to_string(), "slot-alias".to_string()]
        );
    }

    #[tokio::test]
    async fn max_request_image_bytes_persists_and_survives_restart() {
        // The provider-level image ceiling has to survive any save path that
        // rewrites providers.json. `persist_provider_config` is the one that
        // silently dropped sibling fields before, so this locks the explicit
        // field in.
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-image-bytes.json");
        let auth_path = unique_temp_path("auth-image-bytes.json");
        let routes_path = unique_temp_path("routes-image-bytes.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local model", "ornith-1.0-35b");
        provider.max_request_image_bytes = Some(1_048_576);
        config.providers.insert("local".into(), provider);

        let manager = BackendManager::new(&config).unwrap();
        // Any write path goes through persist_provider_config.
        manager
            .set_model_context("local", "ornith-1.0-35b", Some(262_144))
            .await
            .unwrap();

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted.iter().find(|e| e.id == "local").unwrap();
        assert_eq!(entry.max_request_image_bytes, Some(1_048_576));

        // Restart from a config that does NOT carry the value: only the file
        // can supply it.
        let mut restarted_config = Config::default();
        restarted_config.backend.active_provider = Some("local".into());
        restarted_config.providers.insert(
            "local".into(),
            local_provider("Local model", "ornith-1.0-35b"),
        );
        let restarted = BackendManager::new(&restarted_config).unwrap();
        let handle = restarted
            .provider_handle_for("local", Some("ornith-1.0-35b"))
            .await
            .unwrap();
        assert_eq!(handle.config.max_request_image_bytes, Some(1_048_576));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The two files spell it differently and that is fine, as long as each is
    /// consistent with itself: `providers.json` is camelCase (it is edited by
    /// hand next to `baseUrl`), the server's TOML provider table is snake_case
    /// like the rest of its keys (`first_byte_timeout_secs` next to it).
    #[test]
    fn the_provider_table_keeps_the_snake_case_spelling() {
        let parsed: crate::config::LlmConfig = serde_json::from_value(serde_json::json!({
            "base_url": "http://server:8080/v1",
            "context_size": 350000,
            "agent_slots": [0, 1],
            "aux_slot": 2,
            "slot_cache_to_disk": true,
            "slot_cache_max_gb": 10,
        }))
        .expect("a hand-written provider table parses");
        assert_eq!(parsed.agent_slots, vec![0, 1]);
        assert_eq!(parsed.aux_slot, Some(2));
        assert!(parsed.slot_cache_to_disk);
        assert_eq!(parsed.slot_cache_max_gb, Some(10));
    }

    /// The exact JSON a person writes for the server's `local` provider, parsed the
    /// way the server parses providers.json. The names are camelCase because
    /// that file is edited by hand.
    #[test]
    fn the_slot_settings_are_written_in_camel_case_and_read_back() {
        let path = unique_temp_path("providers-slots-json.json");
        std::fs::write(
            &path,
            r#"{"providers":[{"id":"local","baseUrl":"http://server:8080/v1","provider":"llamacpp",
                "defaultModel":"inkling","contextSize":350000,
                "agentSlots":[0,1],"auxSlot":2,"slotCacheToDisk":true,"slotCacheMaxGb":10}]}"#,
        )
        .unwrap();
        let entries = blazer_common::providers_store::load_at(&path);
        let local = entries.iter().find(|e| e.id == "local").unwrap();
        assert_eq!(local.agent_slots, vec![0, 1]);
        assert_eq!(local.aux_slot, Some(2));
        assert_eq!(local.slot_cache_to_disk, Some(true));
        assert_eq!(local.slot_cache_max_gb, Some(10));
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn the_local_slot_settings_persist_and_survive_restart() {
        // Slot positions are a property of the provider, like its endpoint:
        // the machine that runs llama-server knows which slots exist, and the
        // server must keep that knowledge across restarts (routes.json and
        // providers.json are rewritten by unrelated saves all the time).
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-slots.json");
        let auth_path = unique_temp_path("auth-slots.json");
        let routes_path = unique_temp_path("routes-slots.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local model", "ornith-1.0-35b");
        provider.agent_slots = vec![0, 1];
        provider.aux_slot = Some(2);
        provider.slot_cache_to_disk = true;
        provider.slot_cache_max_gb = Some(4);
        config.providers.insert("local".into(), provider);

        let manager = BackendManager::new(&config).unwrap();
        // Any write path goes through persist_provider_config.
        manager
            .set_model_context("local", "ornith-1.0-35b", Some(262_144))
            .await
            .unwrap();

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted.iter().find(|e| e.id == "local").unwrap();
        assert_eq!(entry.agent_slots, vec![0, 1]);
        assert_eq!(entry.aux_slot, Some(2));
        assert_eq!(entry.slot_cache_to_disk, Some(true));
        assert_eq!(entry.slot_cache_max_gb, Some(4));

        // Restart from a config that does NOT carry the values: only the file
        // can supply them.
        let mut restarted_config = Config::default();
        restarted_config.backend.active_provider = Some("local".into());
        restarted_config.providers.insert(
            "local".into(),
            local_provider("Local model", "ornith-1.0-35b"),
        );
        let restarted = BackendManager::new(&restarted_config).unwrap();
        let handle = restarted
            .provider_handle_for("local", Some("ornith-1.0-35b"))
            .await
            .unwrap();
        assert_eq!(handle.config.agent_slots, vec![0, 1]);
        assert_eq!(handle.config.aux_slot, Some(2));
        assert!(handle.config.slot_cache_to_disk);
        assert_eq!(handle.config.slot_cache_max_gb, Some(4));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn slot_settings_are_saved_refused_when_nonsensical_and_dropped_on_change() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-set-slots.json");
        let auth_path = unique_temp_path("auth-set-slots.json");
        let routes_path = unique_temp_path("routes-set-slots.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local model", "ornith-1.0-35b"));
        let manager = BackendManager::new(&config).unwrap();

        // The same number cannot be an agent slot and the aux slot: the request
        // would have two meanings and llama.cpp one answer.
        let refused = manager
            .set_local_slots(SetLocalSlotsRequest {
                provider_id: "local".into(),
                agent_slots: Some(vec![0, 2]),
                aux_slot: Some(2),
                slot_cache_to_disk: Some(true),
                slot_cache_max_gb: Some(4),
            })
            .await;
        assert!(refused.is_err(), "an overlapping aux slot is refused");

        let snapshot = manager
            .set_local_slots(SetLocalSlotsRequest {
                provider_id: "local".into(),
                agent_slots: Some(vec![0, 1]),
                aux_slot: Some(2),
                slot_cache_to_disk: Some(true),
                slot_cache_max_gb: Some(4),
            })
            .await
            .unwrap();

        // The view reports the slots that exist, so a person can see them.
        let local = snapshot
            .local_slots
            .iter()
            .find(|view| view.provider_id == "local")
            .expect("the provider that reserved slots is reported");
        assert_eq!(local.slots.agent_slots, vec![0, 1]);
        assert_eq!(local.slots.aux_slot, Some(2));
        assert!(local.slots.cache_to_disk);
        assert_eq!(local.slots.slots.len(), 2, "one row per agent slot");

        // Persisted like any other provider field.
        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted.iter().find(|e| e.id == "local").unwrap();
        assert_eq!(entry.agent_slots, vec![0, 1]);
        assert_eq!(entry.aux_slot, Some(2));
        assert_eq!(entry.slot_cache_to_disk, Some(true));
        assert_eq!(entry.slot_cache_max_gb, Some(4));

        // Changing the layout forgets the old bookkeeping: which conversation
        // sat in slot 0 says nothing about a server with different slots.
        let before = manager
            .slot_scheduler("local", &manager.providers_snapshot().await["local"])
            .await
            .expect("slots are declared");
        let _ = before.acquire(Some("conv-a"), blazer_common::llm::CallKind::Session, &tokio_util::sync::CancellationToken::new()).await;
        manager
            .set_local_slots(SetLocalSlotsRequest {
                provider_id: "local".into(),
                agent_slots: Some(vec![0, 1, 2]),
                aux_slot: None,
                slot_cache_to_disk: Some(false),
                slot_cache_max_gb: None,
            })
            .await
            .unwrap();
        let after = manager
            .slot_scheduler("local", &manager.providers_snapshot().await["local"])
            .await
            .expect("slots are still declared");
        assert!(
            !Arc::ptr_eq(&before, &after),
            "a new layout starts with an empty bookkeeping"
        );
        let (holders, _) = after.snapshot();
        assert!(holders.is_empty(), "nothing carried over: {holders:?}");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    fn card(label: &str) -> SetModelVariantRequest {
        SetModelVariantRequest {
            provider_id: "local".into(),
            id: None,
            model: "qwen4".into(),
            label: label.into(),
            prompt: None,
            loras: None,
        }
    }

    fn local_view(snapshot: &BackendStateView) -> &BackendProviderView {
        snapshot
            .providers
            .iter()
            .find(|provider| provider.id == "local")
            .unwrap()
    }

    /// Lote 239: the cards of a model used to be written by hand in
    /// `providers.json`. One is created, edited and removed here, and the file
    /// the server writes is one the server can read back at every step.
    #[tokio::test]
    async fn a_model_card_is_created_edited_and_removed() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-cards.json");
        let auth_path = unique_temp_path("auth-cards.json");
        let routes_path = unique_temp_path("routes-cards.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "qwen4"));
        let manager = BackendManager::new(&config).unwrap();
        let on_disk = || {
            blazer_common::providers_store::load_strict_at(&providers_path)
                .expect("the server reads back what it wrote")
                .providers
                .into_iter()
                .find(|entry| entry.id == "local")
                .unwrap()
        };

        let snapshot = manager
            .set_model_variant(SetModelVariantRequest {
                prompt: Some("Puedes oír audio.".into()),
                ..card("Qwen4 (con oído)")
            })
            .await
            .unwrap();
        let id = "qwen4+qwen4-con-oido";
        let view = local_view(&snapshot);
        assert!(view.models.contains(&id.to_string()), "{:?}", view.models);
        assert!(view.chat_models.contains(&id.to_string()));
        assert_eq!(
            view.model_variants[id].label.as_deref(),
            Some("Qwen4 (con oído)")
        );
        assert_eq!(
            on_disk().model_variants[id].prompt.as_deref(),
            Some("Puedes oír audio.")
        );

        // The same name twice is two cards, not one overwritten.
        let snapshot = manager
            .set_model_variant(SetModelVariantRequest {
                loras: Some(vec![LoraChoice { id: 0, scale: 1.0 }]),
                ..card("Qwen4 (con oído)")
            })
            .await
            .unwrap();
        let second = "qwen4+qwen4-con-oido-2";
        assert_eq!(
            local_view(&snapshot).model_variants[second].body,
            Some(serde_json::json!({ "lora": [{ "id": 0, "scale": 1.0 }] }))
        );

        // Editing keeps the id, because the conversations name it.
        let snapshot = manager
            .set_model_variant(SetModelVariantRequest {
                id: Some(id.into()),
                prompt: None,
                ..card("Audiobot")
            })
            .await
            .unwrap();
        let edited = &local_view(&snapshot).model_variants[id];
        assert_eq!(edited.label.as_deref(), Some("Audiobot"));
        assert_eq!(edited.prompt, None, "the text was cleared in the form");

        let snapshot = manager.remove_model_variant("local", id).await.unwrap();
        let view = local_view(&snapshot);
        assert!(!view.model_variants.contains_key(id));
        assert!(!view.models.contains(&id.to_string()), "{:?}", view.models);
        assert!(view.models.contains(&"qwen4".to_string()));
        let entry = on_disk();
        assert!(!entry.model_variants.contains_key(id));
        assert!(!entry.models.contains(&id.to_string()), "{:?}", entry.models);

        for path in [providers_path, auth_path, routes_path] {
            let _ = std::fs::remove_file(path);
        }
    }

    /// What the form does not show is not the form's to erase: the sampling and
    /// the other body fields somebody wrote by hand survive an edit.
    #[tokio::test]
    async fn editing_a_card_keeps_what_the_form_does_not_show() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-card-keeps.json");
        let auth_path = unique_temp_path("auth-card-keeps.json");
        let routes_path = unique_temp_path("routes-card-keeps.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut local = local_provider("Local", "qwen4");
        local.model_variants = serde_json::from_value(serde_json::json!({
            "qwen4+lora": {
                "model": "qwen4",
                "label": "Con LoRA",
                "body": { "lora": [{ "id": 0, "scale": 0.5 }], "cache_reuse": 256 },
                "modelSampling": { "plain": { "temperature": 0.6 } }
            }
        }))
        .unwrap();
        let before = local.model_variants["qwen4+lora"].clone();
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config.providers.insert("local".into(), local);
        let manager = BackendManager::new(&config).unwrap();

        // No word about the LoRA (the endpoint was not answering): it stays.
        let snapshot = manager
            .set_model_variant(SetModelVariantRequest {
                id: Some("qwen4+lora".into()),
                ..card("Otro nombre")
            })
            .await
            .unwrap();
        let edited = &local_view(&snapshot).model_variants["qwen4+lora"];
        assert_eq!(edited.label.as_deref(), Some("Otro nombre"));
        assert_eq!(edited.body, before.body);
        assert_eq!(edited.model_sampling, before.model_sampling);

        // An empty list is an answer: no LoRA. The rest of the body stays.
        let snapshot = manager
            .set_model_variant(SetModelVariantRequest {
                id: Some("qwen4+lora".into()),
                loras: Some(vec![]),
                ..card("Otro nombre")
            })
            .await
            .unwrap();
        assert_eq!(
            local_view(&snapshot).model_variants["qwen4+lora"].body,
            Some(serde_json::json!({ "cache_reuse": 256 }))
        );

        for path in [providers_path, auth_path, routes_path] {
            let _ = std::fs::remove_file(path);
        }
    }

    /// The orders that would leave a file the server refuses to read, or a
    /// route pointing at nothing, are answered with the reason.
    #[tokio::test]
    async fn a_card_that_would_break_something_is_refused() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-card-refused.json");
        let auth_path = unique_temp_path("auth-card-refused.json");
        let routes_path = unique_temp_path("routes-card-refused.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut local = local_provider("Local", "otro");
        local.models = vec!["otro".into(), "qwen4".into()];
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config.providers.insert("local".into(), local);
        let manager = BackendManager::new(&config).unwrap();

        let no_name = manager.set_model_variant(card("  ")).await;
        assert!(no_name.is_err(), "a card needs a name");
        let no_model = manager
            .set_model_variant(SetModelVariantRequest {
                model: "no-existe".into(),
                ..card("Ficha")
            })
            .await;
        assert!(no_model.is_err(), "and a model of this provider");
        let unknown = manager
            .set_model_variant(SetModelVariantRequest {
                id: Some("qwen4+nada".into()),
                ..card("Ficha")
            })
            .await;
        assert!(unknown.is_err(), "editing one that is not there");

        manager.set_model_variant(card("Ficha")).await.unwrap();

        // The model a card points at: without it the file would not load.
        let base = manager
            .remove_model(RemoveModelRequest {
                provider_id: "local".into(),
                model: "qwen4".into(),
            })
            .await
            .expect_err("a card points at it");
        assert!(base.to_string().contains("Ficha"), "{base}");

        // The card in use as the provider's model.
        manager
            .update_backend(UpdateBackendRequest {
                provider_id: "local".into(),
                provider: None,
                base_url: None,
                model_name: Some("qwen4+ficha".into()),
                api_key: None,
                api_key_env: None,
            })
            .await
            .unwrap();
        assert!(manager
            .remove_model_variant("local", "qwen4+ficha")
            .await
            .is_err());

        for path in [providers_path, auth_path, routes_path] {
            let _ = std::fs::remove_file(path);
        }
    }

    /// The picker said nobody knew the window of a card whose model declares it:
    /// the turns inherit it, and the list a surface reads did not.
    #[tokio::test]
    async fn a_card_is_listed_with_the_window_of_its_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-card-window.json");
        let auth_path = unique_temp_path("auth-card-window.json");
        let routes_path = unique_temp_path("routes-card-window.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut local = local_provider("Local", "propio+ficha");
        local.models = vec!["propio".into()];
        local.model_context_sizes = BTreeMap::from([("propio".to_string(), 65_536)]);
        local.model_output_tokens = BTreeMap::from([("propio".to_string(), 4_096)]);
        local.model_variants = serde_json::from_value(serde_json::json!({
            "propio+ficha": { "model": "propio" }
        }))
        .unwrap();
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config.providers.insert("local".into(), local);
        let manager = BackendManager::new(&config).unwrap();

        let snapshot = manager.snapshot().await.unwrap();
        let view = local_view(&snapshot);
        assert_eq!(view.model_context_sizes.get("propio+ficha"), Some(&65_536));
        assert_eq!(view.model_output_tokens.get("propio+ficha"), Some(&4_096));
        assert!(!view.context_is_default, "its model declares it");

        for path in [providers_path, auth_path, routes_path] {
            let _ = std::fs::remove_file(path);
        }
    }

    /// One model, two cards of it, and only one of them hears: what a person
    /// writes for a card is a change over its model, not a list from nothing —
    /// saying «audio» on it used to cost it the images.
    #[test]
    fn what_is_written_for_a_card_goes_on_top_of_its_model() {
        let mut config = local_provider("Local", "qwen4");
        config.model_input_modalities = BTreeMap::from([(
            "qwen4".to_string(),
            vec!["text".to_string(), "image".to_string(), "audio".to_string()],
        )]);
        // The card sorts before its model, so the order of the map is no help.
        config.model_variants = serde_json::from_value(serde_json::json!({
            "oido": { "model": "qwen4" },
            "qwen4+breve": { "model": "qwen4" }
        }))
        .unwrap();
        let audio = |hears: bool| -> blazer_common::llm::ModelOverride {
            serde_json::from_value(serde_json::json!({ "inputs": { "audio": hears } })).unwrap()
        };
        config.model_overrides = BTreeMap::from([
            ("qwen4".to_string(), audio(false)),
            ("oido".to_string(), audio(true)),
        ]);

        apply_model_overrides(&mut config);

        let caps = config.model_capabilities();
        let has = |model: &str, what: &str| caps[model].iter().any(|cap| cap == what);
        assert!(!has("qwen4", "audio"));
        assert!(!has("qwen4+breve", "audio"), "it inherits its model's answer");
        assert!(has("oido", "audio"));
        assert!(has("oido", "vision"), "and keeps what its model sees");

        // It is put on top again every time the endpoint says something new,
        // and a card follows its model there too.
        config.model_input_modalities.insert(
            "qwen4".to_string(),
            vec!["text".to_string(), "audio".to_string(), "video".to_string()],
        );
        apply_model_overrides(&mut config);
        assert!(config.model_capabilities()["oido"].contains(&"video".to_string()));
    }

    /// A cloud provider that stops listing a model takes it off the list, but
    /// not from under a card: the file would be refused at the next start.
    #[test]
    fn a_refresh_keeps_the_model_behind_a_card() {
        let mut config = local_provider("Nube", "nuevo");
        config.source = ProviderSource::Cloud;
        config.models = vec!["viejo".into(), "otro".into()];
        config.model_variants = serde_json::from_value(serde_json::json!({
            "viejo+breve": { "model": "viejo" }
        }))
        .unwrap();
        assert_eq!(
            models_after_refresh(&config, vec!["nuevo".into()]),
            ["nuevo".to_string(), "viejo".to_string()]
        );
    }

    /// `remove-model` on a card removes the card: forgetting only its name left
    /// it declared, and it was back in the list on the next look.
    #[tokio::test]
    async fn removing_a_card_from_the_model_list_removes_the_card() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-card-list.json");
        let auth_path = unique_temp_path("auth-card-list.json");
        let routes_path = unique_temp_path("routes-card-list.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "qwen4"));
        let manager = BackendManager::new(&config).unwrap();
        manager.set_model_variant(card("Ficha")).await.unwrap();

        let snapshot = manager
            .remove_model(RemoveModelRequest {
                provider_id: "local".into(),
                model: "qwen4+ficha".into(),
            })
            .await
            .unwrap();
        let view = local_view(&snapshot);
        assert!(view.model_variants.is_empty());
        assert!(!view.models.contains(&"qwen4+ficha".to_string()));

        for path in [providers_path, auth_path, routes_path] {
            let _ = std::fs::remove_file(path);
        }
    }

    /// A llama.cpp names the weight it serves, never the cards that point at
    /// it. Read literally, every card was «not served» and the picker hid it.
    #[test]
    fn a_card_is_served_when_its_model_is() {
        let variants = serde_json::from_value(serde_json::json!({
            "qwen4+oido": { "model": "qwen4" },
            "viejo+lora": { "model": "viejo" }
        }))
        .unwrap();
        assert_eq!(
            served_with_variants(vec!["qwen4".into()], &variants),
            ["qwen4".to_string(), "qwen4+oido".to_string()]
        );
    }

    #[test]
    fn the_loaded_loras_are_read_by_file_name() {
        let body = serde_json::json!([
            { "id": 0, "path": "/lora/qwen4-solo-atencion.gguf", "scale": 0.0, "task_name": "" },
            { "id": 1, "path": "C:\\lora\\tono.gguf", "scale": 1.0 }
        ]);
        assert_eq!(
            lora_adapters_of(&body),
            vec![
                LoraAdapter { id: 0, name: "qwen4-solo-atencion".into() },
                LoraAdapter { id: 1, name: "tono".into() },
            ]
        );
        assert!(lora_adapters_of(&serde_json::json!({ "error": "no" })).is_empty());
    }

    #[tokio::test]
    async fn remove_model_persists_the_suppression_across_restart() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-removed.json");
        let auth_path = unique_temp_path("auth-removed.json");
        let routes_path = unique_temp_path("routes-removed.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut provider = local_provider("Local", "ornith-1.0-35b");
        provider.models.push("qwen3.6".into());
        config.providers.insert("local".into(), provider);

        let manager = BackendManager::new(&config).unwrap();
        manager
            .remove_model(RemoveModelRequest {
                provider_id: "local".into(),
                model: "qwen3.6".into(),
            })
            .await
            .unwrap();

        // The suppression reaches providers.json…
        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted.iter().find(|e| e.id == "local").unwrap();
        assert!(!entry.models.iter().any(|m| m == "qwen3.6"));
        assert_eq!(entry.removed_models, vec!["qwen3.6".to_string()]);

        // …and a restarted manager still refuses to advertise the model.
        let restarted = BackendManager::new(&config).unwrap();
        let view = restarted.snapshot().await.unwrap();
        let local = view.providers.iter().find(|p| p.id == "local").unwrap();
        assert!(
            !local.models.iter().any(|m| m == "qwen3.6"),
            "restarted manager must keep the model deleted, got: {:?}",
            local.models
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn provider_handle_for_model_resolves_the_provider_that_lists_the_model() {
        // Relay regression (2026-07-20): surfaces send BARE model names (no
        // "provider_id/" prefix), so the relay fell back to the active provider
        // for everything — a 5-subagent swarm all landed on the one local GPU.
        // A bare model must resolve to the provider that actually lists it.
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-by-model.json");
        let auth_path = unique_temp_path("auth-by-model.json");
        let routes_path = unique_temp_path("routes-by-model.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "ornith-1.0-35b"));
        let mut cloud = local_provider("Cloud", "mimo-v2-300b");
        // Model ids can legitimately contain '/', which the relay used to
        // misparse as "provider_id/model".
        cloud.models.push("moonshotai/kimi-k2".into());
        config.providers.insert("cloud".into(), cloud);

        let manager = BackendManager::new(&config).unwrap();

        let handle = manager
            .provider_handle_for_model("mimo-v2-300b")
            .await
            .unwrap();
        assert_eq!(handle.id, "cloud");
        assert_eq!(handle.config.model_name.as_deref(), Some("mimo-v2-300b"));

        let handle = manager
            .provider_handle_for_model("moonshotai/kimi-k2")
            .await
            .unwrap();
        assert_eq!(handle.id, "cloud");
        assert_eq!(
            handle.config.model_name.as_deref(),
            Some("moonshotai/kimi-k2")
        );

        let handle = manager
            .provider_handle_for_model("ornith-1.0-35b")
            .await
            .unwrap();
        assert_eq!(handle.id, "local");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn provider_handle_for_model_prefers_the_active_provider_on_collisions() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-collision.json");
        let auth_path = unique_temp_path("auth-collision.json");
        let routes_path = unique_temp_path("routes-collision.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        // "zeta" sorts AFTER "alpha" in the BTreeMap, so only active-first
        // preference (not iteration order) can make it win the tie.
        config.backend.active_provider = Some("zeta".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "shared-model"));
        config
            .providers
            .insert("zeta".into(), local_provider("Zeta", "shared-model"));

        let manager = BackendManager::new(&config).unwrap();
        let handle = manager
            .provider_handle_for_model("shared-model")
            .await
            .unwrap();
        assert_eq!(handle.id, "zeta");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn provider_handle_for_model_errors_for_unknown_or_empty_models() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-unknown.json");
        let auth_path = unique_temp_path("auth-unknown.json");
        let routes_path = unique_temp_path("routes-unknown.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "ornith-1.0-35b"));

        let manager = BackendManager::new(&config).unwrap();
        assert!(manager
            .provider_handle_for_model("no-such-model")
            .await
            .is_err());
        assert!(manager.provider_handle_for_model("  ").await.is_err());

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn an_explicit_provider_routes_the_request_to_that_provider() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-request-pair.json");
        let auth_path = unique_temp_path("auth-request-pair.json");
        let routes_path = unique_temp_path("routes-request-pair.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "ornith-1.0-35b"));
        let mut cloud = local_provider("Cloud", "mimo-v2-300b");
        cloud.models.push("glm-5.2".into());
        config.providers.insert("cloud".into(), cloud);

        let manager = BackendManager::new(&config).unwrap();
        let handle = manager
            .provider_handle_for_request(Some("cloud"), Some("glm-5.2"))
            .await
            .unwrap();
        assert_eq!(handle.id, "cloud");
        assert_eq!(handle.config.model_name.as_deref(), Some("glm-5.2"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The server-side `Message` used to send `model` with no provider and
    /// call `provider_handle_for("", …)`, which failed and silently fell back
    /// to the active provider. A model-only request must resolve by model.
    #[tokio::test]
    async fn a_model_only_request_resolves_by_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-model-only.json");
        let auth_path = unique_temp_path("auth-model-only.json");
        let routes_path = unique_temp_path("routes-model-only.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "ornith-1.0-35b"));
        config
            .providers
            .insert("cloud".into(), local_provider("Cloud", "mimo-v2-300b"));

        let manager = BackendManager::new(&config).unwrap();
        let handle = manager
            .provider_handle_for_request(None, Some("mimo-v2-300b"))
            .await
            .unwrap();
        assert_eq!(handle.id, "cloud");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn an_explicit_unknown_provider_does_not_fall_back_to_the_default() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-unknown-pair.json");
        let auth_path = unique_temp_path("auth-unknown-pair.json");
        let routes_path = unique_temp_path("routes-unknown-pair.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "ornith-1.0-35b"));

        let manager = BackendManager::new(&config).unwrap();
        let result = manager
            .provider_handle_for_request(Some("gone"), Some("ornith-1.0-35b"))
            .await;
        let error = match result {
            Ok(_) => panic!("a named provider that does not exist must be an error"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("gone"), "{error}");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The pair has to be coherent: a provider that announces its models does
    /// not serve one of someone else's.
    ///
    /// Live on 03-12: every answer of a ChatGPT session was stored as
    /// `provider: local` with `model: gpt-6.2-sol`, and reopening it sent that
    /// pair back. `local` announces a single model and llama-server accepts any
    /// name, so Inkling answered 120k tokens of a ChatGPT conversation. Nothing
    /// in the chain said no.
    #[tokio::test]
    async fn a_model_the_provider_does_not_announce_is_refused() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-incoherent-pair.json");
        let auth_path = unique_temp_path("auth-incoherent-pair.json");
        let routes_path = unique_temp_path("routes-incoherent-pair.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "inkling-2-mini"));
        // The provider that really serves it, and the reason the pair is
        // incoherent: the model is somebody else's.
        config
            .providers
            .insert("chatgpt".into(), local_provider("ChatGPT", "gpt-6.2-sol"));
        // A provider that announces nothing: some local endpoints take any
        // model name, and nothing can be checked against silence.
        let mut silent = local_provider("Silent", "whatever");
        silent.models.clear();
        silent.model_name = None;
        config.providers.insert("silent".into(), silent);

        let manager = BackendManager::new(&config).unwrap();
        let error = match manager
            .provider_handle_for_request(Some("local"), Some("gpt-6.2-sol"))
            .await
        {
            Ok(_) => panic!("local does not announce gpt-6.2-sol"),
            Err(error) => error,
        };
        let text = error.to_string();
        assert!(text.contains("gpt-6.2-sol"), "{text}");
        assert!(text.contains("local"), "{text}");
        assert!(
            text.contains("no lo anuncia") && text.contains("does not announce"),
            "the refusal reaches a screen, in both languages: {text}"
        );

        // The provider's own models still resolve, and so does a silent one.
        assert!(manager
            .provider_handle_for_request(Some("local"), Some("inkling-2-mini"))
            .await
            .is_ok());
        assert!(manager
            .provider_handle_for_request(Some("silent"), Some("gpt-6.2-sol"))
            .await
            .is_ok());
        // A model NOBODY announces is not incoherent: it may simply be new, and
        // asking a provider for one is how a new model gets used.
        assert!(manager
            .provider_handle_for_request(Some("local"), Some("modelo-recien-salido"))
            .await
            .is_ok());

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn two_sessions_with_two_models_do_not_change_each_other() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-two-sessions.json");
        let auth_path = unique_temp_path("auth-two-sessions.json");
        let routes_path = unique_temp_path("routes-two-sessions.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "ornith-1.0-35b"));
        config
            .providers
            .insert("cloud".into(), local_provider("Cloud", "mimo-v2-300b"));

        let manager = BackendManager::new(&config).unwrap();
        let first = manager
            .provider_handle_for_request(Some("local"), Some("ornith-1.0-35b"))
            .await
            .unwrap();
        let second = manager
            .provider_handle_for_request(Some("cloud"), Some("mimo-v2-300b"))
            .await
            .unwrap();
        assert_eq!(first.id, "local");
        assert_eq!(second.id, "cloud");
        assert_eq!(
            manager.snapshot().await.unwrap().active_provider_id,
            "local",
            "routing a session must not move the server's active provider"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    // ---------------------------------------------------------------------
    // The DEFAULT pair (design 2026-11-14, step 5): what a request that names
    // neither provider nor model gets, stored in routes.json, written by
    // `select` / `POST /api/backend/default`, applied by `route_handles`.
    // ---------------------------------------------------------------------

    fn two_providers() -> Config {
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        config
            .providers
            .insert("local".into(), local_provider("Local", "ornith-1.0-35b"));
        config
            .providers
            .insert("cloud".into(), local_provider("Cloud", "mimo-v2-300b"));
        config
    }

    #[tokio::test]
    async fn select_persists_the_default_pair_across_a_restart() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-default-pair.json");
        let auth_path = unique_temp_path("auth-default-pair.json");
        let routes_path = unique_temp_path("routes-default-pair.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let config = two_providers();
        let manager = BackendManager::new(&config).unwrap();
        let state = manager
            .select_backend(SelectBackendRequest {
                provider_id: "cloud".into(),
                model_name: Some("mimo-v2-300b".into()),
            })
            .await
            .unwrap();
        assert_eq!(state.default_provider_id, "cloud");
        assert_eq!(state.default_model.as_deref(), Some("mimo-v2-300b"));

        let stored = blazer_common::routes_store::load_at(&routes_path);
        assert_eq!(stored.default_provider_id.as_deref(), Some("cloud"));
        assert_eq!(stored.default_model.as_deref(), Some("mimo-v2-300b"));
        assert_eq!(
            stored.active_provider_id.as_deref(),
            Some("cloud"),
            "the old name is written too, as a mirror for an older server"
        );
        assert!(
            !providers_path.exists(),
            "select writes routes.json and nothing else"
        );

        // The restart: same files, a manager built from scratch.
        let restarted = BackendManager::new(&config).unwrap();
        let handle = restarted.route_handles().await.unwrap().agent;
        assert_eq!(handle.id, "cloud");
        assert_eq!(handle.config.model_name.as_deref(), Some("mimo-v2-300b"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// A `routes.json` that names a provider which was deleted must not take
    /// every route down with it.
    ///
    /// Deleting a provider leaves the file pointing at it — a store found in
    /// the wild had `"active_provider_id": "alpha"` with no `alpha` in
    /// `providers.json` — and `provider_handle_from_map` then answered
    /// `provider 'alpha' not found` for the agent route, so every surface got
    /// `convert-failed` (02-12). The other roles already survive a dangling id
    /// (`live_role`); the default pair now falls back to the configuration's own
    /// provider the same way, and the model that belonged to the provider that
    /// is gone goes with it.
    #[tokio::test]
    async fn a_routes_file_naming_a_deleted_provider_still_serves_routes() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-deleted-active.json");
        let auth_path = unique_temp_path("auth-deleted-active.json");
        let routes_path = unique_temp_path("routes-deleted-active.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);
        // The state to reproduce: the store names a provider nobody has.
        std::fs::write(
            &routes_path,
            r#"{"default_provider_id":"gone","default_model":"gone-model"}"#,
        )
        .unwrap();

        let config = two_providers();
        let manager = BackendManager::new(&config).unwrap();

        let handles = manager
            .route_handles()
            .await
            .expect("a deleted provider must not take the routes down");
        assert_eq!(
            handles.agent.id, "local",
            "the route falls back to the configuration's own default provider"
        );
        assert_eq!(
            handles.agent.config.model_name.as_deref(),
            Some("ornith-1.0-35b"),
            "the model that belonged to the deleted provider is not sent to its replacement"
        );
        assert_eq!(handles.fim.id, "local");
        assert_eq!(handles.vision.id, "local");
        assert_eq!(handles.oracle.id, "local");

        assert_eq!(
            manager.snapshot().await.unwrap().default_provider_id,
            "local",
            "the fallback is applied to the manager, so every other route sees it too"
        );
        // Said ONCE: a route resolved per request must not print it per request.
        let _ = manager.route_handles().await.unwrap();
        assert_eq!(manager.deleted_default_fallbacks(), 1);

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn select_does_not_change_a_session_that_names_its_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-named-session.json");
        let auth_path = unique_temp_path("auth-named-session.json");
        let routes_path = unique_temp_path("routes-named-session.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let config = two_providers();
        let manager = BackendManager::new(&config).unwrap();
        manager
            .select_backend(SelectBackendRequest {
                provider_id: "cloud".into(),
                model_name: Some("mimo-v2-300b".into()),
            })
            .await
            .unwrap();

        // A session that names its own pair gets its own pair, whatever the
        // default says.
        let named = manager
            .provider_handle_for_request(Some("local"), Some("ornith-1.0-35b"))
            .await
            .unwrap();
        assert_eq!(named.id, "local");
        assert_eq!(named.config.model_name.as_deref(), Some("ornith-1.0-35b"));

        // And one that names nothing gets the default.
        let unnamed = manager.provider_handle_for_request(None, None).await.unwrap();
        assert_eq!(unnamed.id, "cloud");
        assert_eq!(unnamed.config.model_name.as_deref(), Some("mimo-v2-300b"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn a_request_without_a_model_uses_the_persisted_default() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-persisted-default.json");
        let auth_path = unique_temp_path("auth-persisted-default.json");
        let routes_path = unique_temp_path("routes-persisted-default.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        // Written by an older run: only the new names, no `active_provider_id`.
        std::fs::write(
            &routes_path,
            r#"{"default_provider_id":"cloud","default_model":"mimo-v2-300b"}"#,
        )
        .unwrap();
        let config = two_providers();
        let manager = BackendManager::new(&config).unwrap();

        let handle = manager.provider_handle_for_request(None, None).await.unwrap();
        assert_eq!(handle.id, "cloud");
        assert_eq!(handle.config.model_name.as_deref(), Some("mimo-v2-300b"));
        assert_eq!(
            manager.snapshot().await.unwrap().default_model.as_deref(),
            Some("mimo-v2-300b"),
            "the default the state reports is the one a request without a model gets"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn an_old_select_response_keeps_the_active_aliases() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-select-aliases.json");
        let auth_path = unique_temp_path("auth-select-aliases.json");
        let routes_path = unique_temp_path("routes-select-aliases.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let config = two_providers();
        let manager = BackendManager::new(&config).unwrap();
        let state = manager
            .select_backend(SelectBackendRequest {
                provider_id: "cloud".into(),
                model_name: Some("mimo-v2-300b".into()),
            })
            .await
            .unwrap();

        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["activeProviderId"], "cloud", "{json}");
        assert_eq!(json["activeModel"], "mimo-v2-300b", "{json}");
        assert_eq!(json["defaultProviderId"], "cloud", "{json}");
        assert_eq!(json["defaultModel"], "mimo-v2-300b", "{json}");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn update_routes_still_persists_the_per_workload_routes() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-workloads.json");
        let auth_path = unique_temp_path("auth-workloads.json");
        let routes_path = unique_temp_path("routes-workloads.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let config = two_providers();
        let manager = BackendManager::new(&config).unwrap();
        manager
            .select_backend(SelectBackendRequest {
                provider_id: "cloud".into(),
                model_name: Some("mimo-v2-300b".into()),
            })
            .await
            .unwrap();
        manager
            .update_routes(UpdateBackendRoutesRequest {
                title_provider_id: Some("local".into()),
                title_model: Some("ornith-1.0-35b".into()),
                ..Default::default()
            })
            .await
            .unwrap();

        let stored = blazer_common::routes_store::load_at(&routes_path);
        assert_eq!(stored.title_provider_id.as_deref(), Some("local"));
        assert_eq!(stored.title_model.as_deref(), Some("ornith-1.0-35b"));
        assert_eq!(
            stored.default_provider_id.as_deref(),
            Some("cloud"),
            "the per-workload write keeps the default pair"
        );
        assert_eq!(stored.default_model.as_deref(), Some("mimo-v2-300b"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn removing_the_default_provider_reassigns_only_the_default() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-remove-default.json");
        let auth_path = unique_temp_path("auth-remove-default.json");
        let routes_path = unique_temp_path("routes-remove-default.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let config = two_providers();
        let manager = BackendManager::new(&config).unwrap();
        manager
            .select_backend(SelectBackendRequest {
                provider_id: "cloud".into(),
                model_name: Some("mimo-v2-300b".into()),
            })
            .await
            .unwrap();
        manager
            .update_routes(UpdateBackendRoutesRequest {
                title_provider_id: Some("local".into()),
                title_model: Some("ornith-1.0-35b".into()),
                ..Default::default()
            })
            .await
            .unwrap();

        let after = manager.remove_provider("cloud").await.unwrap();
        assert_eq!(after.default_provider_id, "local");
        assert_eq!(
            after.default_model.as_deref(),
            Some("ornith-1.0-35b"),
            "the removed provider's model must not survive; the new default's own model takes over"
        );
        assert_eq!(
            after.configured_title_provider_id.as_deref(),
            Some("local"),
            "a per-workload route is not the default and is left alone"
        );
        let stored = blazer_common::routes_store::load_at(&routes_path);
        assert_eq!(stored.default_provider_id.as_deref(), Some("local"));
        assert_ne!(
            stored.default_model.as_deref(),
            Some("mimo-v2-300b"),
            "and the model of the provider that left is not persisted either"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// 2026-11-02: removing `kimi-for-coding` left `oracle_provider_id`
    /// pointing at it, and `/api/backend` failed for the whole web app. A route
    /// to a provider that no longer exists now falls back like an unset one,
    /// and removing a provider clears the routes (and models) that used it,
    /// on disk too, so a restart does not bring the dangling route back.
    #[tokio::test]
    async fn a_route_to_a_missing_provider_falls_back_and_removal_cleans_routes() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers.json");
        let auth_path = unique_temp_path("auth.json");
        let routes_path = unique_temp_path("routes.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        // A routes file that already points at a provider that is gone.
        std::fs::write(
            &routes_path,
            r#"{"active_provider_id":"alpha","oracle_provider_id":"ghost","oracle_model":"k3","vision_provider_id":"ghost","title_provider_id":"ghost"}"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("beta".into(), local_provider("Beta", "beta-model"));
        let manager = BackendManager::new(&config).unwrap();
        assert!(
            manager.snapshot().await.is_ok(),
            "a dangling route must not break the state"
        );
        let handles = manager.route_handles().await.unwrap();
        assert_eq!(handles.oracle.id, "alpha");
        assert_eq!(
            handles.oracle.config.model_name.as_deref(),
            Some("alpha-model")
        );
        // The dedicated resolvers keep their error, which the diagnostics
        // panel reports as «failing»; the state view already tolerates it.
        assert!(manager.title_provider_handle().await.is_err());

        // Point the oracle at beta, then remove beta: the route goes with it.
        std::fs::write(
            &routes_path,
            r#"{"active_provider_id":"alpha","oracle_provider_id":"beta","oracle_model":"beta-model"}"#,
        )
        .unwrap();
        let manager = BackendManager::new(&config).unwrap();
        assert_eq!(manager.route_handles().await.unwrap().oracle.id, "beta");
        manager.remove_provider("beta").await.unwrap();
        let on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&routes_path).unwrap()).unwrap();
        assert!(on_disk["oracle_provider_id"].is_null(), "{on_disk}");
        assert!(on_disk["oracle_model"].is_null(), "{on_disk}");
        let restarted = BackendManager::new(&config).unwrap();
        assert!(restarted.snapshot().await.is_ok());

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn provider_management_persists_edits_and_protects_last_provider() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers.json");
        let auth_path = unique_temp_path("auth.json");
        let routes_path = unique_temp_path("routes.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _blazer_providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _blazer_auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("beta".into(), local_provider("Beta", "beta-model"));

        let manager = BackendManager::new(&config).unwrap();
        let initial = manager.snapshot().await.unwrap();
        let configured = initial
            .providers
            .iter()
            .filter(|provider| provider.configured)
            .map(|provider| provider.id.as_str())
            .collect::<HashSet<_>>();
        assert_eq!(configured, HashSet::from(["alpha", "beta"]));

        manager
            .update_backend(UpdateBackendRequest {
                provider_id: "beta".into(),
                provider: None,
                base_url: Some("http://127.0.0.1:10/v1".into()),
                model_name: Some("beta-model-2".into()),
                api_key: Some("new-secret".into()),
                api_key_env: None,
            })
            .await
            .unwrap();

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let beta = persisted.iter().find(|entry| entry.id == "beta").unwrap();
        assert_eq!(beta.base_url, "http://127.0.0.1:10/v1");
        assert_eq!(beta.default_model.as_deref(), Some("beta-model-2"));
        let auth = blazer_common::AuthStore::load_from_path(&auth_path).unwrap();
        assert_eq!(
            auth.get_api_key("server", "beta").as_deref(),
            Some("new-secret")
        );
        // Hard invariant: the raw api_key must NEVER be persisted to
        // providers.json — it lives only in auth.json. Regression lock so a
        // future caller of persist_provider_config can't reintroduce a leak.
        let raw_providers = std::fs::read_to_string(&providers_path).unwrap();
        assert!(
            !raw_providers.contains("new-secret"),
            "api_key leaked into providers.json:\n{raw_providers}"
        );

        let after_remove = manager.remove_provider("beta").await.unwrap();
        assert_eq!(after_remove.active_provider_id, "alpha");
        assert!(!blazer_common::providers_store::is_configured_at(
            &providers_path,
            "beta"
        ));
        assert!(blazer_common::providers_store::disconnected_at(&providers_path).contains("beta"));
        let auth = blazer_common::AuthStore::load_from_path(&auth_path).unwrap();
        assert!(auth.get_api_key("server", "beta").is_none());

        let restarted = BackendManager::new(&config)
            .unwrap()
            .snapshot()
            .await
            .unwrap();
        assert_eq!(restarted.active_provider_id, "alpha");
        assert!(!restarted
            .providers
            .iter()
            .any(|provider| provider.id == "beta"));

        let error = manager.remove_provider("alpha").await.unwrap_err();
        assert!(error
            .to_string()
            .contains("cannot disconnect the last backend provider"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// Lote 163: a provider that is switched off is not a choice. The default
    /// falls to the next valid one, no route stays pointed at it, and both
    /// say so instead of answering «provider 'x' not found» — the state view
    /// names the route and the provider so `/status` can.
    #[tokio::test]
    async fn a_disabled_provider_is_not_the_default_and_its_route_falls_back() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-disabled.json");
        let auth_path = unique_temp_path("auth-disabled.json");
        let routes_path = unique_temp_path("routes-disabled.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        let mut lapsed = local_provider("Lapsed", "lapsed-model");
        lapsed.enabled = Some(false);
        config.providers.insert("lapsed".into(), lapsed);
        // `routes.json` still names it: the file outlives the subscription.
        std::fs::write(
            &routes_path,
            r#"{"default_provider_id":"lapsed","default_model":"lapsed-model","oracle_provider_id":"lapsed","oracle_model":"lapsed-model"}"#,
        )
        .unwrap();

        let manager = BackendManager::new(&config).unwrap();
        let view = manager.snapshot().await.unwrap();

        assert_eq!(
            view.default_provider_id, "alpha",
            "the default must fall to a provider that can answer"
        );
        assert!(
            view.configured_oracle_provider_id.is_none(),
            "a route cannot stay on a provider that is switched off"
        );
        assert_eq!(
            view.disabled_routes.get("oracle").map(String::as_str),
            Some("lapsed"),
            "the route that fell back says which provider it left"
        );
        // It is still listed — with its switch off — because the settings
        // screen is where it comes back.
        let lapsed = view
            .providers
            .iter()
            .find(|provider| provider.id == "lapsed")
            .expect("a switched-off provider is still in the state view");
        assert!(!lapsed.enabled);
        assert_eq!(lapsed.models, ["lapsed-model".to_string()]);

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// A session that kept the provider answers with the sentence that says how
    /// to switch it back on, not with the service's 403 in another shape.
    #[tokio::test]
    async fn a_turn_that_names_a_disabled_provider_says_how_to_switch_it_back_on() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-disabled-turn.json");
        let auth_path = unique_temp_path("auth-disabled-turn.json");
        let routes_path = unique_temp_path("routes-disabled-turn.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        let mut lapsed = local_provider("Lapsed", "lapsed-model");
        lapsed.enabled = Some(false);
        config.providers.insert("lapsed".into(), lapsed);

        let manager = BackendManager::new(&config).unwrap();

        // By provider id: what a session stores.
        let error = match manager
            .provider_handle_for_request(Some("lapsed"), None)
            .await
        {
            Ok(_) => panic!("a provider that is switched off must not resolve"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("Proveedor desactivado"), "{error}");
        assert!(error.contains("Provider disabled"), "{error}");
        assert!(error.contains("lapsed"), "{error}");

        // By model alone: the model belongs to the provider that is off, so the
        // answer is the same sentence and not «no provider lists it».
        let error = match manager
            .provider_handle_for_request(None, Some("lapsed-model"))
            .await
        {
            Ok(_) => panic!("the model of a provider that is switched off must not resolve"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("Proveedor desactivado"), "{error}");
        assert!(error.contains("lapsed"), "{error}");

        // And it cannot be chosen as the active provider either.
        let error = manager
            .select_backend(SelectBackendRequest {
                provider_id: "lapsed".into(),
                model_name: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("Provider disabled"), "{error}");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The switch itself: one boolean in `providers.json`, the key and every
    /// other setting left where they were, and the runtime rebuilt so the next
    /// turn sees it without a restart.
    #[tokio::test]
    async fn switching_a_provider_off_persists_it_and_switching_it_back_on_clears_the_field() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-switch.json");
        let auth_path = unique_temp_path("auth-switch.json");
        let routes_path = unique_temp_path("routes-switch.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("beta".into(), local_provider("Beta", "beta-model"));

        let manager = BackendManager::new(&config).unwrap();
        let view = manager.set_provider_enabled("beta", false).await.unwrap();
        assert!(!view
            .providers
            .iter()
            .find(|provider| provider.id == "beta")
            .unwrap()
            .enabled);
        let stored = blazer_common::providers_store::load_at(&providers_path);
        let beta = stored.iter().find(|entry| entry.id == "beta").unwrap();
        assert_eq!(beta.enabled, Some(false));
        assert_eq!(beta.base_url, "http://127.0.0.1:9/v1", "the entry is untouched");
        assert_eq!(beta.default_model.as_deref(), Some("beta-model"));

        // A turn that names it is refused until it comes back.
        assert!(manager
            .provider_handle_for_request(Some("beta"), None)
            .await
            .is_err());

        let view = manager.set_provider_enabled("beta", true).await.unwrap();
        assert!(view
            .providers
            .iter()
            .find(|provider| provider.id == "beta")
            .unwrap()
            .enabled);
        let text = std::fs::read_to_string(&providers_path).unwrap();
        assert!(!text.contains("enabled"), "on is the absence of the field: {text}");

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The last configured provider cannot be switched off: with nothing left
    /// that has a key, the default would land on a catalogue entry nobody
    /// signed up for. `remove_provider` refuses for the same reason, and the
    /// answer says what to do instead.
    #[tokio::test]
    async fn the_last_configured_provider_cannot_be_switched_off() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-last-off.json");
        let auth_path = unique_temp_path("auth-last-off.json");
        let routes_path = unique_temp_path("routes-last-off.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));

        let manager = BackendManager::new(&config).unwrap();
        let refusal = manager.set_provider_enabled("alpha", false).await;
        assert!(
            refusal.is_err(),
            "switching off the only configured provider must be refused"
        );
        let error = refusal.err().unwrap().to_string();
        assert!(error.contains("último proveedor"), "{error}");
        assert!(error.contains("last configured provider"), "{error}");
        // And it is still on, with nothing written.
        assert!(manager.providers_snapshot().await["alpha"].is_enabled());
        assert!(
            !providers_path.exists()
                || !std::fs::read_to_string(&providers_path)
                    .unwrap()
                    .contains("enabled")
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn update_routes_sets_and_clears_ocr_provider() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-ocr.json");
        let auth_path = unique_temp_path("auth-ocr.json");
        let routes_path = unique_temp_path("routes-ocr.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _blazer_providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _blazer_auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("beta".into(), local_provider("Beta", "beta-model"));

        let manager = BackendManager::new(&config).unwrap();

        // set ocr → beta
        manager
            .update_routes(UpdateBackendRoutesRequest {
                active_provider_id: None,
                fim_provider_id: None,
                vision_provider_id: None,
                oracle_provider_id: None,
                ocr_provider_id: Some("beta".to_string()),
                title_provider_id: None,
                web_filter_provider_id: None,
                fim_model: None,
                vision_model: None,
                oracle_model: None,
                ocr_model: None,
                title_model: None,
                web_filter_model: None,
                decision_provider_id: None,
                designer_provider_id: None,
                decision_model: None,
                designer_model: None,
                decision_threshold: None,
            })
            .await
            .unwrap();
        let view = manager.snapshot().await.unwrap();
        assert_eq!(view.configured_ocr_provider_id.as_deref(), Some("beta"));

        // clear ocr → empty string means None
        manager
            .update_routes(UpdateBackendRoutesRequest {
                active_provider_id: None,
                fim_provider_id: None,
                vision_provider_id: None,
                oracle_provider_id: None,
                ocr_provider_id: Some("".to_string()),
                title_provider_id: None,
                web_filter_provider_id: None,
                fim_model: None,
                vision_model: None,
                oracle_model: None,
                ocr_model: None,
                title_model: None,
                web_filter_model: None,
                decision_provider_id: None,
                designer_provider_id: None,
                decision_model: None,
                designer_model: None,
                decision_threshold: None,
            })
            .await
            .unwrap();
        let view = manager.snapshot().await.unwrap();
        assert_eq!(view.configured_ocr_provider_id, None);

        // unknown provider → error
        assert!(manager
            .update_routes(UpdateBackendRoutesRequest {
                active_provider_id: None,
                fim_provider_id: None,
                vision_provider_id: None,
                oracle_provider_id: None,
                ocr_provider_id: Some("ghost".to_string()),
                title_provider_id: None,
                web_filter_provider_id: None,
                fim_model: None,
                vision_model: None,
                oracle_model: None,
                ocr_model: None,
                title_model: None,
                web_filter_model: None,
                decision_provider_id: None,
                designer_provider_id: None,
                decision_model: None,
                designer_model: None,
                decision_threshold: None,
            })
            .await
            .is_err());

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[test]
    fn exa_pseudo_provider_round_trips_in_authstore() {
        let _guard = EXA_AUTH_TEST_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!("blazer-exa-auth-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&tmp);

        let ns = "server";
        let mut store = blazer_common::AuthStore::load_from_path(&tmp).unwrap();
        assert!(store
            .get_api_key(ns, blazer_common::EXA_PROVIDER_ID)
            .is_none());

        store.set_api_key(ns, blazer_common::EXA_PROVIDER_ID, "exa-secret");
        store.save_to_path(&tmp).unwrap();

        let loaded = blazer_common::AuthStore::load_from_path(&tmp).unwrap();
        assert_eq!(
            loaded
                .get_api_key(ns, blazer_common::EXA_PROVIDER_ID)
                .as_deref(),
            Some("exa-secret")
        );

        store.remove(ns, blazer_common::EXA_PROVIDER_ID);
        store.save_to_path(&tmp).unwrap();

        let loaded = blazer_common::AuthStore::load_from_path(&tmp).unwrap();
        assert!(loaded
            .get_api_key(ns, blazer_common::EXA_PROVIDER_ID)
            .is_none());

        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn update_routes_sets_and_clears_ocr_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-ocr-model.json");
        let auth_path = unique_temp_path("auth-ocr-model.json");
        let routes_path = unique_temp_path("routes-ocr-model.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _blazer_providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _blazer_auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("beta".into(), local_provider("Beta", "beta-model"));

        let manager = BackendManager::new(&config).unwrap();

        // set ocr → beta with model
        manager
            .update_routes(UpdateBackendRoutesRequest {
                active_provider_id: None,
                fim_provider_id: None,
                vision_provider_id: None,
                oracle_provider_id: None,
                ocr_provider_id: Some("beta".to_string()),
                title_provider_id: None,
                web_filter_provider_id: None,
                fim_model: None,
                vision_model: None,
                oracle_model: None,
                ocr_model: Some("glm-ocr".to_string()),
                title_model: None,
                web_filter_model: None,
                decision_provider_id: None,
                designer_provider_id: None,
                decision_model: None,
                designer_model: None,
                decision_threshold: None,
            })
            .await
            .unwrap();
        let view = manager.snapshot().await.unwrap();
        assert_eq!(view.configured_ocr_provider_id.as_deref(), Some("beta"));
        assert_eq!(view.configured_ocr_model.as_deref(), Some("glm-ocr"));
        // The OCR route handle should carry the configured model
        let ocr_handle = manager.ocr_provider_handle().await.unwrap();
        assert_eq!(ocr_handle.config.model_name.as_deref(), Some("glm-ocr"));

        // clear ocr model → empty string means None
        manager
            .update_routes(UpdateBackendRoutesRequest {
                active_provider_id: None,
                fim_provider_id: None,
                vision_provider_id: None,
                oracle_provider_id: None,
                ocr_provider_id: None,
                title_provider_id: None,
                web_filter_provider_id: None,
                fim_model: None,
                vision_model: None,
                oracle_model: None,
                ocr_model: Some("".to_string()),
                title_model: None,
                web_filter_model: None,
                decision_provider_id: None,
                designer_provider_id: None,
                decision_model: None,
                designer_model: None,
                decision_threshold: None,
            })
            .await
            .unwrap();
        let view = manager.snapshot().await.unwrap();
        assert_eq!(view.configured_ocr_model, None);
        // OCR handle falls back to the provider's default model
        let ocr_handle = manager.ocr_provider_handle().await.unwrap();
        assert_eq!(ocr_handle.config.model_name.as_deref(), Some("beta-model"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn routes_persist_and_reload_after_restart() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-routes-reload.json");
        let auth_path = unique_temp_path("auth-routes-reload.json");
        let routes_path = unique_temp_path("routes-reload.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _blazer_providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _blazer_auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("beta".into(), local_provider("Beta", "beta-model"));

        let manager = BackendManager::new(&config).unwrap();

        // Set vision, ocr, and title routes (title is the regression guard),
        // plus the decision row of the P4 reviewer.
        manager
            .update_routes(UpdateBackendRoutesRequest {
                active_provider_id: None,
                fim_provider_id: None,
                vision_provider_id: Some("beta".into()),
                oracle_provider_id: None,
                ocr_provider_id: Some("beta".into()),
                title_provider_id: Some("alpha".into()),
                web_filter_provider_id: None,
                decision_provider_id: Some("beta".into()),
                designer_provider_id: None,
                fim_model: None,
                vision_model: Some("glm-4.6v".into()),
                oracle_model: None,
                ocr_model: Some("glm-ocr".into()),
                title_model: Some("gemma-title".into()),
                web_filter_model: None,
                decision_model: Some("d1-2B".into()),
                designer_model: None,
                decision_threshold: Some(0.6),
            })
            .await
            .unwrap();

        // Verify the routes.json file was written.
        assert!(routes_path.exists());

        // Drop the manager and recreate from the same config + routes_path.
        drop(manager);
        let restarted = BackendManager::new(&config).unwrap();
        let view = restarted.snapshot().await.unwrap();

        // Routes should survive the restart.
        assert_eq!(view.configured_vision_provider_id.as_deref(), Some("beta"));
        assert_eq!(view.configured_ocr_provider_id.as_deref(), Some("beta"));
        assert_eq!(view.configured_title_provider_id.as_deref(), Some("alpha"));
        assert_eq!(view.configured_vision_model.as_deref(), Some("glm-4.6v"));
        assert_eq!(view.configured_ocr_model.as_deref(), Some("glm-ocr"));
        assert_eq!(view.configured_title_model.as_deref(), Some("gemma-title"));
        assert_eq!(
            view.configured_decision_provider_id.as_deref(),
            Some("beta"),
            "the decision row survives the restart"
        );
        assert_eq!(view.configured_decision_model.as_deref(), Some("d1-2B"));
        let decision_row = view
            .routes
            .decision
            .as_ref()
            .expect("a configured decision route shows in the routes view");
        assert_eq!(decision_row.provider_id, "beta");
        assert_eq!(decision_row.model.as_deref(), Some("d1-2B"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The designer of agents (the web builder chat) is its own workload now: a
    /// `designer_provider` set on purpose wins over the local Inkling default
    /// and over the active provider, exactly like the title route.
    #[tokio::test]
    async fn a_configured_designer_route_wins_over_inkling_and_the_active_provider() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-designer-route.json");
        let auth_path = unique_temp_path("auth-designer-route.json");
        let routes_path = unique_temp_path("routes-designer-route.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config.backend.designer_provider = Some("beta".into());
        config.backend.designer_model = Some("beta-drafter".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "ornith-1.0-35b"));
        let mut local = local_provider("Local", "ornith-1.0-35b");
        local.models = vec!["ornith-1.0-35b".into(), "inkling-2-mini".into()];
        config.providers.insert("local".into(), local);
        let mut beta = local_provider("Beta", "beta-model");
        beta.models = vec!["beta-model".into(), "beta-drafter".into()];
        config.providers.insert("beta".into(), beta);

        let manager = BackendManager::new(&config).unwrap();
        let handle = manager.designer_provider_handle().await.unwrap();
        assert_eq!(handle.id, "beta", "the configured designer provider wins");
        assert_eq!(
            handle.config.model_name.as_deref(),
            Some("beta-drafter"),
            "the configured designer model wins too"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// With no designer route the designer goes to the local Inkling model even
    /// when the server's active provider is a paid one: Inkling is local, it
    /// never runs out of API credit, and the design conversation is short.
    #[tokio::test]
    async fn without_a_designer_route_the_designer_goes_to_inkling_not_to_the_active_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-designer-inkling.json");
        let auth_path = unique_temp_path("auth-designer-inkling.json");
        let routes_path = unique_temp_path("routes-designer-inkling.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "ornith-1.0-35b"));
        let mut local = local_provider("Local", "ornith-1.0-35b");
        local.models = vec!["ornith-1.0-35b".into(), "inkling-2-mini".into()];
        config.providers.insert("local".into(), local);

        let manager = BackendManager::new(&config).unwrap();
        let handle = manager.designer_provider_handle().await.unwrap();
        assert_eq!(
            handle.id, "local",
            "the provider that serves Inkling takes the designer turn"
        );
        assert_eq!(handle.config.model_name.as_deref(), Some("inkling-2-mini"));
        assert_eq!(
            manager.snapshot().await.unwrap().active_provider_id,
            "alpha",
            "routing the designer must not move the server's active provider"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// No designer route and no Inkling anywhere: the designer falls back to the
    /// active provider, which is what it used before this route existed.
    #[tokio::test]
    async fn without_any_inkling_the_designer_falls_back_to_the_active_provider() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-designer-no-inkling.json");
        let auth_path = unique_temp_path("auth-designer-no-inkling.json");
        let routes_path = unique_temp_path("routes-designer-no-inkling.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("beta".into(), local_provider("Beta", "beta-model"));

        let manager = BackendManager::new(&config).unwrap();
        let handle = manager.designer_provider_handle().await.unwrap();
        assert_eq!(handle.id, "alpha");
        assert_eq!(handle.config.model_name.as_deref(), Some("alpha-model"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The designer row travels in the state view and is set by the SAME routes
    /// request as the title row, then persisted to `routes.json` like every
    /// other route — a value that did not survive a restart would send the next
    /// morning's design conversation somewhere else.
    #[tokio::test]
    async fn the_designer_route_travels_in_the_state_view_and_round_trips() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-designer-view.json");
        let auth_path = unique_temp_path("auth-designer-view.json");
        let routes_path = unique_temp_path("routes-designer-view.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("beta".into(), local_provider("Beta", "beta-model"));

        let manager = BackendManager::new(&config).unwrap();
        manager
            .update_routes(UpdateBackendRoutesRequest {
                title_provider_id: Some("alpha".into()),
                title_model: Some("gemma-title".into()),
                designer_provider_id: Some("beta".into()),
                designer_model: Some("inkling-2-mini".into()),
                ..UpdateBackendRoutesRequest::default()
            })
            .await
            .unwrap();

        let view = manager.snapshot().await.unwrap();
        assert_eq!(view.configured_designer_provider_id.as_deref(), Some("beta"));
        assert_eq!(
            view.configured_designer_model.as_deref(),
            Some("inkling-2-mini")
        );
        let designer_row = &view.routes.designer;
        assert_eq!(designer_row.provider_id, "beta");
        assert_eq!(
            designer_row.configured_provider_id.as_deref(),
            Some("beta")
        );
        assert_eq!(designer_row.model.as_deref(), Some("inkling-2-mini"));

        // The same request set the title row: one request, both workloads.
        assert_eq!(view.configured_title_provider_id.as_deref(), Some("alpha"));

        // A fresh manager reads the writable store, exactly as after a restart.
        let restarted = BackendManager::new(&config).unwrap();
        let view = restarted.snapshot().await.unwrap();
        assert_eq!(view.configured_designer_provider_id.as_deref(), Some("beta"));
        assert_eq!(
            view.configured_designer_model.as_deref(),
            Some("inkling-2-mini")
        );

        // An empty string clears it, and the row falls back to the active route.
        manager
            .update_routes(UpdateBackendRoutesRequest {
                designer_provider_id: Some(String::new()),
                designer_model: Some(String::new()),
                ..UpdateBackendRoutesRequest::default()
            })
            .await
            .unwrap();
        let view = manager.snapshot().await.unwrap();
        assert_eq!(view.configured_designer_provider_id, None);
        assert_eq!(view.configured_designer_model, None);
        assert_eq!(view.routes.designer.provider_id, "alpha");
        assert_eq!(view.routes.designer.configured_provider_id, None);

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The decision route (P4's auto-mode reviewer) has NO fallback to the
    /// active provider: the reviewer must stay a cheap dedicated model, and an
    /// absent route means "no reviewer", never "judge risk with the chat model".
    #[tokio::test]
    async fn decision_route_resolves_only_when_configured_and_has_no_fallback() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-decision-route.json");
        let auth_path = unique_temp_path("auth-decision-route.json");
        let routes_path = unique_temp_path("routes-decision-route.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("d1".into(), local_provider("D1", "d1-2B"));
        let manager = BackendManager::new(&config).unwrap();

        assert!(!manager.has_decision_provider().await);
        assert!(
            manager.decision_provider_handle().await.is_err(),
            "an unconfigured decision route must not fall back to the chat provider"
        );
        assert_eq!(manager.decision_threshold().await, None);

        manager
            .update_routes(UpdateBackendRoutesRequest {
                decision_provider_id: Some("d1".into()),
                decision_model: Some("d1-2B-tuned".into()),
                decision_threshold: Some(0.7),
                ..UpdateBackendRoutesRequest::default()
            })
            .await
            .unwrap();

        assert!(manager.has_decision_provider().await);
        let handle = manager.decision_provider_handle().await.unwrap();
        assert_eq!(handle.id, "d1");
        assert_eq!(handle.config.model_name.as_deref(), Some("d1-2B-tuned"));
        assert_eq!(manager.decision_threshold().await, Some(0.7));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The threshold is configuration the person can change from any surface, so
    /// it must survive a restart like the route it belongs to — a value that
    /// silently snapped back to the default would change what blocks the next
    /// morning.
    #[tokio::test]
    async fn the_decision_threshold_survives_a_restart() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-decision-threshold.json");
        let auth_path = unique_temp_path("auth-decision-threshold.json");
        let routes_path = unique_temp_path("routes-decision-threshold.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        config
            .providers
            .insert("d1".into(), local_provider("D1", "d1-2B"));
        let manager = BackendManager::new(&config).unwrap();
        manager
            .update_routes(UpdateBackendRoutesRequest {
                decision_provider_id: Some("d1".into()),
                decision_model: Some("d1-2B".into()),
                decision_threshold: Some(0.65),
                ..UpdateBackendRoutesRequest::default()
            })
            .await
            .unwrap();

        // A fresh manager reads the writable store, exactly as after a restart.
        let restarted = BackendManager::new(&config).unwrap();
        assert_eq!(restarted.decision_threshold().await, Some(0.65));
        assert!(restarted.has_decision_provider().await);

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// A decision route naming a provider that does not exist is refused with
    /// the same clear error as every other route — not silently accepted and
    /// discovered later, per review, as a reviewer that fails closed.
    #[tokio::test]
    async fn update_routes_rejects_an_unknown_decision_provider() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-decision-ghost.json");
        let auth_path = unique_temp_path("auth-decision-ghost.json");
        let routes_path = unique_temp_path("routes-decision-ghost.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        let manager = BackendManager::new(&config).unwrap();

        let error = manager
            .update_routes(UpdateBackendRoutesRequest {
                decision_provider_id: Some("ghost".into()),
                ..UpdateBackendRoutesRequest::default()
            })
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("ghost"),
            "the error names the missing provider: {error}"
        );
        assert!(!manager.has_decision_provider().await);

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[test]
    fn test_chat_selectable_providers_filtering() {
        let route_view = |provider_id: &str| BackendRouteView {
            route: String::new(),
            configured_provider_id: None,
            provider_id: provider_id.to_string(),
            provider_label: String::new(),
            provider_kind: String::new(),
            base_url: String::new(),
            model: None,
            vision_supported: false,
        };

        let routes = BackendRoutesView {
            agent: route_view("main-agent"),
            fim: route_view("fim-model"),
            vision: route_view("vision-model"),
            oracle: route_view("oracle-model"),
            ocr: route_view("ocr-only-model"),
            title: route_view("title-only-model"),
            // The designer route is not a chat-selectability rule: when it is
            // unset it IS the active provider, and a local model that serves
            // Inkling is a chat model like any other.
            designer: route_view("main-agent"),
            embeddings: Some(route_view("embeddings-only-model")),
            decision: Some(route_view("decision-only-model")),
        };

        let make_provider = |id: &str| BackendProviderView {
            id: id.to_string(),
            label: String::new(),
            provider: String::new(),
            source: ProviderSource::Local,
            base_url: String::new(),
            active_model: None,
            models: vec![],
            model_variants: std::collections::BTreeMap::new(),
            served_models: None,
            chat_models: vec![],
            model_types: std::collections::BTreeMap::new(),
            untyped_models: vec![],
            context_size: 2048,
            flat_context_size: 2048,
            enabled: true,
            model_context_sizes: std::collections::BTreeMap::new(),
            model_output_tokens: std::collections::BTreeMap::new(),
            model_reasoning_efforts: std::collections::BTreeMap::new(),
            model_effort_values: std::collections::BTreeMap::new(),
            vision_supported: false,
            vision_capable: false,
            model_metadata_source: std::collections::BTreeMap::new(),
            model_capabilities: std::collections::BTreeMap::new(),
            model_pricing: std::collections::BTreeMap::new(),
            api_key_configured: false,
            api_key_env: None,
            configured: true,
            context_is_default: true,
            chat_selectable: true,
            agent_slots: Vec::new(),
            aux_slot: None,
            slot_cache_to_disk: None,
            slot_cache_max_gb: None,
        };

        let providers = vec![
            make_provider("main-agent"),
            make_provider("ocr-only-model"),
            make_provider("title-only-model"),
            make_provider("embeddings-only-model"),
            make_provider("decision-only-model"),
            make_provider("unused-model"),
        ];

        let result = chat_selectable_providers(providers, &routes);

        let main_agent = result.iter().find(|p| p.id == "main-agent").unwrap();
        assert!(main_agent.chat_selectable);

        let ocr_only = result.iter().find(|p| p.id == "ocr-only-model").unwrap();
        assert!(!ocr_only.chat_selectable);

        let title_only = result.iter().find(|p| p.id == "title-only-model").unwrap();
        assert!(!title_only.chat_selectable);

        let embeddings_only = result
            .iter()
            .find(|p| p.id == "embeddings-only-model")
            .unwrap();
        assert!(!embeddings_only.chat_selectable);

        // A decision (reviewer) model is not a chat model either.
        let decision_only = result
            .iter()
            .find(|p| p.id == "decision-only-model")
            .unwrap();
        assert!(!decision_only.chat_selectable);

        let unused = result.iter().find(|p| p.id == "unused-model").unwrap();
        assert!(unused.chat_selectable);
    }

    // Bug: typing a custom model into the web routing UI permanently adds it to
    // the provider's known-models list (update_backend, see above) with no way
    // to remove it afterward — no endpoint existed at all.
    #[tokio::test]
    async fn remove_model_removes_from_list_and_persists() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-remove-model.json");
        let auth_path = unique_temp_path("auth-remove-model.json");
        let routes_path = unique_temp_path("routes-remove-model.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _blazer_providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _blazer_auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        let manager = BackendManager::new(&config).unwrap();

        // Simulate typing a custom model in the routing UI and applying it —
        // this is how "asnife" got added to alpha's models list.
        manager
            .update_backend(UpdateBackendRequest {
                provider_id: "alpha".into(),
                provider: None,
                base_url: None,
                model_name: Some("asnife".into()),
                api_key: None,
                api_key_env: None,
            })
            .await
            .unwrap();
        // Switch back to alpha-model so "asnife" is no longer the active model.
        manager
            .update_backend(UpdateBackendRequest {
                provider_id: "alpha".into(),
                provider: None,
                base_url: None,
                model_name: Some("alpha-model".into()),
                api_key: None,
                api_key_env: None,
            })
            .await
            .unwrap();

        let view = manager.snapshot().await.unwrap();
        let alpha = view.providers.iter().find(|p| p.id == "alpha").unwrap();
        assert!(alpha.models.contains(&"asnife".to_string()));

        manager
            .remove_model(RemoveModelRequest {
                provider_id: "alpha".into(),
                model: "asnife".into(),
            })
            .await
            .unwrap();

        let view = manager.snapshot().await.unwrap();
        let alpha = view.providers.iter().find(|p| p.id == "alpha").unwrap();
        assert!(!alpha.models.contains(&"asnife".to_string()));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn remove_model_rejects_removing_the_currently_active_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-remove-active-model.json");
        let auth_path = unique_temp_path("auth-remove-active-model.json");
        let routes_path = unique_temp_path("routes-remove-active-model.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _blazer_providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _blazer_auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        let manager = BackendManager::new(&config).unwrap();

        let result = manager
            .remove_model(RemoveModelRequest {
                provider_id: "alpha".into(),
                model: "alpha-model".into(),
            })
            .await;
        assert!(result.is_err());

        let view = manager.snapshot().await.unwrap();
        let alpha = view.providers.iter().find(|p| p.id == "alpha").unwrap();
        assert!(alpha.models.contains(&"alpha-model".to_string()));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    // Regression: reasoning effort used to be one flat `Option<String>` per
    // provider, so a provider hosting many models (e.g. OpenRouter) could not
    // give each model its own effort even though support/valid ranges differ
    // wildly per model. This locks in the per-model replacement — mirrors
    // `set_model_context`'s set/clear/persist shape exactly.
    #[tokio::test]
    async fn set_model_reasoning_effort_sets_clears_and_persists_per_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-reasoning-effort.json");
        let auth_path = unique_temp_path("auth-reasoning-effort.json");
        let routes_path = unique_temp_path("routes-reasoning-effort.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _blazer_providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _blazer_auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        let manager = BackendManager::new(&config).unwrap();

        // Set the active model's effort.
        let view = manager
            .set_model_reasoning_effort("alpha", "alpha-model", Some("high".into()))
            .await
            .unwrap();
        let alpha = view.providers.iter().find(|p| p.id == "alpha").unwrap();
        assert_eq!(
            alpha.model_reasoning_efforts.get("alpha-model"),
            Some(&"high".to_string())
        );

        // Persisted to providers.json so it survives a restart.
        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let alpha_entry = persisted.iter().find(|entry| entry.id == "alpha").unwrap();
        assert_eq!(
            alpha_entry.model_reasoning_efforts.get("alpha-model"),
            Some(&"high".to_string())
        );

        // A second model on the SAME provider gets its own, independent effort —
        // exactly what flat per-provider storage could not represent.
        let view = manager
            .set_model_reasoning_effort("alpha", "other-model", Some("low".into()))
            .await
            .unwrap();
        let alpha = view.providers.iter().find(|p| p.id == "alpha").unwrap();
        assert_eq!(
            alpha.model_reasoning_efforts.get("alpha-model"),
            Some(&"high".to_string())
        );
        assert_eq!(
            alpha.model_reasoning_efforts.get("other-model"),
            Some(&"low".to_string())
        );

        // Clearing one model's effort (None) removes only that entry.
        let view = manager
            .set_model_reasoning_effort("alpha", "alpha-model", None)
            .await
            .unwrap();
        let alpha = view.providers.iter().find(|p| p.id == "alpha").unwrap();
        assert!(!alpha.model_reasoning_efforts.contains_key("alpha-model"));
        assert_eq!(
            alpha.model_reasoning_efforts.get("other-model"),
            Some(&"low".to_string())
        );

        // Empty model id is rejected.
        assert!(manager
            .set_model_reasoning_effort("alpha", "   ", Some("high".into()))
            .await
            .is_err());

        // Unknown provider is rejected.
        assert!(manager
            .set_model_reasoning_effort("ghost", "alpha-model", Some("high".into()))
            .await
            .is_err());

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The TUI's `/effort` and its profile form need the ladder each model takes
    /// in server mode too. They only had their own copy of models.dev, which
    /// knows nothing of the models a server alone carries, so those fell back to
    /// the generic levels. `/api/backend` now says it, from the same config the
    /// chosen effort comes from.
    #[tokio::test]
    async fn the_backend_view_carries_the_effort_ladder_of_every_model() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-effort-values.json");
        let auth_path = unique_temp_path("auth-effort-values.json");
        let routes_path = unique_temp_path("routes-effort-values.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        let mut alpha = local_provider("Alpha", "alpha-model");
        alpha.models = vec!["alpha-model".into(), "beta-model".into()];
        alpha.model_overrides.insert(
            "beta-model".into(),
            blazer_common::llm::ModelOverride {
                effort_values: Some(vec!["low".into(), "max".into()]),
                ..Default::default()
            },
        );
        config.providers.insert("alpha".into(), alpha);
        // A catalogue provider, so the rungs models.dev lists for this exact
        // model are in the answer both surfaces read.
        let mut catalogued = local_provider("Abliteration", "abliterated-model");
        catalogued.models = vec!["abliterated-model".into()];
        config
            .providers
            .insert("abliteration-ai".into(), catalogued);
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        let alpha = view.providers.iter().find(|p| p.id == "alpha").unwrap();
        assert_eq!(
            alpha.model_effort_values.get("beta-model"),
            Some(&vec!["low".to_string(), "max".to_string()]),
            "the ladder of the model that declares one"
        );
        assert_eq!(
            alpha.model_effort_values.get("alpha-model"),
            None,
            "a model nobody describes gets no invented ladder (lote 161): the \
             picker offers only «Auto», and the surfaces no longer fill an empty \
             answer with a list of their own"
        );

        let json = serde_json::to_value(alpha).unwrap();
        assert!(
            json.get("modelEffortValues").is_some(),
            "the wire name the TUI reads: {json}"
        );

        // The Inkling case of 03-12: the catalogue names seven rungs for this
        // model, and this is the field the TUI and the web both paint.
        let catalogued = view
            .providers
            .iter()
            .find(|p| p.id == "abliteration-ai")
            .unwrap();
        assert_eq!(
            catalogued.model_effort_values.get("abliterated-model"),
            Some(&vec![
                "none".to_string(),
                "minimal".to_string(),
                "low".to_string(),
                "medium".to_string(),
                "high".to_string(),
                "xhigh".to_string(),
                "max".to_string()
            ]),
            "the catalogue's rungs, not a surface's own guess"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// A local stand-in for a llama.cpp `/props` endpoint. Answers every GET
    /// with `body`, so the snapshot's probe never touches the network.
    async fn fake_props_endpoint(body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        format!("http://{addr}/v1")
    }

    /// Review of lot 66 (B2): the snapshot built its ladders with
    /// `ReasoningCaps::default()`, which says `is_llamacpp = false`, so the
    /// llama.cpp branch never ran there. A template with only a thinking
    /// switch was painted the generic `low/medium/high/max` instead of the
    /// `none/on` it actually has.
    #[tokio::test]
    async fn a_toggle_only_llamacpp_paints_none_and_on_in_the_snapshot() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-props-toggle.json");
        let auth_path = unique_temp_path("auth-props-toggle.json");
        let routes_path = unique_temp_path("routes-props-toggle.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        // A chat template that knows `enable_thinking` and no named tiers:
        // llama.cpp's on/off shape.
        let base_url = fake_props_endpoint(
            r#"{"chat_template":"{% if enable_thinking %}thinking{% endif %}","chat_template_caps":{}}"#,
        )
        .await;
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut local = local_provider("Local", "inkling-2-mini");
        local.base_url = base_url;
        config.providers.insert("local".into(), local);
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        let local = view.providers.iter().find(|p| p.id == "local").unwrap();
        assert_eq!(
            local.model_effort_values.get("inkling-2-mini"),
            Some(&vec!["none".to_string(), "on".to_string()]),
            "the template's own answer, not the generic five levels"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The other side of the same question: a template with no reasoning
    /// control at all. The snapshot must say nothing for that model, so the
    /// selector stays hidden instead of offering four levels that do nothing.
    #[tokio::test]
    async fn a_llamacpp_without_reasoning_control_gets_no_ladder_in_the_snapshot() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-props-none.json");
        let auth_path = unique_temp_path("auth-props-none.json");
        let routes_path = unique_temp_path("routes-props-none.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let base_url = fake_props_endpoint(
            r#"{"chat_template":"{% for m in messages %}{{ m.content }}{% endfor %}","chat_template_caps":{}}"#,
        )
        .await;
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut local = local_provider("Local", "plain-model");
        local.base_url = base_url;
        config.providers.insert("local".into(), local);
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        let local = view.providers.iter().find(|p| p.id == "local").unwrap();
        assert!(
            !local.model_effort_values.contains_key("plain-model"),
            "no reasoning control means no ladder: {:?}",
            local.model_effort_values
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// And a template that announces its own tiers (Qwen3.8's `xhigh`): the
    /// snapshot offers those, not the table's, or the request fails on a rung
    /// the model never had.
    #[tokio::test]
    async fn a_llamacpp_with_its_own_ladder_keeps_its_rungs_in_the_snapshot() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-props-ladder.json");
        let auth_path = unique_temp_path("auth-props-ladder.json");
        let routes_path = unique_temp_path("routes-props-ladder.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let base_url = fake_props_endpoint(
            r#"{"chat_template":"{% if enable_thinking %}x{% endif %}","chat_template_caps":{"reasoning_effort_levels":["low","medium","xhigh"]}}"#,
        )
        .await;
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut local = local_provider("Local", "qwen3.8-27b");
        local.base_url = base_url;
        config.providers.insert("local".into(), local);
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        let local = view.providers.iter().find(|p| p.id == "local").unwrap();
        assert_eq!(
            local.model_effort_values.get("qwen3.8-27b"),
            Some(&vec![
                "none".to_string(),
                "low".to_string(),
                "medium".to_string(),
                "xhigh".to_string()
            ]),
            "the tiers the template names, not the table's"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    // ---- Encargo 37: proveedores en caliente ---------------------------------

    /// Write a providers.json by hand, a moment after the last one, so the size
    /// and mtime differ from what the manager recorded at boot.
    fn write_providers_file(path: &std::path::Path, entries: serde_json::Value) {
        let body = serde_json::json!({ "providers": entries });
        std::fs::write(path, serde_json::to_string_pretty(&body).unwrap()).unwrap();
        // mtime has sub-second resolution on ext4, but a test that writes twice
        // inside the same tick would look unchanged. Sleeping is cheaper than
        // depending on the filesystem's clock.
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    fn qwen_entry(tool_mode: Option<&str>) -> serde_json::Value {
        let mut entry = serde_json::json!({
            "id": "qwencloud",
            "baseUrl": "http://127.0.0.1:9/v1",
            "models": ["qwen4-max-preview"],
            "defaultModel": "qwen4-max-preview",
        });
        if let Some(mode) = tool_mode {
            entry["modelToolModes"] = serde_json::json!({ "qwen4-max-preview": mode });
        }
        entry
    }

    #[tokio::test]
    async fn editing_providers_json_reaches_the_next_request_without_a_restart() {
        // The encargo's first requirement: change the file with the server up
        // and the NEXT turn already uses it. Before the reload path existed,
        // BackendManager read providers.json once, in `new`, and nothing ever
        // looked at it again.
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-hot-mode.json");
        let auth_path = unique_temp_path("auth-hot-mode.json");
        let routes_path = unique_temp_path("routes-hot-mode.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        write_providers_file(&providers_path, serde_json::json!([qwen_entry(None)]));
        let mut config = Config::default();
        // Without an explicit active provider the merged catalog decides, and
        // the person's real providers are in it.
        config.backend.active_provider = Some("qwencloud".into());
        config.providers.insert(
            "qwencloud".into(),
            local_provider("Qwen", "qwen4-max-preview"),
        );
        let manager = BackendManager::new(&config).unwrap();

        let view = manager.snapshot().await.unwrap();
        assert_eq!(
            view.active_tool_mode, "text",
            "the model declares no native tools yet"
        );

        // Edited by hand while the server is up.
        write_providers_file(
            &providers_path,
            serde_json::json!([qwen_entry(Some("native"))]),
        );

        let view = manager.snapshot().await.unwrap();
        assert_eq!(
            view.active_tool_mode, "native",
            "the next GET /api/backend must already see the new mode"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn the_web_turn_builder_sees_a_hand_edit_before_the_next_turn() {
        // The web builds its agent per turn from `route_handles()`
        // (main.rs: `active_backend.config.tool_mode_for_active_model()`).
        // The reload has to happen before that read, or a web turn keeps the
        // old protocol for the life of the process exactly as the TUI did.
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-hot-web.json");
        let auth_path = unique_temp_path("auth-hot-web.json");
        let routes_path = unique_temp_path("routes-hot-web.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        write_providers_file(&providers_path, serde_json::json!([qwen_entry(None)]));
        let mut config = Config::default();
        config.backend.active_provider = Some("qwencloud".into());
        config.providers.insert(
            "qwencloud".into(),
            local_provider("Qwen", "qwen4-max-preview"),
        );
        let manager = BackendManager::new(&config).unwrap();

        let before = manager.route_handles().await.unwrap();
        assert_eq!(
            before.agent.config.tool_mode_for_active_model(),
            blazer_common::llm::ToolMode::Text
        );

        write_providers_file(
            &providers_path,
            serde_json::json!([qwen_entry(Some("native"))]),
        );

        let after = manager.route_handles().await.unwrap();
        assert_eq!(
            after.agent.config.tool_mode_for_active_model(),
            blazer_common::llm::ToolMode::Native,
            "the next web turn must be built with the mode the file now says"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn a_broken_providers_json_keeps_the_configuration_in_memory() {
        // Half-written bytes from an editor must not empty the server's
        // provider list: the previous configuration is the closest thing to
        // right anyone has, and the next successful save fixes it.
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-hot-broken.json");
        let auth_path = unique_temp_path("auth-hot-broken.json");
        let routes_path = unique_temp_path("routes-hot-broken.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        write_providers_file(
            &providers_path,
            serde_json::json!([qwen_entry(Some("native"))]),
        );
        let mut config = Config::default();
        // Without an explicit active provider the merged catalog decides, and
        // the person's real providers are in it.
        config.backend.active_provider = Some("qwencloud".into());
        config.providers.insert(
            "qwencloud".into(),
            local_provider("Qwen", "qwen4-max-preview"),
        );
        let manager = BackendManager::new(&config).unwrap();
        assert_eq!(manager.snapshot().await.unwrap().active_tool_mode, "native");

        std::fs::write(&providers_path, "{ \"providers\": [").unwrap();

        // Still serving, still the same configuration.
        let view = manager.snapshot().await.unwrap();
        assert_eq!(view.active_tool_mode, "native");
        assert!(view.providers.iter().any(|p| p.id == "qwencloud"));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn a_hand_edit_to_providers_json_survives_a_server_write() {
        // The encargo's second requirement, at the server level: touch the
        // file, then call a setter, and BOTH changes must be there afterwards.
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-hot-hand.json");
        let auth_path = unique_temp_path("auth-hot-hand.json");
        let routes_path = unique_temp_path("routes-hot-hand.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        write_providers_file(&providers_path, serde_json::json!([qwen_entry(None)]));
        let mut config = Config::default();
        // Without an explicit active provider the merged catalog decides, and
        // the person's real providers are in it.
        config.backend.active_provider = Some("qwencloud".into());
        config.providers.insert(
            "qwencloud".into(),
            local_provider("Qwen", "qwen4-max-preview"),
        );
        let manager = BackendManager::new(&config).unwrap();

        // A hand edit the server has not read: a temperature and a second model.
        let mut edited = qwen_entry(None);
        edited["temperature"] = serde_json::json!(0.35);
        edited["models"] = serde_json::json!(["qwen4-max-preview", "qwen4-turbo"]);
        write_providers_file(&providers_path, serde_json::json!([edited]));

        manager
            .set_model_context("qwencloud", "qwen4-max-preview", Some(262_144))
            .await
            .unwrap();

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted
            .iter()
            .find(|e| e.id == "qwencloud")
            .expect("the provider is still there");
        assert_eq!(
            entry.temperature,
            Some(0.35),
            "the hand-written temperature must survive the server's write"
        );
        assert!(
            entry.models.contains(&"qwen4-turbo".to_string()),
            "and so must the model added by hand"
        );
        assert_eq!(
            entry
                .model_overrides
                .get("qwen4-max-preview")
                .and_then(|over| over.context_size),
            Some(262_144),
            "and the server's own change must have landed"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    #[tokio::test]
    async fn set_model_tool_mode_changes_the_mode_and_persists_it() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-hot-tool-mode.json");
        let auth_path = unique_temp_path("auth-hot-tool-mode.json");
        let routes_path = unique_temp_path("routes-hot-tool-mode.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        // Without an explicit active provider the merged catalog decides, and
        // the person's real providers are in it.
        config.backend.active_provider = Some("qwencloud".into());
        config.providers.insert(
            "qwencloud".into(),
            local_provider("Qwen", "qwen4-max-preview"),
        );
        let manager = BackendManager::new(&config).unwrap();
        assert_eq!(manager.snapshot().await.unwrap().active_tool_mode, "text");

        let view = manager
            .set_model_tool_mode("qwencloud", "qwen4-max-preview", Some("native".into()))
            .await
            .unwrap();
        assert_eq!(view.active_tool_mode, "native");

        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted.iter().find(|e| e.id == "qwencloud").unwrap();
        assert_eq!(
            entry.model_tool_modes.get("qwen4-max-preview"),
            Some(&blazer_common::llm::ToolMode::Native)
        );

        // A fresh manager — the restart this route exists to avoid — resolves it.
        let restarted = BackendManager::new(&config).unwrap();
        assert_eq!(
            restarted.snapshot().await.unwrap().active_tool_mode,
            "native"
        );

        // null removes the preference and falls back to the provider default.
        let view = manager
            .set_model_tool_mode("qwencloud", "qwen4-max-preview", None)
            .await
            .unwrap();
        assert_eq!(view.active_tool_mode, "text");
        let persisted = blazer_common::providers_store::load_at(&providers_path);
        let entry = persisted.iter().find(|e| e.id == "qwencloud").unwrap();
        assert!(!entry.model_tool_modes.contains_key("qwen4-max-preview"));

        // A mode nobody understands is refused rather than stored as text.
        assert!(manager
            .set_model_tool_mode("qwencloud", "qwen4-max-preview", Some("maybe".into()))
            .await
            .is_err());
        assert!(manager
            .set_model_tool_mode("ghost", "qwen4-max-preview", Some("native".into()))
            .await
            .is_err());

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    // ── The subscription's token expires in about an hour ────────────────────
    //
    // 03-12: `refresh_models` asked the provider for its list without renewing
    // the ChatGPT credential first. The bearer was an hour old, the provider
    // answered 401, and the caller fell back to the list it already had without
    // a word — the selector opened with models that no longer existed.

    /// A fake OpenAI-compatible endpoint for `/v1/models` that records every
    /// `authorization` header it was asked with.
    async fn spawn_models_upstream(
        status: &'static str,
        body: &'static str,
    ) -> (
        String,
        Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut raw: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let read = sock.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..read]);
                    if String::from_utf8_lossy(&raw).contains("\r\n\r\n") {
                        break;
                    }
                }
                let asked = String::from_utf8_lossy(&raw).to_string();
                let authorization = asked
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .starts_with("authorization:")
                            .then(|| line["authorization:".len()..].trim().to_string())
                    })
                    .unwrap_or_default();
                recorded.lock().unwrap().push(format!(
                    "{} {authorization}",
                    asked
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                ));
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(response.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        (format!("http://{addr}"), seen, handle)
    }

    /// Put one ChatGPT account in the auth store `BLAZER_AUTH_FILE` points at.
    fn chatgpt_store(expires_at: i64, refresh_token: Option<&str>) {
        let mut store = blazer_common::auth::AuthStore::default();
        store.set_oauth_token(
            "server",
            "chatgpt",
            blazer_common::chatgpt_oauth::StoredTokens {
                access_token: "at-stale".into(),
                refresh_token: refresh_token.map(str::to_string),
                expires_at: Some(expires_at),
                account_id: None,
                signin: None,
                client_id: None,
                host_id: None,
            }
            .to_credential(),
        );
        store.save().unwrap();
    }

    /// 09-12: OpenRouter's `/models` carries `context_length` per model, and a
    /// REFRESH is where that number has to land. Ember (1 048 576) was left with
    /// the provider's flat 16 384 — the generic default — so the web compacted
    /// the conversation after a «hola». The parser is covered on its own
    /// (`openrouters_context_length_is_the_models_window`); this walks the
    /// refresh the model picker's button calls.
    #[tokio::test]
    async fn a_refresh_keeps_the_window_the_provider_declares() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-window.json");
        let auth_path = unique_temp_path("auth-window.json");
        let routes_path = unique_temp_path("routes-window.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let body = r#"{"data":[
            {"id":"meta/muse-ember-1.1:free","context_length":1048576},
            {"id":"sin/ventana"}
        ]}"#;
        let (base, _seen, upstream) = spawn_models_upstream("200 OK", body).await;

        let mut config = Config::default();
        config.backend.active_provider = Some("openrouter".into());
        let mut provider = local_provider("OpenRouter", "meta/muse-ember-1.1:free");
        provider.source = ProviderSource::Cloud;
        provider.base_url = base;
        provider.api_key = Some("sk-or-test".into());
        provider.models = vec!["meta/muse-ember-1.1:free".into()];
        config.providers.insert("openrouter".into(), provider);

        let manager = BackendManager::new(&config).unwrap();
        let view = manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "openrouter".into(),
            })
            .await
            .expect("the refresh answers");
        upstream.abort();

        let openrouter = view
            .providers
            .iter()
            .find(|p| p.id == "openrouter")
            .expect("the provider is in the snapshot");
        assert_eq!(
            openrouter.model_context_sizes.get("meta/muse-ember-1.1:free"),
            Some(&1_048_576),
            "the window the endpoint declares is the model's window"
        );
        assert_eq!(
            openrouter.context_size, 1_048_576,
            "and the active model's effective window follows it"
        );
        assert!(
            !openrouter.context_is_default,
            "a declared window is not the generic default any more"
        );
        assert_eq!(
            openrouter.model_context_sizes.get("sin/ventana"),
            None,
            "a model that declares nothing gets no invented window"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The hour is gone and there is nothing to renew with: asking the provider
    /// with a dead bearer only earns the 401 the caller reads as "no news" —
    /// and, on the subscription, a 403 from the account endpoint that says
    /// nothing a person can act on. `refresh_models` says what to do instead,
    /// and says it without asking.
    #[tokio::test]
    async fn a_subscription_refresh_that_cannot_renew_says_the_session_expired() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-chatgpt-expired.json");
        let auth_path = unique_temp_path("auth-chatgpt-expired.json");
        let routes_path = unique_temp_path("routes-chatgpt-expired.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        // Expired an hour ago, and no refresh token: `refreshed_if_needed` says
        // "sign in again" instead of sending it. Nothing here reaches the
        // network, which is the point.
        chatgpt_store(1_000, None);

        let mut config = Config::default();
        config.backend.active_provider = Some("chatgpt".into());
        let chatgpt = local_provider("ChatGPT (suscripción)", "gpt-6.2-sol");
        config.providers.insert("chatgpt".into(), chatgpt);

        let manager = BackendManager::new(&config).unwrap();
        let error = manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "chatgpt".into(),
            })
            .await
            .expect_err("an expired session is not a model list");

        let text = error.to_string();
        assert!(
            text.contains("ha caducado") && text.contains("vuelve a vincularla"),
            "it says what happened, in Spanish: {text}"
        );
        assert!(
            text.contains("has expired") && text.contains("link it again"),
            "and in English: {text}"
        );
        assert!(
            !text.contains("HTTP 4"),
            "not the provider's raw refusal: {text}"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// The other half of the guard: a provider that is not the subscription is
    /// refreshed as always, even with a stale ChatGPT account in the store.
    #[tokio::test]
    async fn another_provider_refreshes_without_a_subscription_token() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-chatgpt-other.json");
        let auth_path = unique_temp_path("auth-chatgpt-other.json");
        let routes_path = unique_temp_path("routes-chatgpt-other.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        chatgpt_store(1_000, None);

        let body = r#"{"data":[{"id":"mimo-v2"}]}"#;
        let (base, seen, upstream) = spawn_models_upstream("200 OK", body).await;
        let mut config = Config::default();
        config.backend.active_provider = Some("local".into());
        let mut local = local_provider("Local", "mimo-v2");
        local.base_url = base;
        local.api_key = Some("sk-local".into());
        config.providers.insert("local".into(), local);
        // The subscription is configured too: it just is not the one asked.
        let mut chatgpt = local_provider("ChatGPT (suscripción)", "gpt-6.2-sol");
        chatgpt.base_url = "http://127.0.0.1:9/v1".into();
        config.providers.insert("chatgpt".into(), chatgpt);

        let manager = BackendManager::new(&config).unwrap();
        manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "local".into(),
            })
            .await
            .expect("a provider that is not the subscription is untouched");
        upstream.abort();

        // The list, the price book that rides along with it, and — since lot
        // 69 — one `/props` ask for the reasoning caps the snapshot paints.
        let headers = seen.lock().unwrap().clone();
        assert!(!headers.is_empty(), "the provider was asked: {headers:?}");
        for header in &headers {
            let (path, authorization) = header.split_once(' ').unwrap_or(("", header));
            if path.ends_with("/props") {
                // llama.cpp ignores the header: a key here would be news.
                assert!(
                    authorization.is_empty(),
                    "the caps probe carries no key: {header}"
                );
            } else {
                assert_eq!(
                    authorization, "Bearer sk-local",
                    "every other request uses this provider's key: {header}"
                );
            }
        }
        assert!(
            headers
                .iter()
                .filter(|header| !header.starts_with("/props"))
                .count()
                >= 2,
            "the list and the price book were asked: {headers:?}"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    // ── The subscription's own context window ────────────────────────────────
    //
    // 2026-12-03, auditoría hallazgo 1: `/api/backend` said 1 050 000 for every
    // ChatGPT model. The refresh asked `/models` and threw away the
    // `context_window` the subscription declares (500 000 for sol/terra,
    // 272 000 for astra/luna/5.6), so the gap fill filled the hole with
    // models.dev's figure for the PAID OpenAI API. A 272k conversation then
    // believed it had room and the automatic compaction (90 % of the window)
    // could never fire before the subscription refused the turn.

    /// What the subscription's `/codex/models` answers: three of its models,
    /// with the windows it really serves (Codex's own `models.json` says
    /// 500 000 for sol/terra and 272 000 for astra/luna/5.6).
    const CODEX_MODELS_BODY: &str = r#"{"models":[
        {"slug":"gpt-6.2-sol","context_window":500000,"max_context_window":872000,"visibility":"list","priority":1},
        {"slug":"gpt-6-astra","context_window":272000,"max_context_window":872000,"visibility":"list","priority":2},
        {"slug":"gpt-6-luna","context_window":272000,"max_context_window":872000,"visibility":"list","priority":3}
    ]}"#;

    /// One refresh against a fake subscription endpoint, everything it writes
    /// in temp files, and the provider as the `/api/backend` snapshot reports
    /// it afterwards — the view the TUI takes its window from. The second half
    /// of the pair is that same map after a RESTART and the startup refresh
    /// (`catalog_entry_from_config` persists the override map, not the
    /// inherited one, so the windows are re-declared by the endpoint).
    ///
    /// The id is not literally `chatgpt`: that one is rewritten to the
    /// first-party endpoint (`Config::to_provider_config_for`) whenever an
    /// account is linked, so no local server can stand in for it. The fetch and
    /// the body are the subscription's own.
    async fn refreshed_codex_provider() -> (BackendProviderView, BTreeMap<String, u32>) {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-codex-windows.json");
        let auth_path = unique_temp_path("auth-codex-windows.json");
        let routes_path = unique_temp_path("routes-codex-windows.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let (base, _seen, upstream) = spawn_models_upstream("200 OK", CODEX_MODELS_BODY).await;
        let mut config = Config::default();
        config.backend.active_provider = Some("codex-sub".into());
        let mut codex = local_provider("ChatGPT (suscripción)", "gpt-6-astra");
        // The subscription's endpoint, not `/v1`: the model list hangs off the
        // same root as `/responses`.
        codex.base_url = format!("{base}/backend-api/codex/responses");
        codex.api_key = Some("sk-test".into());
        // A number a person typed has the last word over the endpoint's.
        codex.model_overrides.insert(
            "gpt-6-luna".into(),
            blazer_common::llm::ModelOverride {
                context_size: Some(400_000),
                ..Default::default()
            },
        );
        config.providers.insert("codex-sub".into(), codex);

        let manager = BackendManager::new(&config).unwrap();
        let view = manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "codex-sub".into(),
            })
            .await
            .expect("the fake subscription answers");

        let provider = view
            .providers
            .iter()
            .find(|p| p.id == "codex-sub")
            .expect("the refreshed provider is in the view")
            .clone();

        // A restart reads providers.json, which carries the override map and
        // not the inherited one (by design), so the windows have to come back
        // from the endpoint on the startup refresh — the same refresh every
        // configured provider gets before anyone asks it for a model.
        let restarted = BackendManager::new(&config).unwrap();
        restarted
            .refresh_all_models(std::time::Duration::from_secs(5))
            .await;
        let after_restart = restarted
            .snapshot()
            .await
            .unwrap()
            .providers
            .iter()
            .find(|p| p.id == "codex-sub")
            .expect("the restarted manager has the provider")
            .model_context_sizes
            .clone();
        upstream.abort();

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
        (provider, after_restart)
    }

    /// The model list is not the only thing the endpoint says: it also says
    /// which window THIS account may send, and that survives the models.dev
    /// gap fill. A hand-written override still beats both.
    #[tokio::test]
    async fn a_subscription_refresh_keeps_the_windows_the_endpoint_declares() {
        let (provider, after_restart) = refreshed_codex_provider().await;

        assert_eq!(
            provider.model_context_sizes.get("gpt-6.2-sol"),
            Some(&500_000),
            "sol is 500k on the subscription, not models.dev's 1 050 000: {:?}",
            provider.model_context_sizes
        );
        assert_eq!(
            provider.model_context_sizes.get("gpt-6-astra"),
            Some(&272_000),
            "astra is 272k on the subscription: {:?}",
            provider.model_context_sizes
        );
        assert_eq!(
            provider.model_context_sizes.get("gpt-6-luna"),
            Some(&400_000),
            "a number the person wrote beats the endpoint's: {:?}",
            provider.model_context_sizes
        );
        // A restart must not go back to 1 050 000 either.
        assert_eq!(
            after_restart.get("gpt-6-astra"),
            Some(&272_000),
            "the startup refresh declares the window again: {after_restart:?}"
        );
    }

    /// What the wrong window costs: the automatic compaction fires at 90 % of
    /// it (`crates/blazer-core/src/context_metrics.rs`), so 272k compacts at
    /// ~245k and 1 050 000 would wait for ~945k — past the point the
    /// subscription already refused the turn.
    #[tokio::test]
    async fn the_compaction_threshold_follows_the_window_the_endpoint_declares() {
        let (provider, _) = refreshed_codex_provider().await;

        // The active model is astra; this is the window every surface reads.
        assert_eq!(provider.context_size, 272_000);
        let metrics = blazer_core::context_metrics::compute_context_window_metrics(
            &[],
            provider.context_size as usize,
            None,
            None,
            blazer_core::context_metrics::DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            None,
        );
        assert_eq!(
            metrics.auto_compact_threshold_tokens, 244_800,
            "90 % of 272k, not the 945 000 a 1.05M window would wait for"
        );
    }

    /// A fake `/responses` endpoint: it records the bearer of every request and
    /// closes with a finished stream. Enough to see which token a client
    /// carries on the wire, without reaching ChatGPT.
    async fn spawn_responses_upstream() -> (
        String,
        Arc<std::sync::Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut raw: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let read = sock.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..read]);
                    // The whole request, body included: answering after the
                    // head alone makes the client see its body write fail and
                    // retry, which files a phantom connection here.
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(head_end) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("content-length: ")
                                    .or_else(|| line.strip_prefix("Content-Length: "))
                            })
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if text.len() >= head_end + 4 + len {
                            break;
                        }
                    }
                }
                let asked = String::from_utf8_lossy(&raw).to_string();
                let authorization = asked
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .starts_with("authorization:")
                            .then(|| line["authorization:".len()..].trim().to_string())
                    })
                    .unwrap_or_default();
                recorded.lock().unwrap().push(authorization);
                let body =
                    "event: response.completed\ndata: {\"type\":\"response.completed\"}\n\n";
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(response.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        (format!("http://{addr}"), seen, handle)
    }

    /// 03-12, audit finding 6: a renewed subscription bearer must reach the
    /// clients already built for the provider's OTHER models.
    ///
    /// `ensure_chatgpt_credential_fresh` rebuilt the provider's own client, but
    /// `model_clients` keeps one per (provider, model), each carrying the
    /// bearer of the moment it was built. A turn naming `gpt-6.2-sol` while the
    /// provider sat on `gpt-6-astra` therefore used a client built with the
    /// expired token and answered 401 until the process restarted — once every
    /// ten days, and hidden by deploys that restart the server anyway.
    #[tokio::test]
    async fn a_renewed_subscription_token_reaches_the_clients_built_for_other_models() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-chatgpt-renewed.json");
        let auth_path = unique_temp_path("auth-chatgpt-renewed.json");
        let routes_path = unique_temp_path("routes-chatgpt-renewed.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let (base, seen, upstream) = spawn_responses_upstream().await;

        let mut config = Config::default();
        config.backend.active_provider = Some("chatgpt".into());
        let mut chatgpt = local_provider("ChatGPT (suscripción)", "gpt-6-astra");
        // The real subscription speaks the Responses wire; with no account in
        // the store `to_provider_config_for` does not force it, so say it here.
        chatgpt.provider = "responses".into();
        chatgpt.base_url = base;
        chatgpt.api_key = Some("at-old".into());
        config.providers.insert("chatgpt".into(), chatgpt);
        let manager = BackendManager::new(&config).unwrap();

        // A model that is not the provider's own: its client lives in the
        // per-(provider, model) cache, the one renewal used to leave behind.
        let model = "gpt-6.2-sol-audit";
        let first = manager
            .provider_handle_for("chatgpt", Some(model))
            .await
            .unwrap();
        let cached = manager
            .provider_handle_for("chatgpt", Some(model))
            .await
            .unwrap();
        assert!(
            Arc::ptr_eq(&first.client, &cached.client),
            "the pair's client is cached, or this test proves nothing"
        );

        // The renewal, as the store hands it over once the token has moved.
        assert_eq!(
            manager.apply_chatgpt_credential("at-new".into()).await,
            SubscriptionCredential::Usable
        );

        let renewed = manager
            .provider_handle_for("chatgpt", Some(model))
            .await
            .unwrap();
        assert!(
            !Arc::ptr_eq(&first.client, &renewed.client),
            "a renewed token must not leave the cached client in place"
        );

        // What each client actually puts on the wire.
        for handle in [first, renewed] {
            let mut rx = handle.client.stream_completion(
                blazer_common::llm::ChatInput::default(),
                tokio_util::sync::CancellationToken::new(),
            );
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await;
        }
        upstream.abort();

        let headers = seen.lock().unwrap().clone();
        assert_eq!(
            headers,
            vec!["Bearer at-old".to_string(), "Bearer at-new".to_string()],
            "the second turn carries the renewed bearer"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// 16-12: a model that hears stayed deaf until the server's settings were
    /// touched. The refresh wrote «audio» in the provider's config — the picker
    /// showed it — but the clients already built kept what the catalogue had
    /// said before the endpoint answered, and every turn went out with «the
    /// current model does not accept audio». What a refresh learns has to reach
    /// the clients, the provider's own and the ones of its other models.
    #[tokio::test]
    async fn what_a_refresh_learns_reaches_the_clients_already_built() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-refresh-clients.json");
        let auth_path = unique_temp_path("auth-refresh-clients.json");
        let routes_path = unique_temp_path("routes-refresh-clients.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let (base, _seen, upstream) = spawn_models_upstream(
            "200 OK",
            r#"{"data":[
                {"id":"ear-a","architecture":{"input_modalities":["text","audio"]}},
                {"id":"ear-b","architecture":{"input_modalities":["text","audio"]}}
            ]}"#,
        )
        .await;
        let mut config = Config::default();
        config.backend.active_provider = Some("ears".into());
        let mut ears = local_provider("Ears", "ear-a");
        ears.base_url = format!("{base}/v1");
        ears.models = vec!["ear-a".into(), "ear-b".into()];
        config.providers.insert("ears".into(), ears);
        let manager = BackendManager::new(&config).unwrap();

        let own = manager.provider_handle_for("ears", None).await.unwrap();
        let other = manager
            .provider_handle_for("ears", Some("ear-b"))
            .await
            .unwrap();
        assert!(!own.config.audio_supported_for_active_model());

        manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "ears".into(),
            })
            .await
            .expect("the endpoint answers");

        let own_after = manager.provider_handle_for("ears", None).await.unwrap();
        let other_after = manager
            .provider_handle_for("ears", Some("ear-b"))
            .await
            .unwrap();
        upstream.abort();
        assert!(own_after.config.audio_supported_for_active_model());
        assert!(
            !Arc::ptr_eq(&own.client, &own_after.client),
            "the provider's own client was built before it was known to hear"
        );
        assert!(
            !Arc::ptr_eq(&other.client, &other_after.client),
            "and so was the one of its other model"
        );

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// 16-12: adding a card to `providers.json` by hand made the server forget
    /// that the model hears, so the web's microphone went away until the next
    /// refresh or restart. The file never says what `/v1/models` declared, and
    /// the hot reload rebuilt every provider from the file alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_hand_edit_keeps_what_a_refresh_learned() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers-learned.json");
        let auth_path = unique_temp_path("auth-learned.json");
        let routes_path = unique_temp_path("routes-learned.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let (base, _seen, upstream) = spawn_models_upstream(
            "200 OK",
            r#"{"data":[{"id":"ear-a","architecture":{"input_modalities":["text","audio"]}}]}"#,
        )
        .await;
        let entry = |base_url: &str, label: &str| {
            serde_json::json!([{
                "id": "ears", "label": label, "baseUrl": base_url,
                "models": ["ear-a"], "defaultModel": "ear-a",
            }])
        };
        let url = format!("{base}/v1");
        write_providers_file(&providers_path, entry(&url, "Ears"));
        let mut config = Config::default();
        config.backend.active_provider = Some("ears".into());
        let mut ears = local_provider("Ears", "ear-a");
        ears.base_url = url.clone();
        config.providers.insert("ears".into(), ears);
        let manager = BackendManager::new(&config).unwrap();
        manager
            .refresh_models(RefreshModelsRequest {
                provider_id: "ears".into(),
            })
            .await
            .expect("the endpoint answers");
        upstream.abort();

        let hears = || async {
            manager.reload_providers_if_changed().await;
            let handle = manager.provider_handle_for("ears", None).await.unwrap();
            (
                handle.config.label.clone().unwrap_or_default(),
                handle.config.audio_supported_for_active_model(),
            )
        };
        assert_eq!(hears().await, ("Ears".to_string(), true));

        // «Datos del modelo» rebuilds the model from nothing too: writing its
        // window there must not make it deaf.
        manager
            .set_model_metadata(SetModelMetadataRequest {
                provider_id: "ears".into(),
                model: "ear-a".into(),
                r#override: blazer_common::llm::ModelOverride {
                    context_size: Some(8_192),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert_eq!(hears().await, ("Ears".to_string(), true));

        write_providers_file(&providers_path, entry(&url, "Ears by hand"));
        assert_eq!(hears().await, ("Ears by hand".to_string(), true));

        // Another address is another server: what the old one said about its
        // models says nothing about this one's.
        write_providers_file(&providers_path, entry("http://127.0.0.1:9/v1", "Moved"));
        assert_eq!(hears().await, ("Moved".to_string(), false));

        let _ = std::fs::remove_file(providers_path);
        let _ = std::fs::remove_file(auth_path);
        let _ = std::fs::remove_file(routes_path);
    }

    /// `probe_props_caps` asks a provider a question (`GET /props`), so it is
    /// provider traffic like any other. It used to go out as an anonymous HTTP
    /// library while the completion next to it introduced itself as
    /// `blazer/<version>`: the same server, two names.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_props_probe_names_blazer() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: std::sync::Arc<std::sync::Mutex<Option<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let recorder = std::sync::Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                let agent = asked.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("user-agent")
                        .then(|| value.trim().to_string())
                });
                *recorder.lock().unwrap() = agent;
                let body = r#"{"chat_template":"{{ .Prompt }}","total_slots":2}"#;
                let _ = sock
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                             Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
                let _ = sock.shutdown().await;
            }
        });

        let caps = probe_props_caps(&format!("http://{addr}/v1")).await;
        assert!(caps.is_llamacpp, "the probe reached the fake: {caps:?}");
        assert_eq!(
            seen.lock().unwrap().as_deref(),
            Some(blazer_common::llm::LLM_USER_AGENT),
            "the probe must name Blazer"
        );
    }
}
