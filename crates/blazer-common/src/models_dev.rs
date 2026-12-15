//! models.dev catalog integration: parse the public api.json, map it to
//! `DirectProviderCatalogEntry`, bake a snapshot, and refresh a shared cache.
//!
//! Used by both the runtime refresh and the offline generator (DRY).

use crate::llm::DirectProviderCatalogEntry;
use anyhow::{anyhow, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

// ── models.dev api.json shape (only the fields we use) ────────────────────────

#[derive(Debug, Deserialize)]
struct MdProvider {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    api: Option<String>,
    #[serde(default)]
    npm: Option<String>,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    models: BTreeMap<String, MdModel>,
}

/// Resolve a base_url and wire protocol from the `npm` field when `api` is absent.
/// models.dev omits `api` for providers that don't use an OpenAI-compatible endpoint
/// (Anthropic, Google, etc.) — but the `npm` SDK package reveals the protocol.
fn resolve_from_npm(npm: &str, _id: &str) -> Option<(String, String)> {
    // (base_url, provider_kind)
    // ORDER MATTERS: matching is by prefix, and "@ai-sdk/openai-compatible"
    // starts with "@ai-sdk/openai". Without the guard below, a provider
    // shipping the compatibility shim would be handed OpenAI's own base URL
    // and have its traffic pointed at api.openai.com. No provider in the
    // catalogue is shaped that way today (all of them declare `api`), so this
    // is a guard rather than a live fix — but it is one line and the failure
    // it prevents is sending someone's prompts to the wrong company.
    if npm.starts_with("@ai-sdk/openai-compatible") {
        return None;
    }
    let known: &[(&str, &str, &str)] = &[
        (
            "@ai-sdk/anthropic",
            "https://api.anthropic.com/v1",
            "anthropic",
        ),
        // The official OpenAI SDK speaks the RESPONSES API, not Chat
        // Completions — they are two different packages and this is the one
        // that moved. Mapping it to "openai" (Chat Completions) was wrong for
        // every provider that reaches here through `npm`: harmless against
        // OpenAI itself, which still serves both, and fatal against anyone
        // Responses-only. `@ai-sdk/openai-compatible` is the Chat Completions
        // shim and is handled above.
        ("@ai-sdk/openai", "https://api.openai.com/v1", "responses"),
        (
            "@ai-sdk/google",
            "https://generativelanguage.googleapis.com/v1beta",
            "openai",
        ),
        ("@ai-sdk/groq", "https://api.groq.com/openai/v1", "openai"),
        ("@ai-sdk/mistral", "https://api.mistral.ai/v1", "openai"),
        ("@ai-sdk/xai", "https://api.x.ai/v1", "openai"),
        ("@ai-sdk/cohere", "https://api.cohere.com/v2", "openai"),
        (
            "@ai-sdk/deepinfra",
            "https://api.deepinfra.com/v1/openai",
            "openai",
        ),
        (
            "@ai-sdk/togetherai",
            "https://api.together.xyz/v1",
            "openai",
        ),
        ("@ai-sdk/perplexity", "https://api.perplexity.ai", "openai"),
        ("@ai-sdk/cerebras", "https://api.cerebras.ai/v1", "openai"),
    ];
    for (pkg, url, kind) in known {
        if npm.starts_with(pkg) {
            return Some((url.to_string(), kind.to_string()));
        }
    }
    None
}

#[derive(Debug, Deserialize)]
struct MdModel {
    /// Human label from models.dev ("Kimi K2.7 Code"). Without it the UI can
    /// only show the served id, which for this catalog means `k2p7`.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    modalities: MdModalities,
    #[serde(default)]
    limit: MdLimit,
    #[serde(default)]
    reasoning: bool,
    /// Native tool-calling support flag from models.dev (`tool_call`).
    #[serde(default)]
    tool_call: bool,
    /// Dollars per million tokens. Absent for 436 of the catalogue's 7653
    /// models, and absence has to survive as absence: a model with no `cost`
    /// block is unpriced, which is NOT the same as one priced at zero. Parsing
    /// it into a zeroed struct would turn "we don't know" into "it's free" and
    /// put a `$0.00` on screen, which is the one thing the cost widget must
    /// never do.
    #[serde(default)]
    cost: Option<crate::cost::ModelCost>,
    /// Per-model SDK override. models.dev puts a `provider` block on a MODEL
    /// when that model is not served the way the rest of its provider is —
    /// 301 models across the catalogue carry one. Dropping it is what made
    /// OpenCode Zen half-work: its Muse models are `@ai-sdk/openai`
    /// (Responses) while its Nemotron models are not.
    #[serde(default)]
    provider: Option<MdModelProvider>,
    /// Per-model reasoning ladder. models.dev ships it as a list of option
    /// groups; only the one of `type: "effort"` carries the values Blazer's
    /// effort picker deals in.
    #[serde(default)]
    reasoning_options: Vec<MdReasoningOption>,
}

#[derive(Debug, Default, Deserialize)]
struct MdReasoningOption {
    /// `Option`, not `String`: the catalogue really does ship
    /// `"type": null` on some entries, and a bare `#[serde(default)]` does not
    /// cover an explicit null — it covers an absent key. Getting this wrong
    /// aborts the parse of the WHOLE 4 MB document, which is how a field
    /// nobody reads can take the entire catalogue down.
    #[serde(default, rename = "type")]
    kind: Option<String>,
    /// `Vec<Option<String>>`: the array itself contains nulls. Sarvam-105B
    /// ships `"values":[null,"low","medium","high"]`, and `Vec<String>` makes
    /// that abort the whole 4 MB parse — every provider lost, over one entry
    /// in one field. A null is a rung the catalogue could not name; it is
    /// dropped rather than guessed at, and the picker's own "Auto" already
    /// covers "let the provider decide".
    #[serde(default)]
    values: Vec<Option<String>>,
}

#[derive(Debug, Default, Deserialize)]
struct MdModelProvider {
    #[serde(default)]
    npm: Option<String>,
}

/// The wire format an SDK package implies, for a package named on a MODEL.
///
/// Deliberately separate from `resolve_from_npm`, which answers a different
/// question (where does a whole provider live, when models.dev omits `api`)
/// and whose answers are base URLs. Here the provider's URL is already known;
/// only the request shape is in question.
///
/// `@ai-sdk/openai` means the official OpenAI SDK, which posts to `/responses`
/// — confirmed by capturing OpenCode's own request for
/// `muse-spark-1.3-contributor-free`: `POST /v1/responses`, turns in `input`,
/// `max_output_tokens`. `@ai-sdk/openai-compatible` is the Chat Completions
/// shim. Anything unrecognised yields None, leaving the provider-wide format
/// in charge — an unknown package must not silently change how a request is
/// sent.
fn wire_format_for_model_npm(npm: &str) -> Option<&'static str> {
    // Longest prefix first: "@ai-sdk/openai-compatible" also starts with
    // "@ai-sdk/openai", and matching that first would send every Chat
    // Completions model to /responses.
    if npm.starts_with("@ai-sdk/openai-compatible") {
        return Some("openai");
    }
    if npm.starts_with("@ai-sdk/anthropic") {
        return Some("anthropic");
    }
    if npm.starts_with("@ai-sdk/openai") {
        return Some("responses");
    }
    None
}

#[derive(Debug, Default, Deserialize)]
struct MdModalities {
    #[serde(default)]
    input: Vec<String>,
    /// What the model produces. This is the only honest source for the model
    /// type (image/video/speech): the served id is not evidence.
    #[serde(default)]
    output: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MdLimit {
    #[serde(default)]
    context: Option<u32>,
    /// Max output tokens per completion (`limit.output` in models.dev).
    #[serde(default)]
    output: Option<u32>,
}

/// Parse a models.dev `api.json` string into catalog entries (one per provider).
pub fn map_models_dev(api_json: &str) -> Result<Vec<DirectProviderCatalogEntry>> {
    let providers: BTreeMap<String, MdProvider> =
        serde_json::from_str(api_json).map_err(|e| anyhow!("bad models.dev json: {}", e))?;

    let mut out = Vec::new();
    for (key, p) in providers {
        let id = p.id.clone().unwrap_or(key);

        // Resolve base_url and provider kind: prefer `api` field, fall back to `npm` mapping.
        let (base_url, provider_kind) = if let Some(api) = &p.api {
            if !api.trim().is_empty() {
                (api.clone(), "openai_compat".to_string())
            } else if let Some(npm) = &p.npm {
                match resolve_from_npm(npm, &id) {
                    Some((url, kind)) => (url, kind),
                    None => continue,
                }
            } else {
                continue;
            }
        } else if let Some(npm) = &p.npm {
            match resolve_from_npm(npm, &id) {
                Some((url, kind)) => (url, kind),
                None => continue,
            }
        } else {
            continue;
        };

        let mut models: Vec<String> = Vec::new();
        let mut model_context_sizes = BTreeMap::new();
        let mut model_output_tokens = BTreeMap::new();
        let mut model_api_formats = BTreeMap::new();
        let mut model_effort_values = BTreeMap::new();
        let mut model_vision_support = BTreeMap::new();
        let mut model_input_modalities = BTreeMap::new();
        let mut model_output_modalities = BTreeMap::new();
        let mut model_reasoning_support = BTreeMap::new();
        let mut model_tool_call = BTreeMap::new();
        let mut model_names = BTreeMap::new();
        let mut model_costs = BTreeMap::new();
        for (mid, m) in &p.models {
            models.push(mid.clone());
            // Only insert when the catalogue actually published a price. A model
            // missing from this map is unpriced and renders nothing.
            if let Some(cost) = m.cost {
                model_costs.insert(mid.clone(), cost);
            }
            if let Some(name) = m.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                model_names.insert(mid.clone(), name.to_string());
            }
            if let Some(ctx) = m.limit.context {
                model_context_sizes.insert(mid.clone(), ctx);
            }
            if let Some(out) = m.limit.output {
                model_output_tokens.insert(mid.clone(), out);
            }
            let vision = m.modalities.input.iter().any(|i| i == "image");
            model_vision_support.insert(mid.clone(), vision);
            if !m.modalities.input.is_empty() {
                model_input_modalities.insert(mid.clone(), m.modalities.input.clone());
            }
            if !m.modalities.output.is_empty() {
                model_output_modalities.insert(mid.clone(), m.modalities.output.clone());
            }
            model_reasoning_support.insert(mid.clone(), m.reasoning);
            model_tool_call.insert(mid.clone(), m.tool_call);
            if let Some(values) = m
                .reasoning_options
                .iter()
                .find(|option| option.kind.as_deref() == Some("effort"))
                .map(|option| {
                    option
                        .values
                        .iter()
                        .filter_map(|value| value.clone())
                        .collect::<Vec<_>>()
                })
                .filter(|values| !values.is_empty())
            {
                model_effort_values.insert(mid.clone(), values);
            }
            if let Some(format) = m
                .provider
                .as_ref()
                .and_then(|provider| provider.npm.as_deref())
                .and_then(wire_format_for_model_npm)
            {
                model_api_formats.insert(mid.clone(), format.to_string());
            }
        }
        models.sort();

        let default_model = models.first().cloned();
        let context_size = default_model
            .as_ref()
            .and_then(|m| model_context_sizes.get(m).copied());

        out.push(DirectProviderCatalogEntry {
            id,
            label: p.name,
            base_url,
            default_model,
            models,
            enabled: None,
            removed_models: Vec::new(),
            manual_models: Vec::new(),
            api_key_env: p.env.first().cloned(),
            api_key: None,
            provider: Some(provider_kind),
            source: Some("cloud".to_string()),
            first_byte_timeout_secs: None,
            silence_timeout_secs: None,
            context_size,
            model_names,
            model_context_sizes,
            model_output_tokens,
            model_api_formats,
            model_effort_values,
            temperature: None,
            max_tokens: None,
            top_p: None,
            stop_sequences: Vec::new(),
            model_temperatures: BTreeMap::new(),
            model_top_p: BTreeMap::new(),
            model_sampling: BTreeMap::new(),
            model_variants: BTreeMap::new(),
            model_stop_sequences: BTreeMap::new(),
            model_reasoning_efforts: BTreeMap::new(),
            vision_supported: None,
            model_vision_support,
            input_modalities: None,
            model_input_modalities,
            model_output_modalities,
            model_overrides: BTreeMap::new(),
            model_reasoning_support,
            model_tool_modes: BTreeMap::new(),
            model_tool_call,
            model_costs,
            max_request_image_bytes: None,
            agent_slots: Vec::new(),
            aux_slot: None,
            slot_cache_to_disk: None,
            slot_cache_max_gb: None,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    // The refresh writes the entries it built, so the filter runs here too: the
    // cache must not offer what the baked snapshot has learned to hide.
    for entry in &mut out {
        drop_opencode_free_tier(entry);
    }
    Ok(out)
}

use crate::llm::parse_provider_catalog_bytes;

/// How many times the baked snapshot has been parsed in this process.
///
/// The file is ~4 MB of JSON, and it used to be parsed on every catalogue
/// query: the TUI asks for a model's data several times per frame, and every
/// one of those paid the whole parse. Keep it at one; a test asserts it, the
/// same way `llm::http_clients_built` catches a client built per request.
pub fn baked_snapshot_parses() -> usize {
    SNAPSHOT_PARSES.load(std::sync::atomic::Ordering::Relaxed)
}

static SNAPSHOT_PARSES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The models.dev snapshot baked into the binary at build time (generated by
/// `examples/gen_models_catalog.rs`, refreshed by CI). Always available offline.
///
/// Parsed once for the whole process and lent from there: the file is ~4 MB of
/// JSON, and every catalogue query used to parse it again — the TUI asks for a
/// model's window, its price and its owner several times per frame.
pub fn baked_snapshot() -> &'static [DirectProviderCatalogEntry] {
    static SNAPSHOT: std::sync::OnceLock<Vec<DirectProviderCatalogEntry>> = std::sync::OnceLock::new();
    SNAPSHOT
        .get_or_init(|| {
            SNAPSHOT_PARSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            const JSON: &str = include_str!("../data/models_dev_catalog.json");
            let mut entries = parse_provider_catalog_bytes(JSON);
            apply_baked_tool_mode_overrides(&mut entries);
            for entry in &mut entries {
                drop_opencode_free_tier(entry);
            }
            entries
        })
        .as_slice()
}

/// The catalogue ids whose free tier only their own client may call.
///
/// `opencode` and `opencode-go` serve their free models — the `…-free` ones and
/// the couple the provider names without the suffix — to OpenCode alone; any
/// other client gets a 403. Another provider's `:free` models (OpenRouter's,
/// kenari's) really are served to whoever asks, so the filter below is about
/// these ids and never about the word in a model name.
const OPENCODE_PROVIDER_IDS: &[&str] = &["opencode", "opencode-go"];

/// Drop a provider's free tier from its catalogue entry.
///
/// The tier is read from the price, the way the rest of this tree decides the
/// same question (`ModelCost::is_free`): a model of those two providers the
/// catalogue prices at zero is a free one, and offering it offers a call that
/// answers 403. In today's snapshot that is the 44 `…-free` models plus
/// `big-pickle` and `grok-code`, whose names say nothing. An unpriced model is
/// unknown, not free, and stays: absence is not a zero in this file.
///
/// Every picker in every surface reads this list, so the entry arrives without
/// them — data and default model included, because a default that names a
/// dropped model names nothing.
fn drop_opencode_free_tier(entry: &mut DirectProviderCatalogEntry) {
    if !OPENCODE_PROVIDER_IDS.contains(&entry.id.as_str()) {
        return;
    }
    let free: std::collections::BTreeSet<String> = entry
        .models
        .iter()
        .filter(|model| {
            entry
                .model_costs
                .get(*model)
                .is_some_and(crate::cost::ModelCost::is_free)
        })
        .cloned()
        .collect();
    if free.is_empty() {
        return;
    }
    entry.models.retain(|model| !free.contains(model));
    entry.model_names.retain(|model, _| !free.contains(model));
    entry.model_costs.retain(|model, _| !free.contains(model));
    entry.model_context_sizes.retain(|model, _| !free.contains(model));
    entry.model_output_tokens.retain(|model, _| !free.contains(model));
    entry.model_api_formats.retain(|model, _| !free.contains(model));
    entry.model_effort_values.retain(|model, _| !free.contains(model));
    entry.model_vision_support.retain(|model, _| !free.contains(model));
    entry.model_input_modalities.retain(|model, _| !free.contains(model));
    entry.model_output_modalities.retain(|model, _| !free.contains(model));
    entry.model_reasoning_support.retain(|model, _| !free.contains(model));
    entry.model_tool_call.retain(|model, _| !free.contains(model));
    if entry
        .default_model
        .as_ref()
        .is_some_and(|model| free.contains(model))
    {
        entry.default_model = entry.models.first().cloned();
        entry.context_size = entry
            .default_model
            .as_ref()
            .and_then(|model| entry.model_context_sizes.get(model).copied());
    }
}

/// Per-model tool-mode overrides applied on top of any models.dev data (baked
/// snapshot or refreshed cache): model ids smoke-tested against the native
/// tool-calling API. Everything else stays on the text protocol. `or_insert`
/// keeps any mode the user already set for that model.
fn apply_baked_tool_mode_overrides(entries: &mut [DirectProviderCatalogEntry]) {
    for entry in entries.iter_mut() {
        if is_kimi_for_coding_id(&entry.id) {
            entry
                .model_tool_modes
                .entry("k3".to_string())
                .or_insert(crate::llm::ToolMode::Native);
        }
    }
}

/// The 2026-09-21 catalog refresh renamed `kimi-for-coding` to
/// `kimi-code-plan-global` (kimi.ai) and `kimi-code-plan-cn` (kimi.com); both
/// serve the same models (k3, k3-256k, kimi-for-coding, …) with the same
/// windows. A user who saved the old id — `provider = "kimi-for-coding"` in
/// client.toml, an entry in providers.json — must keep resolving to the same
/// endpoint, so lookups go through this alias. The old id pointed at
/// api.kimi.com, which is the `-cn` entry now.
pub fn normalize_provider_id(id: &str) -> &str {
    match id.trim() {
        "kimi-for-coding" => "kimi-code-plan-cn",
        other => other,
    }
}

fn is_kimi_for_coding_id(id: &str) -> bool {
    matches!(
        id,
        "kimi-for-coding" | "kimi-code-plan-global" | "kimi-code-plan-cn"
    )
}

use std::path::PathBuf;

/// Default refresh interval: 24h.
pub const REFRESH_TTL_SECS: u64 = 24 * 60 * 60;
const MODELS_DEV_URL: &str = "https://models.dev/api.json";

pub(crate) fn cache_path() -> Option<PathBuf> {
    Some(crate::machine_guard::blazer_dir().join("models.json"))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// True when a cache written at `written_at` is older than `ttl` (or has no stamp).
pub fn cache_is_stale(written_at: u64, now: u64, ttl: u64) -> bool {
    written_at == 0 || now.saturating_sub(written_at) >= ttl
}

/// True when the cache was written by a parser that knew less than this one.
///
/// Age is not the only way a cache goes wrong. One written minutes ago by the
/// previous build is missing whatever the current build learned to read, and
/// since the cache wins over the baked snapshot, it actively hides the better
/// data for a full TTL.
pub fn cache_schema_is_outdated(schema_version: u32) -> bool {
    schema_version < CACHE_SCHEMA_VERSION
}

/// Bumped whenever the parser learns to extract a field it did not before.
///
/// Without this, a cache stays "fresh" for 24h after being written by an older
/// build — and because the cache is preferred over the baked snapshot, a
/// perfectly good snapshot gets shadowed by a file that is merely recent. It
/// bit twice on 2026-09-11: first `model_api_formats`, then
/// `model_effort_values`, each time presenting as "the fix did not work" when
/// the fix was fine and the cache was simply written by yesterday's parser.
///
/// 1 = pre-versioning (absent field), 2 = per-model wire format + effort ladder,
/// 3 = per-model output modalities (model kind).
const CACHE_SCHEMA_VERSION: u32 = 3;

/// The refreshed cache contents (entries + the unix timestamp we wrote it).
#[derive(serde::Serialize, serde::Deserialize)]
struct CacheFile {
    fetched_at: u64,
    /// Absent in every cache written before versioning existed, which `default`
    /// turns into 0 — correctly older than any real version, so those refresh.
    #[serde(default)]
    schema_version: u32,
    providers: Vec<DirectProviderCatalogEntry>,
}

/// Load the cached models.dev entries (empty if absent/unreadable).
pub fn cached_entries() -> Vec<DirectProviderCatalogEntry> {
    let Some(path) = cache_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    // A cache from an older parser is treated as absent, not as truth: it
    // would otherwise shadow the baked snapshot — which DOES carry the newer
    // fields — until the next refresh landed.
    let mut entries = serde_json::from_str::<CacheFile>(&text)
        .ok()
        .filter(|cache| !cache_schema_is_outdated(cache.schema_version))
        .map(|cache| cache.providers)
        .unwrap_or_default();
    apply_baked_tool_mode_overrides(&mut entries);
    for entry in &mut entries {
        drop_opencode_free_tier(entry);
    }
    entries
}

fn cached_schema_version() -> u32 {
    let Some(path) = cache_path() else { return 0 };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return 0;
    };
    serde_json::from_str::<CacheFile>(&text)
        .map(|cache| cache.schema_version)
        .unwrap_or(0)
}

fn cached_fetched_at() -> u64 {
    let Some(path) = cache_path() else { return 0 };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return 0;
    };
    serde_json::from_str::<CacheFile>(&text)
        .map(|c| c.fetched_at)
        .unwrap_or(0)
}

/// The enriched context window (tokens) for `model`, from the direct-provider
/// catalog (`model_context_sizes`, from models.dev). Searches the shared cache and
/// the baked snapshot — pure common data, so EVERY surface (server, and TUI /
/// FenixPad in direct mode) resolves windows the same way, no server required.
/// Falls back to a suffix-insensitive match ("vendor/m" ~ "m"). `None` when no
/// per-model size is known; callers then use a coarser source (e.g. the parent's
/// window for a subagent).
pub fn context_window_for_model(model: &str) -> Option<u32> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    let suffix = |s: &str| s.rsplit_once('/').map(|(_, x)| x).unwrap_or(s).to_string();
    let q = suffix(model);
    entries_shared()
        .iter()
        .find_map(|entry| {
            entry.model_context_sizes.get(model).copied().or_else(|| {
                entry
                    .model_context_sizes
                    .iter()
                    .find_map(|(known, size)| (suffix(known) == q).then_some(*size))
            })
        })
        .filter(|&w| w > 0)
}

/// Whether a provider's single declared window is a real ceiling for every
/// model it serves.
///
/// A cloud vendor re-serves models with wildly different windows, so one
/// number for all of them can only be a default, and models.dev publishes the
/// per-model answer. An endpoint the person runs is the opposite: its `-c` is
/// the truth (450k on a llama.cpp) and no catalogue knows it, so that figure
/// wins over whatever models.dev says the weights could hold.
pub fn provider_window_is_ceiling(source: &str) -> bool {
    !source.trim().eq_ignore_ascii_case("cloud")
}

/// What a surface already knows about one provider's window, before the
/// catalogue is asked: the person's per-model figures and the flat one.
#[derive(Debug, Clone, Copy)]
pub struct DeclaredContextWindow<'a> {
    /// `model_context_sizes` as this surface holds it: the person's own
    /// per-model values, plus whatever the catalogue was gap-filled into them.
    pub per_model: &'a BTreeMap<String, u32>,
    /// The provider-wide window as configured (`llama.cpp`'s `-c`).
    pub provider_window: Option<u32>,
    /// Whether `provider_window` is a real ceiling — see
    /// [`provider_window_is_ceiling`].
    pub provider_window_is_ceiling: bool,
}

/// The window of one `(provider, model)`, through the ONE chain every surface
/// uses: the server when it builds a turn's agent, the TUI's bar, the web.
///
/// They used to disagree, and it was not cosmetic: the server took
/// `context_size_for_active_model` (per-model map, else the flat figure) while
/// the bar consulted models.dev, so a session on `muse-ember-1.1:free` painted
/// «98.3k/1.0M» and compacted at 90% of 262k — «Sesión compactada 239.0k → 4.7k»
/// (live, 15-12). An agent that compacts at a quarter of the real window throws
/// away context nobody asked it to.
///
/// Order, and every step says who it speaks for:
///   1. the per-model figure the person (or their gap-filled config) declares;
///   2. the provider's own window, when that figure is a real ceiling (a local
///      endpoint's `-c`) rather than a cloud default;
///   3. models.dev for this `(provider, model)` — its own listing, then the lab
///      that publishes the model;
///   4. the flat figure, as the last word when nobody describes the model;
///   5. and, only when the surface has no flat figure of its own (direct mode),
///      the catalogue's own figure for the provider.
pub fn resolve_context_window(
    provider_id: &str,
    base_url: &str,
    model: &str,
    declared: DeclaredContextWindow<'_>,
    catalog: &IndexedCatalog,
) -> Option<usize> {
    // 1. Declared for this model.
    if let Some((_, size)) = model_entry(declared.per_model, model.trim()) {
        if *size > 0 {
            return Some(*size as usize);
        }
    }
    // 2. The provider's own ceiling — a local llama.cpp, not a cloud vendor.
    if declared.provider_window_is_ceiling {
        if let Some(size) = declared.provider_window.filter(|value| *value > 0) {
            return Some(size as usize);
        }
    }
    // 3. What the catalogue knows about this model — its own listing, or the
    //    lab that publishes the weights. Not the provider's flat catalogue
    //    figure: that one speaks for a model only when the surface has no flat
    //    figure of its own (step 4).
    if let Some(size) = catalog_model_window(provider_id, base_url, model, catalog) {
        return Some(size);
    }
    // 4. The flat figure, whatever it was.
    if let Some(size) = declared.provider_window.filter(|value| *value > 0) {
        return Some(size as usize);
    }
    // 5. Nothing declared one: the catalogue's own figure for the provider is
    //    the last number there is (kimi-for-coding serves ids models.dev has
    //    not caught up with, and its entry still declares a window).
    catalog_entry(provider_id, base_url, catalog)
        .and_then(|entry| entry.context_size)
        .filter(|value| *value > 0)
        .map(|value| value as usize)
}

/// The catalogue's window for `(provider, model)`: the provider's own
/// per-model size, then (for a model it does not list, or lists without a
/// size) the size its origin lab publishes.
///
/// The origin step is what a provider outside models.dev needs for every
/// model, not only the ones in its list: PrimaLabs added by hand listed only
/// MiMo, so picking `primalabs-ai/DeepSeek-V4-Flash-0731` afterwards fell to
/// the 8k floor (2026-10-02) although DeepSeek publishes 1M for it.
///
/// `None` is "the catalogue does not describe this model", never a guess: the
/// provider's own flat window is the caller's business (see
/// [`resolve_context_window`]).
pub fn catalog_model_window(
    provider_id: &str,
    base_url: &str,
    model: &str,
    catalog: &IndexedCatalog,
) -> Option<usize> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    let entry = catalog_entry(provider_id, base_url, catalog)?;
    catalog_entry_window(entry, model, catalog)
}

/// [`catalog_model_window`] with the provider's flat catalogue figure as the
/// last word — for a surface that has no flat figure of its own to offer
/// (direct mode: a `[connection]` declares per-model windows and nothing else).
pub fn catalog_context_window(
    provider_id: &str,
    base_url: &str,
    model: &str,
    catalog: &IndexedCatalog,
) -> Option<usize> {
    catalog_model_window(provider_id, base_url, model, catalog).or_else(|| {
        catalog_entry(provider_id, base_url, catalog)
            .and_then(|entry| entry.context_size)
            .filter(|value| *value > 0)
            .map(|value| value as usize)
    })
}

/// models.dev's entry for a configured provider, with the alias the catalogue
/// renamed applied first (`kimi-for-coding` → `kimi-code-plan-cn`).
fn catalog_entry<'a>(
    provider_id: &str,
    base_url: &str,
    catalog: &'a IndexedCatalog,
) -> Option<&'a DirectProviderCatalogEntry> {
    catalog_entry_for_provider(normalize_provider_id(provider_id), base_url, catalog.entries())
}

fn catalog_entry_window(
    entry: &DirectProviderCatalogEntry,
    model: &str,
    catalog: &IndexedCatalog,
) -> Option<usize> {
    if let Some(size) = model_entry(&entry.model_context_sizes, model)
        .map(|(_, size)| *size)
        .filter(|value| *value > 0)
    {
        return Some(size as usize);
    }
    // Not in the provider's own table: where does this model come from?
    // `find_origin` strips the org prefix and known suffixes (-rl, dates) and
    // prefers the lab that publishes the bare id. The provider itself is
    // excluded, or its own listing would match.
    let entries = catalog.entries();
    let origin = catalog
        .index()
        .find_origin(model, entries, Some(&entry.id))?;
    entries
        .iter()
        .find(|other| other.id == origin.provider_id)
        .and_then(|other| other.model_context_sizes.get(&origin.model_key))
        .copied()
        .filter(|value| *value > 0)
        .map(|value| value as usize)
}

/// Fetch models.dev, map it, and write the shared cache. Best-effort; returns the
/// number of providers written. Safe to call from any surface — the shared file +
/// TTL gate (`refresh_cache_if_stale`) keeps it to one fetch across TUI/FenixPad/server.
pub async fn refresh_cache() -> Result<usize> {
    // models.dev returns 403 to requests without a browser-like User-Agent (seen
    // from a datacenter IP). Without this header the fetch fails,
    // the error is swallowed by callers' `let _ =`, and the cache silently keeps a
    // stale/empty catalog — which is why mimo-v2.5 fell back to the flat 16384
    // context while baked-snapshot models still worked.
    let body = reqwest::Client::new()
        .get(MODELS_DEV_URL)
        .header(
            reqwest::header::USER_AGENT,
            concat!(
                "blazer/",
                env!("CARGO_PKG_VERSION"),
                " (+https://models.dev)"
            ),
        )
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let providers = map_models_dev(&body)?;
    let count = providers.len();
    if let Some(path) = cache_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = CacheFile {
            fetched_at: now_secs(),
            schema_version: CACHE_SCHEMA_VERSION,
            providers,
        };
        std::fs::write(&path, serde_json::to_vec_pretty(&file)?)?;
    }
    Ok(count)
}

/// Refresh only if the cache is missing or older than `REFRESH_TTL_SECS`.
pub async fn refresh_cache_if_stale() -> Result<()> {
    if cache_is_stale(cached_fetched_at(), now_secs(), REFRESH_TTL_SECS)
        || cache_schema_is_outdated(cached_schema_version())
    {
        let _ = refresh_cache().await;
    }
    Ok(())
}

// ── Cross-provider model origin resolution ─────────────────────────────────
//
// A provider models.dev has never heard of (PrimaLabs, id `primalabs`, not in
// the catalogue at all) can still serve models models.dev DOES know, just
// under a different served id and vendor prefix
// (`primalabs-ai/MiMo-V2.6-Pro-RL` is the same weights as xiaomi's
// `mimo-v2.6-pro`). `find_model_origin` finds that other entry so its
// per-model data (context window, modalities, reasoning, tool-calling — never
// price) can gap-fill the uncatalogued provider instead of leaving it with
// nothing.

/// One served model, tracked back to the models.dev entry that actually
/// carries data for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOrigin {
    pub provider_id: String,
    pub model_key: String,
}

impl ModelOrigin {
    /// "xiaomi/mimo-v2.6-pro" — what a UI would show as where the numbers
    /// displayed for an uncatalogued provider's model actually came from.
    pub fn source_label(&self) -> String {
        format!("{}/{}", self.provider_id, self.model_key)
    }
}

/// Drop an org/vendor prefix ("primalabs-ai/mimo..." → "mimo...") and
/// lowercase, so a re-selling provider's served id compares against
/// models.dev's own (already bare) spelling.
fn normalize_model_id(model_id: &str) -> String {
    bare_model_id(model_id).to_ascii_lowercase()
}

/// `normalize_model_id` without the lowercase copy: the prefix-free slice.
fn bare_model_id(model_id: &str) -> &str {
    let trimmed = model_id.trim();
    trimmed.rsplit_once('/').map(|(_, m)| m).unwrap_or(trimmed)
}

/// `normalize_model_id(model_id).starts_with(stem)` for a lowercase `stem`,
/// without allocating.
fn normalized_starts_with(model_id: &str, stem: &str) -> bool {
    bare_model_id(model_id)
        .get(..stem.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(stem))
}

/// One pass of suffix stripping: a re-selling provider's id often carries a
/// checkpoint tag models.dev's canonical id does not (`-rl`, a release date,
/// `-instruct`). Removes at most ONE known suffix — stacking guesses on top
/// of a guess is how a match goes from absent to silently wrong, and the
/// brief is explicit that nothing else gets stripped.
fn strip_known_suffix(id: &str) -> Option<String> {
    for suffix in ["-rl", "-instruct"] {
        if let Some(stripped) = id.strip_suffix(suffix) {
            if !stripped.is_empty() {
                return Some(stripped.to_string());
            }
        }
    }
    // Trailing date tag: "-0731" (MMDD) or "-20250731" (YYYYMMDD).
    if let Some((head, tail)) = id.rsplit_once('-') {
        if !head.is_empty()
            && (tail.len() == 4 || tail.len() == 8)
            && tail.chars().all(|c| c.is_ascii_digit())
        {
            return Some(head.to_string());
        }
    }
    None
}

/// The leading alphabetic family token of a normalized model id ("mimo" out
/// of "mimo-v2.6-pro", "deepseek" out of "deepseek-v4-flash"): everything
/// before the first digit, trimmed of a trailing separator. Used only to
/// break ties between several catalogue entries that list the exact same
/// model — never to decide whether two ids ARE the same model, so a wrong
/// guess here costs determinism, not correctness.
fn family_stem(normalized_model: &str) -> String {
    let stem: String = normalized_model
        .chars()
        .take_while(|c| !c.is_ascii_digit())
        .collect();
    let stem = stem.trim_end_matches(['-', '.']);
    if stem.is_empty() {
        normalized_model.to_string()
    } else {
        stem.to_string()
    }
}

/// Fraction of `entry`'s own model list that shares `stem`'s family — the
/// generic stand-in for "is this the model's first-party lab". A first-party
/// catalogue entry (xiaomi for MiMo) is mostly or entirely that one family; a
/// marketplace/aggregator entry that happens to re-list one of its models
/// sits among hundreds of unrelated ones, so its share is small.
fn family_share(entry: &DirectProviderCatalogEntry, stem: &str) -> f64 {
    if entry.models.is_empty() {
        return 0.0;
    }
    let hits = entry
        .models
        .iter()
        .filter(|m| normalized_starts_with(m, stem))
        .count();
    hits as f64 / entry.models.len() as f64
}

/// Catalogue ids of the labs that train and publish models themselves. When
/// several entries list the same model, the lab's own numbers beat any
/// reseller's: resellers cut context windows, re-label checkpoints and
/// publish whatever their own wrapper allows. Deliberately short and about
/// manufacturers only — never about the provider being served.
const MODEL_MAKERS: &[&str] = &[
    "xiaomi",
    "deepseek",
    "zai",
    "zhipuai",
    "moonshotai",
    "alibaba",
    "minimax",
    "nvidia",
    "mistral",
    "anthropic",
    "openai",
    "google",
    "meta",
    "cohere",
    "xai",
    "stepfun",
    "inception",
];

/// Every model of a catalogue hashed by its normalized id, so an origin lookup
/// costs one map probe instead of a walk over the whole catalogue.
///
/// Built once per catalogue, because the walk it replaces ran per model, per
/// provider, several times per refresh: the baked snapshot alone is 223 entries
/// and 7667 models, and the refreshed cache on top of it another 314 and 8878
/// (measured 2026-11-28).
///
/// Holds `(entry index, model id)` rather than references, so the index can be
/// kept beside the catalogue it describes and outlive a single lookup. A caller
/// must pass the same catalogue the index was built from; [`catalogs`] below is
/// the way to guarantee that.
#[derive(Debug, Default)]
pub struct CatalogIndex {
    by_id: std::collections::HashMap<String, Vec<(usize, String)>>,
}

/// A catalogue and its index, kept together so the two can never disagree.
///
/// This is what [`crate::cost::models_dev_catalog`] memoizes: the entries are an
/// `Arc`, so holding the index does not duplicate six megabytes of parsed JSON,
/// and the `usize` inside each hit is always a valid position in `entries`.
pub struct IndexedCatalog {
    entries: std::sync::Arc<Vec<DirectProviderCatalogEntry>>,
    index: CatalogIndex,
}

impl IndexedCatalog {
    pub fn new(entries: std::sync::Arc<Vec<DirectProviderCatalogEntry>>) -> Self {
        let index = CatalogIndex::build(&entries);
        Self { entries, index }
    }

    pub fn entries(&self) -> &[DirectProviderCatalogEntry] {
        &self.entries
    }

    pub fn index(&self) -> &CatalogIndex {
        &self.index
    }

    pub fn shared_entries(&self) -> std::sync::Arc<Vec<DirectProviderCatalogEntry>> {
        self.entries.clone()
    }

    pub fn find_origin(&self, model_id: &str) -> Option<ModelOrigin> {
        self.index.find_origin(model_id, &self.entries, None)
    }

    pub fn origin_metadata(&self, model_id: &str) -> Option<OriginModelMetadata> {
        self.index.origin_metadata(model_id, &self.entries, None)
    }
}

impl CatalogIndex {
    pub fn build(catalog: &[DirectProviderCatalogEntry]) -> Self {
        let mut by_id: std::collections::HashMap<String, Vec<(usize, String)>> =
            std::collections::HashMap::new();
        for (position, entry) in catalog.iter().enumerate() {
            for model in &entry.models {
                by_id
                    .entry(normalize_model_id(model))
                    .or_default()
                    .push((position, model.clone()));
            }
        }
        Self { by_id }
    }

    /// Every `(entry, model)` whose listing normalizes to `needle`, in
    /// catalogue order — the same set and the same order the full walk
    /// produced, which is what keeps the tie-breaking deterministic.
    ///
    /// `exclude` drops one provider id from the candidates. Callers use it to
    /// keep an entry from matching itself; doing it here, per lookup, spares
    /// them cloning the catalogue minus that entry.
    fn matches<'a>(
        &'a self,
        needle: &str,
        catalog: &'a [DirectProviderCatalogEntry],
        exclude: Option<&str>,
    ) -> Vec<(&'a DirectProviderCatalogEntry, &'a String)> {
        self.by_id
            .get(needle)
            .map(|hits| {
                hits.iter()
                    .filter(|(position, _)| exclude.is_none_or(|id| catalog[*position].id != id))
                    .map(|(position, model)| (&catalog[*position], model))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// [`find_model_origin`], with the index already built.
    pub fn find_origin(
        &self,
        model_id: &str,
        catalog: &[DirectProviderCatalogEntry],
        exclude: Option<&str>,
    ) -> Option<ModelOrigin> {
        let query = normalize_model_id(model_id);
        if query.is_empty() {
            return None;
        }

        let mut candidates = self.matches(&query, catalog, exclude);
        let mut matched_query = query;
        let has_maker = |c: &[(&DirectProviderCatalogEntry, &String)]| {
            c.iter().any(|(e, _)| MODEL_MAKERS.contains(&e.id.as_str()))
        };
        // No exact listing, or only resellers' listings: one suffix-stripped pass
        // (`-rl`, a date). The lab's own base model beats a reseller's exact copy
        // of a checkpoint (vultr's `mimo-v2.6-pro-rl` against xiaomi's
        // `mimo-v2.6-pro`), but a stripped match never displaces an exact one
        // from a lab.
        if candidates.is_empty() || !has_maker(&candidates) {
            if let Some(stripped) = strip_known_suffix(&matched_query) {
                let alt = self.matches(&stripped, catalog, exclude);
                if !alt.is_empty() && (candidates.is_empty() || has_maker(&alt)) {
                    candidates = alt;
                    matched_query = stripped;
                }
            }
        }
        if candidates.is_empty() {
            return None;
        }

        let stem = family_stem(&matched_query);
        // `family_share` walks the entry's whole model list. Computed inside the
        // comparator it ran O(n log n) times per lookup: a model that dozens of
        // providers re-list (DeepSeek) took minutes per refresh in a debug build
        // (27-11). Once per candidate, same order.
        let mut ranked: Vec<_> = candidates
            .into_iter()
            .map(|(entry, model)| (family_share(entry, &stem), entry, model))
            .collect();
        ranked.sort_by(|(share_a, entry_a, model_a), (share_b, entry_b, model_b)| {
            let bare_a = !model_a.contains('/');
            let bare_b = !model_b.contains('/');
            let maker_a = MODEL_MAKERS.contains(&entry_a.id.as_str());
            let maker_b = MODEL_MAKERS.contains(&entry_b.id.as_str());
            maker_b
                .cmp(&maker_a) // the model's own lab (true) sorts first
                .then(bare_b.cmp(&bare_a)) // bare (true) before prefixed (false)
                .then_with(|| {
                    share_b
                        .partial_cmp(share_a)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| entry_a.id.cmp(&entry_b.id))
        });

        let (_, entry, model) = ranked.into_iter().next()?;
        Some(ModelOrigin {
            provider_id: entry.id.clone(),
            model_key: model.clone(),
        })
    }

    /// [`origin_model_metadata`], with the index already built.
    pub fn origin_metadata(
        &self,
        model_id: &str,
        catalog: &[DirectProviderCatalogEntry],
        exclude: Option<&str>,
    ) -> Option<OriginModelMetadata> {
        let origin = self.find_origin(model_id, catalog, exclude)?;
        let entry = catalog.iter().find(|e| e.id == origin.provider_id)?;
        Some(metadata_at(entry, origin))
    }
}

/// Find which catalogue entry actually carries per-model data for
/// `model_id`, the served id of a model some OTHER (uncatalogued or
/// partially catalogued) provider re-serves.
///
/// Matching: normalize (drop an org prefix, lowercase), try an exact match
/// against every candidate's model list first; only if that finds nothing,
/// retry with one known suffix stripped (`-rl`, a trailing date,
/// `-instruct`) — nothing else, and only one stripped pass. When several
/// entries carry the same (stripped-or-not) id: a bare id in the candidate's
/// own listing (no `vendor/` prefix) beats a prefixed one, then the entry
/// whose own models are mostly that family wins (`family_share`), then the
/// provider id breaks the tie alphabetically — so the same catalogue always
/// resolves to the same answer.
///
/// Builds the catalogue index on every call. Callers that resolve more than one
/// model — everything on a refresh path does — should hold an
/// [`IndexedCatalog`] from [`crate::cost::models_dev_catalog`] and call
/// [`CatalogIndex::find_origin`] instead.
pub fn find_model_origin(
    model_id: &str,
    catalog: &[DirectProviderCatalogEntry],
) -> Option<ModelOrigin> {
    CatalogIndex::build(catalog).find_origin(model_id, catalog, None)
}

/// `find_model_origin` plus the actual per-model values at that origin. Builds
/// the index per call; see [`find_model_origin`] for the indexed alternative.
pub fn origin_model_metadata(
    model_id: &str,
    catalog: &[DirectProviderCatalogEntry],
) -> Option<OriginModelMetadata> {
    CatalogIndex::build(catalog).origin_metadata(model_id, catalog, None)
}

/// Per-model metadata pulled from a model's origin catalogue entry (see
/// `find_model_origin`), for filling in a provider models.dev only partially
/// describes or does not describe at all. Price is deliberately absent: a
/// re-selling provider can charge whatever it wants for weights it did not
/// train, so a price copied from the origin would be a guess presented as
/// fact.
#[derive(Debug, Clone)]
pub struct OriginModelMetadata {
    pub origin: ModelOrigin,
    pub context_size: Option<u32>,
    pub output_tokens: Option<u32>,
    pub input_modalities: Option<Vec<String>>,
    pub output_modalities: Option<Vec<String>>,
    pub vision_support: Option<bool>,
    pub reasoning_support: Option<bool>,
    pub effort_values: Option<Vec<String>>,
    pub tool_call: Option<bool>,
}

/// models.dev's entry for a configured provider: exact id first, then matching
/// endpoint (same criterion the server has always used for enrichment). Pure,
/// so every surface resolves a provider the same way.
pub fn catalog_entry_for_provider<'a>(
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

/// Look a model up in a per-model map, exact first and then by the id's bare
/// suffix (`provider/model` ~ `model`), mirroring `LlmConfig`'s lookup. Returns
/// the stored key too, because an inherited value must name the key the
/// catalogue actually used.
fn model_entry<'a, T>(
    map: &'a BTreeMap<String, T>,
    model: &str,
) -> Option<(&'a String, &'a T)> {
    if let Some((key, value)) = map.get_key_value(model) {
        return Some((key, value));
    }
    map.iter().find(|(known, _)| {
        known
            .rsplit_once('/')
            .map(|(_, suffix)| suffix == model)
            .or_else(|| {
                model
                    .rsplit_once('/')
                    .map(|(_, suffix)| suffix == known.as_str())
            })
            .unwrap_or(false)
    })
}

/// What an entry states about a model it publishes modalities for:
/// image/video/speech when one of its outputs is named, **transcription** when
/// the only thing it takes is audio and the only thing it produces is text,
/// and **chat** otherwise — text is what a chat model produces, so `["text"]`
/// is an answer, not a gap. Only an absent list is silence, and that is a
/// `None` from `model_entry`, not from here.
///
/// The difference decides who classifies a model: a catalogue that answered
/// «text» keeps it, and a provider's own `/models` is only read when nobody
/// said anything (OpenRouter re-serves models models.dev has never seen).
fn stated_kind(inputs: Option<&[String]>, outputs: &[String]) -> crate::llm::ModelKind {
    crate::llm::ModelKind::from_declared_modalities(inputs, Some(outputs))
        .unwrap_or(crate::llm::ModelKind::Chat)
}

fn source_label(entry: &DirectProviderCatalogEntry, key: &str) -> String {
    format!("models.dev:{}/{}", entry.id, key)
}

/// Kind-only resolution, for the model picker, which asks about every model of
/// every provider on each snapshot. Unlike [`resolve_model_metadata`] it does
/// not walk the whole catalogue looking for an origin when the provider's own
/// entry already lists the model: that entry is the model's own listing and
/// another lab cannot know it better. This keeps a snapshot from doing an
/// O(models²) scan just to know which ids are chat.
pub fn resolve_model_kind(
    provider_id: &str,
    base_url: &str,
    model: &str,
    overrides: &BTreeMap<String, crate::llm::ModelOverride>,
    catalog: &[DirectProviderCatalogEntry],
) -> crate::llm::MetadataValue<crate::llm::ModelKind> {
    let index = CatalogIndex::build(catalog);
    resolve_model_kind_indexed(provider_id, base_url, model, overrides, catalog, &index)
}

/// [`resolve_model_kind`] with the catalogue index already built. The model
/// picker asks about every model of every provider on each snapshot — that is
/// the whole reason this variant exists.
pub fn resolve_model_kind_indexed(
    provider_id: &str,
    base_url: &str,
    model: &str,
    overrides: &BTreeMap<String, crate::llm::ModelOverride>,
    catalog: &[DirectProviderCatalogEntry],
    index: &CatalogIndex,
) -> crate::llm::MetadataValue<crate::llm::ModelKind> {
    use crate::llm::{MetadataValue, ModelKind};

    if let Some(kind) = model_entry(overrides, model).and_then(|(_, over)| over.kind) {
        return MetadataValue::manual(kind);
    }
    let own = catalog_entry_for_provider(provider_id, base_url, catalog);
    if let Some(entry) = own {
        let outputs = model_entry(&entry.model_output_modalities, model);
        let inputs = model_entry(&entry.model_input_modalities, model);
        if let Some((key, outputs)) = outputs {
            return MetadataValue::inherited(
                stated_kind(inputs.map(|(_, list)| list.as_slice()), outputs),
                source_label(entry, key),
            );
        }
        // The provider is in models.dev: if it lists this model, its own entry
        // is the authority even when it published no `modalities.output`.
        if entry.models.iter().any(|listed| listed == model)
            || entry.model_context_sizes.contains_key(model)
            || inputs.is_some()
        {
            return MetadataValue::default_with(ModelKind::Chat);
        }
    }
    let origin = index.origin_metadata(model, catalog, None);
    if let Some(kind) = origin.as_ref().and_then(|meta| {
        ModelKind::from_declared_modalities(
            meta.input_modalities.as_deref(),
            meta.output_modalities.as_deref(),
        )
    }) {
        return MetadataValue::inherited(
            kind,
            format!(
                "models.dev:{}",
                origin.as_ref().unwrap().origin.source_label()
            ),
        );
    }
    MetadataValue::default_with(ModelKind::Chat)
}

/// Resolve every fact about one model, field by field: hand-written override >
/// catalogue (the provider's own entry, then the model's origin elsewhere) >
/// built-in default. The one place the precedence lives, shared by the server
/// route and by runtime enrichment.
pub fn resolve_model_metadata(
    provider_id: &str,
    base_url: &str,
    model: &str,
    overrides: &BTreeMap<String, crate::llm::ModelOverride>,
    catalog: &[DirectProviderCatalogEntry],
) -> crate::llm::ResolvedModelMetadata {
    let index = CatalogIndex::build(catalog);
    resolve_model_metadata_indexed(provider_id, base_url, model, overrides, catalog, &index)
}

/// [`resolve_model_metadata`] with the catalogue index already built.
pub fn resolve_model_metadata_indexed(
    provider_id: &str,
    base_url: &str,
    model: &str,
    overrides: &BTreeMap<String, crate::llm::ModelOverride>,
    catalog: &[DirectProviderCatalogEntry],
    index: &CatalogIndex,
) -> crate::llm::ResolvedModelMetadata {
    use crate::llm::{
        CostMetadata, MetadataValue, ModalityMetadata, ModelKind, ResolvedModelMetadata,
    };

    let own = catalog_entry_for_provider(provider_id, base_url, catalog);
    let override_ = model_entry(overrides, model).map(|(_, value)| value);
    let origin_meta = index.origin_metadata(model, catalog, None);

    let context_size = match override_.and_then(|o| o.context_size) {
        Some(value) => MetadataValue::manual(value),
        None => match own.and_then(|entry| {
            model_entry(&entry.model_context_sizes, model)
                .map(|(key, value)| (*value, source_label(entry, key)))
        }) {
            Some((value, from)) => MetadataValue::inherited(value, from),
            None => match origin_meta.as_ref().and_then(|meta| meta.context_size) {
                Some(value) => MetadataValue::inherited(
                    value,
                    format!("models.dev:{}", origin_meta.as_ref().unwrap().origin.source_label()),
                ),
                None => MetadataValue::default(),
            },
        },
    };

    let output_tokens = match override_.and_then(|o| o.output_tokens) {
        Some(value) => MetadataValue::manual(value),
        None => match own.and_then(|entry| {
            model_entry(&entry.model_output_tokens, model)
                .map(|(key, value)| (*value, source_label(entry, key)))
        }) {
            Some((value, from)) => MetadataValue::inherited(value, from),
            None => match origin_meta.as_ref().and_then(|meta| meta.output_tokens) {
                Some(value) => MetadataValue::inherited(
                    value,
                    format!("models.dev:{}", origin_meta.as_ref().unwrap().origin.source_label()),
                ),
                None => MetadataValue::default(),
            },
        },
    };

    let own_inputs = own.and_then(|entry| {
        model_entry(&entry.model_input_modalities, model)
            .map(|(key, values)| (entry, key.as_str(), values.as_slice()))
    });
    let origin_inputs = origin_meta
        .as_ref()
        .and_then(|meta| meta.input_modalities.as_deref());
    let modality = |name: &str,
                    selected: Option<bool>,
                    origin_values: Option<&[String]>,
                    own_values: Option<(&DirectProviderCatalogEntry, &str, &[String])>,
                    own_vision: Option<(bool, String)>|
     -> MetadataValue<bool> {
        if let Some(value) = selected {
            return MetadataValue::manual(value);
        }
        if let Some((entry, key, values)) = own_values {
            return MetadataValue::inherited(
                values.iter().any(|m| m == name),
                source_label(entry, key),
            );
        }
        if name == "image" {
            if let Some((value, from)) = own_vision {
                return MetadataValue::inherited(value, from);
            }
        }
        if let Some(values) = origin_values {
            return MetadataValue::inherited(
                values.iter().any(|m| m == name),
                format!("models.dev:{}", origin_meta.as_ref().unwrap().origin.source_label()),
            );
        }
        if name == "image" {
            if let Some(value) = origin_meta.as_ref().and_then(|meta| meta.vision_support) {
                return MetadataValue::inherited(
                    value,
                    format!("models.dev:{}", origin_meta.as_ref().unwrap().origin.source_label()),
                );
            }
        }
        MetadataValue::default()
    };
    let own_vision = own.and_then(|entry| {
        model_entry(&entry.model_vision_support, model)
            .map(|(key, value)| (*value, source_label(entry, key)))
    });
    let inputs = ModalityMetadata {
        image: modality(
            "image",
            override_.and_then(|o| o.inputs.as_ref()).and_then(|i| i.image),
            origin_inputs,
            own_inputs,
            own_vision,
        ),
        audio: modality(
            "audio",
            override_.and_then(|o| o.inputs.as_ref()).and_then(|i| i.audio),
            origin_inputs,
            own_inputs,
            None,
        ),
        video: modality(
            "video",
            override_.and_then(|o| o.inputs.as_ref()).and_then(|i| i.video),
            origin_inputs,
            own_inputs,
            None,
        ),
    };

    let tool_call = match override_.and_then(|o| o.tool_call) {
        Some(value) => MetadataValue::manual(value),
        None => match own.and_then(|entry| {
            model_entry(&entry.model_tool_call, model)
                .map(|(key, value)| (*value, source_label(entry, key)))
        }) {
            Some((value, from)) => MetadataValue::inherited(value, from),
            None => match origin_meta.as_ref().and_then(|meta| meta.tool_call) {
                Some(value) => MetadataValue::inherited(
                    value,
                    format!("models.dev:{}", origin_meta.as_ref().unwrap().origin.source_label()),
                ),
                None => MetadataValue::default_with(false),
            },
        },
    };

    let reasoning = match override_.and_then(|o| o.reasoning) {
        Some(value) => MetadataValue::manual(value),
        None => match own.and_then(|entry| {
            model_entry(&entry.model_reasoning_support, model)
                .map(|(key, value)| (*value, source_label(entry, key)))
        }) {
            Some((value, from)) => MetadataValue::inherited(value, from),
            None => match origin_meta.as_ref().and_then(|meta| meta.reasoning_support) {
                Some(value) => MetadataValue::inherited(
                    value,
                    format!("models.dev:{}", origin_meta.as_ref().unwrap().origin.source_label()),
                ),
                None => MetadataValue::default_with(false),
            },
        },
    };

    let effort_values = match override_.and_then(|o| o.effort_values.clone()) {
        Some(value) => MetadataValue::manual(value),
        None => match own.and_then(|entry| {
            model_entry(&entry.model_effort_values, model)
                .map(|(key, value)| (value.clone(), source_label(entry, key)))
        }) {
            Some((value, from)) => MetadataValue::inherited(value, from),
            None => match origin_meta.as_ref().and_then(|meta| meta.effort_values.clone()) {
                Some(value) => MetadataValue::inherited(
                    value,
                    format!("models.dev:{}", origin_meta.as_ref().unwrap().origin.source_label()),
                ),
                None => MetadataValue::default(),
            },
        },
    };

    let kind = match override_.and_then(|o| o.kind) {
        Some(value) => MetadataValue::manual(value),
        None => match own.and_then(|entry| {
            let (key, outputs) = model_entry(&entry.model_output_modalities, model)?;
            let inputs = model_entry(&entry.model_input_modalities, model);
            Some((
                stated_kind(inputs.map(|(_, list)| list.as_slice()), outputs),
                source_label(entry, key),
            ))
        }) {
            Some((value, from)) => MetadataValue::inherited(value, from),
            None => match origin_meta.as_ref().and_then(|meta| {
                ModelKind::from_declared_modalities(
                    meta.input_modalities.as_deref(),
                    meta.output_modalities.as_deref(),
                )
            }) {
                Some(value) => MetadataValue::inherited(
                    value,
                    format!("models.dev:{}", origin_meta.as_ref().unwrap().origin.source_label()),
                ),
                None => MetadataValue::default_with(ModelKind::Chat),
            },
        },
    };

    let own_cost = own.and_then(|entry| {
        model_entry(&entry.model_costs, model).map(|(key, cost)| (*cost, source_label(entry, key)))
    });
    let cost_override = override_.and_then(|o| o.cost.as_ref());
    let cost_field = |manual: Option<f64>,
                      inherited: Option<f64>,
                      own_cost: &Option<(crate::cost::ModelCost, String)>|
     -> MetadataValue<f64> {
        if let Some(value) = manual {
            return MetadataValue::manual(value);
        }
        if let Some(value) = inherited {
            if let Some((_, from)) = own_cost.as_ref() {
                return MetadataValue::inherited(value, from.clone());
            }
        }
        MetadataValue::default()
    };
    let cost = CostMetadata {
        plan: match override_.and_then(|o| o.plan) {
            Some(value) => MetadataValue::manual(value),
            None => MetadataValue::default_with(false),
        },
        input: cost_field(
            cost_override.and_then(|c| c.input),
            own_cost.as_ref().map(|(cost, _)| cost.input),
            &own_cost,
        ),
        output: cost_field(
            cost_override.and_then(|c| c.output),
            own_cost.as_ref().map(|(cost, _)| cost.output),
            &own_cost,
        ),
        cache_read: cost_field(
            cost_override.and_then(|c| c.cache_read),
            own_cost.as_ref().and_then(|(cost, _)| cost.cache_read),
            &own_cost,
        ),
        cache_write: cost_field(
            cost_override.and_then(|c| c.cache_write),
            own_cost.as_ref().and_then(|(cost, _)| cost.cache_write),
            &own_cost,
        ),
    };

    ResolvedModelMetadata {
        kind,
        context_size,
        output_tokens,
        inputs,
        tool_call,
        reasoning,
        effort_values,
        cost,
    }
}

/// The per-model values `entry` carries for `origin`'s model, as an
/// [`OriginModelMetadata`]. The one place the fields are assembled, shared by
/// the indexed and the unindexed lookup.
fn metadata_at(entry: &DirectProviderCatalogEntry, origin: ModelOrigin) -> OriginModelMetadata {
    let key = origin.model_key.as_str();
    OriginModelMetadata {
        context_size: entry.model_context_sizes.get(key).copied(),
        output_tokens: entry.model_output_tokens.get(key).copied(),
        input_modalities: entry.model_input_modalities.get(key).cloned(),
        output_modalities: entry.model_output_modalities.get(key).cloned(),
        vision_support: entry.model_vision_support.get(key).copied(),
        reasoning_support: entry.model_reasoning_support.get(key).copied(),
        effort_values: entry.model_effort_values.get(key).cloned(),
        tool_call: entry.model_tool_call.get(key).copied(),
        origin,
    }
}

/// Gap-fill `entry`'s own per-model maps from each served model's origin
/// elsewhere in `catalog` (see `origin_model_metadata`). Existing values —
/// whether models.dev's own data for this entry or a user's hand-written
/// override — are never touched, and price is never filled this way. A
/// model with no origin match is left exactly as it was.
pub fn fill_model_metadata_from_origins(
    entry: &mut DirectProviderCatalogEntry,
    catalog: &[DirectProviderCatalogEntry],
) {
    // The entry itself is excluded from the search rather than filtered out of
    // a copy of the catalogue. `entry`'s own served ids normalize the same way
    // everyone else's do, so without this a model like PrimaLabs'
    // `primalabs-ai/MiMo-V2.6-Pro-RL` matches ITS OWN listing exactly (same
    // normalized id) before the suffix-stripping pass ever gets a chance to
    // reach xiaomi's `mimo-v2.6-pro` — a self-match that carries none of the
    // data this function exists to find.
    let index = CatalogIndex::build(catalog);
    for model in entry.models.clone() {
        let Some(meta) = index.origin_metadata(&model, catalog, Some(&entry.id)) else {
            continue;
        };
        if !entry.model_context_sizes.contains_key(&model) {
            if let Some(v) = meta.context_size {
                entry.model_context_sizes.insert(model.clone(), v);
            }
        }
        if !entry.model_output_tokens.contains_key(&model) {
            if let Some(v) = meta.output_tokens {
                entry.model_output_tokens.insert(model.clone(), v);
            }
        }
        if !entry.model_input_modalities.contains_key(&model) {
            if let Some(v) = meta.input_modalities.clone() {
                entry.model_input_modalities.insert(model.clone(), v);
            }
        }
        if !entry.model_vision_support.contains_key(&model) {
            if let Some(v) = meta.vision_support {
                entry.model_vision_support.insert(model.clone(), v);
            }
        }
        if !entry.model_reasoning_support.contains_key(&model) {
            if let Some(v) = meta.reasoning_support {
                entry.model_reasoning_support.insert(model.clone(), v);
            }
        }
        if !entry.model_effort_values.contains_key(&model) {
            if let Some(v) = meta.effort_values.clone() {
                entry.model_effort_values.insert(model.clone(), v);
            }
        }
        if !entry.model_tool_call.contains_key(&model) {
            if let Some(v) = meta.tool_call {
                entry.model_tool_call.insert(model.clone(), v);
            }
        }
    }
}

/// The cache file this process is reading, with the `stat` that says whether it
/// is still the same file: its path (a different `HOME` is a different
/// catalogue) and, when it exists, its length and mtime.
///
/// What [`entries_shared`] decides freshness by, published so the price memo
/// can notice the same rewrite: a price looked up in a catalogue that has been
/// replaced is a price for a catalogue nobody reads any more.
pub fn cache_stamp() -> Option<(PathBuf, Option<(u64, std::time::SystemTime)>)> {
    let path = cache_path()?;
    let stat = std::fs::metadata(&path)
        .ok()
        .filter(|meta| meta.is_file())
        .map(|meta| {
            (
                meta.len(),
                meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            )
        });
    Some((path, stat))
}

/// The two layers the catalogue is read from — the refreshed cache first, the
/// baked snapshot second — parsed once and shared until the cache file changes.
///
/// Each parse walks ~10 MB of JSON. Callers that ask per model, per workload or
/// per request (the server's capabilities view wants them seven times per
/// call) used to pay for a fresh parse every time: seconds of CPU per request,
/// spent inside the health-check tests' one global lock, which is why a suite
/// with eight of those tests sat for minutes.
pub fn entries_shared() -> std::sync::Arc<Vec<DirectProviderCatalogEntry>> {
    // What the cache looked like when the list was built: its path (a different
    // HOME is a different list) and, when it exists, its length and mtime.
    type Seen = Option<(PathBuf, Option<(u64, std::time::SystemTime)>)>;
    type Slot = (Seen, std::sync::Arc<Vec<DirectProviderCatalogEntry>>);
    /// One slot per home this process has seen — one in practice, more in the
    /// test binaries, which point HOME at tempdirs. Same shape as the provider
    /// catalogue cache beside it: the oldest slot goes past the cap.
    static MEMO: std::sync::Mutex<Vec<Slot>> = std::sync::Mutex::new(Vec::new());
    const SLOTS: usize = 8;

    let seen: Seen = cache_stamp();
    {
        let memo = MEMO.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, entries)) = memo.iter().find(|(built, _)| *built == seen) {
            return std::sync::Arc::clone(entries);
        }
    }
    // Built outside the lock: two threads racing on a cold cache both parse,
    // and the second insert simply replaces the first.
    let entries = std::sync::Arc::new(
        cached_entries()
            .into_iter()
            .chain(baked_snapshot().iter().cloned())
            .collect(),
    );
    let mut memo = MEMO.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    memo.retain(|(built, _)| built != &seen);
    memo.push((seen, std::sync::Arc::clone(&entries)));
    while memo.len() > SLOTS {
        memo.remove(0);
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `entries_shared` is what keeps the capabilities view from re-reading
    /// ~10 MB per workload: one parse, the same list for every caller.
    #[test]
    fn the_models_dev_layers_are_parsed_once_and_shared() {
        // The same lock every test that redirects HOME takes: the parsed list
        // is keyed by the cache file's path, so a parallel redirect would make
        // the second call read (and key) a different file.
        let _home_lock = crate::env::test_env::home_lock();
        // A home of its own, so the answer does not depend on whose machine
        // this runs on (no `~/.blazer/models.json` to find).
        struct HomeGuard(Option<std::ffi::OsString>);
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("HOME", home),
                    None => std::env::remove_var("HOME"),
                }
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let _guard = HomeGuard(std::env::var_os("HOME"));
        std::env::set_var("HOME", dir.path());

        let first = entries_shared();
        let second = entries_shared();
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "the same parse, not a second one of ~10 MB of JSON"
        );
    }

    #[test]
    fn context_window_for_model_resolves_and_handles_edges() {
        assert_eq!(context_window_for_model(""), None);
        assert_eq!(context_window_for_model("   "), None);
        assert_eq!(
            context_window_for_model("__definitely_not_a_real_model__"),
            None
        );
        // Any model present in the baked catalog must resolve to a positive window.
        let any = baked_snapshot()
            .into_iter()
            .find_map(|e| e.model_context_sizes.keys().next().cloned());
        if let Some(model) = any {
            assert!(
                context_window_for_model(&model).is_some_and(|w| w > 0),
                "baked model {model} should resolve to a window"
            );
        }
    }

    fn sample() -> &'static str {
        include_str!("../tests/fixtures/models_dev_sample.json")
    }

    /// The snapshot is one parse and one allocation, not one of each per query:
    /// it is 4 MB of JSON, and the surfaces ask the catalogue for something
    /// several times per frame.
    #[test]
    fn the_baked_snapshot_is_parsed_once_and_lent() {
        // Warm first: this test runs among 1 200 others in parallel, and any of
        // them asking for the catalogue before us would be the parse that
        // counts. After this call the snapshot exists, so the counter can only
        // stay put.
        let first = baked_snapshot();
        let parses_before = baked_snapshot_parses();
        let second = baked_snapshot();

        assert_eq!(
            baked_snapshot_parses(),
            parses_before,
            "a query after the first reuses that parse instead of paying it again"
        );
        assert!(
            std::ptr::eq(first, second),
            "and hands out the same memory instead of a copy per call"
        );
    }

    /// OpenCode's free tier — the `:free` / `-free` models, plus the two it
    /// names without the suffix — answers 403 to every client that is not
    /// OpenCode itself. Offering one is offering a call that cannot work, and
    /// the picker and the catalogue both read this list, so the entry has to
    /// arrive without them.
    #[test]
    fn opencodes_free_tier_is_never_offered() {
        let json = r#"{
            "openrouter": {"id": "openrouter", "name": "OpenRouter",
                "api": "https://openrouter.ai/api/v1",
                "models": {
                    "google/gemma-4-31b-it:free": {"cost": {"input": 0, "output": 0}},
                    "meta/muse-ember-1.1": {"cost": {"input": 3, "output": 15}}
                }},
            "opencode": {"id": "opencode", "name": "OpenCode",
                "api": "https://opencode.ai/inference/openai/v1",
                "models": {
                    "beam-free": {"cost": {"input": 0, "output": 0}},
                    "big-pickle": {"cost": {"input": 0, "output": 0}},
                    "grok-code": {"cost": {"input": 0, "output": 0}},
                    "claude-sonnet-5": {"cost": {"input": 3, "output": 15}}
                }},
            "opencode-go": {"id": "opencode-go", "name": "OpenCode Go",
                "api": "https://opencode.ai/inference/go/openai/v1",
                "models": {
                    "cat-jam-free": {"cost": {"input": 0, "output": 0}},
                    "claude-haiku-5-5": {"cost": {"input": 0.1, "output": 0.5}}
                }}
        }"#;
        let entries = map_models_dev(json).expect("parse");

        let opencode = entries.iter().find(|e| e.id == "opencode").expect("opencode");
        assert_eq!(
            opencode.models,
            vec!["claude-sonnet-5".to_string()],
            "the free tier cannot be called from here"
        );
        assert!(
            opencode.model_costs.get("beam-free").is_none(),
            "and its data goes with it"
        );
        assert_eq!(
            opencode.default_model.as_deref(),
            Some("claude-sonnet-5"),
            "a default that points at a dropped model names nothing"
        );

        let go = entries
            .iter()
            .find(|e| e.id == "opencode-go")
            .expect("opencode-go");
        assert_eq!(go.models, vec!["claude-haiku-5-5".to_string()]);

        // A `:free` model on a provider that does serve it stays: OpenRouter's
        // free tier answers anyone, and it is not OpenCode's to hide.
        let openrouter = entries
            .iter()
            .find(|e| e.id == "openrouter")
            .expect("openrouter");
        assert!(
            openrouter
                .models
                .iter()
                .any(|model| model == "google/gemma-4-31b-it:free"),
            "another provider's free tier is offered: {:?}",
            openrouter.models
        );
    }

    /// The snapshot baked into the binary is a file on disk: whatever the
    /// parser does from now on, what it carries today has to be filtered too,
    /// and the price is the field.
    #[test]
    fn the_baked_snapshot_offers_no_opencode_free_model() {
        let entries = baked_snapshot();
        for id in ["opencode", "opencode-go"] {
            let entry = entries.iter().find(|entry| entry.id == id).expect(id);
            let free: Vec<&String> = entry
                .models
                .iter()
                .filter(|model| {
                    entry
                        .model_costs
                        .get(*model)
                        .is_some_and(crate::cost::ModelCost::is_free)
                })
                .collect();
            assert!(free.is_empty(), "{id} still offers {free:?}");
            assert!(
                entry
                    .default_model
                    .as_ref()
                    .is_some_and(|model| entry.models.contains(model)),
                "{id}'s default model is not one of its models: {:?}",
                entry.default_model
            );
        }
    }

    // Audio and video input (2026-09-27): vision alone was all the catalogue
    // kept, so a model that hears and watches (MiMo V2.6, most Gemini 3.x)
    // looked like an image-only one. The full input list is kept per model.
    #[test]
    fn keeps_every_input_modality_per_model() {
        let json = r#"{"xiaomi": {"id": "xiaomi", "api": "https://api.xiaomimimo.com/v1",
            "models": {
              "mimo-v2.6-pro": {"modalities": {"input": ["text", "image", "audio", "video"], "output": ["text"]}},
              "text-only": {"modalities": {"input": ["text"], "output": ["text"]}}
            }}}"#;
        let entries = map_models_dev(json).expect("parse");
        let xiaomi = entries.iter().find(|e| e.id == "xiaomi").expect("xiaomi");
        assert_eq!(
            xiaomi
                .model_input_modalities
                .get("mimo-v2.6-pro")
                .map(Vec::as_slice),
            Some(
                ["text", "image", "audio", "video"]
                    .map(String::from)
                    .as_slice()
            )
        );
        assert_eq!(
            xiaomi
                .model_input_modalities
                .get("text-only")
                .map(Vec::as_slice),
            Some(["text".to_string()].as_slice())
        );
    }

    // The read route has to name where every value came from: what the user
    // typed here, what models.dev says (own entry or another lab's), or
    // nothing at all.
    #[test]
    fn model_metadata_resolution_reports_manual_inherited_and_default_sources() {
        use crate::llm::{ModelKind, ModelMetadataSourceKind, ModelOverride};

        let catalog = vec![DirectProviderCatalogEntry {
            id: "acme".into(),
            base_url: "https://api.acme.test/v1/".into(),
            models: vec!["chat-model".into()],
            model_context_sizes: [("chat-model".to_string(), 1_000u32)].into(),
            model_input_modalities: [(
                "chat-model".to_string(),
                vec!["text".to_string(), "image".to_string()],
            )]
            .into(),
            ..Default::default()
        }];
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "chat-model".to_string(),
            ModelOverride {
                context_size: Some(2_000),
                ..Default::default()
            },
        );

        let resolved = resolve_model_metadata(
            "acme",
            "https://api.acme.test/v1",
            "chat-model",
            &overrides,
            &catalog,
        );
        assert_eq!(resolved.context_size.value, Some(2_000));
        assert_eq!(
            resolved.context_size.source.kind,
            ModelMetadataSourceKind::Manual
        );
        assert_eq!(resolved.output_tokens.value, None);
        assert_eq!(
            resolved.output_tokens.source.kind,
            ModelMetadataSourceKind::Default
        );
        assert_eq!(resolved.inputs.image.value, Some(true));
        assert_eq!(
            resolved.inputs.image.source.kind,
            ModelMetadataSourceKind::Inherited
        );
        assert_eq!(
            resolved.inputs.image.source.from.as_deref(),
            Some("models.dev:acme/chat-model")
        );
        assert_eq!(resolved.kind.value, Some(ModelKind::Chat));

        // Wire shape the web consumes: camelCase fields, lowercase source
        // kind, `from` only on inherited values, null when there is no data.
        let json = serde_json::to_value(&resolved).unwrap();
        assert_eq!(json["contextSize"]["value"], 2_000);
        assert_eq!(json["contextSize"]["source"]["kind"], "manual");
        assert!(json["contextSize"]["source"].get("from").is_none());
        assert_eq!(json["outputTokens"]["value"], serde_json::Value::Null);
        assert_eq!(json["outputTokens"]["source"]["kind"], "default");
        assert_eq!(json["inputs"]["image"]["source"]["kind"], "inherited");
        assert_eq!(
            json["inputs"]["image"]["source"]["from"],
            "models.dev:acme/chat-model"
        );
        assert_eq!(json["inputs"]["video"]["value"], false);
        assert_eq!(json["inputs"]["video"]["source"]["kind"], "inherited");
        assert_eq!(json["kind"]["value"], "chat");
    }

    #[test]
    fn model_metadata_resolution_falls_back_to_the_models_origin() {
        use crate::llm::ModelMetadataSourceKind;

        let catalog = vec![DirectProviderCatalogEntry {
            id: "xiaomi".into(),
            base_url: "https://api.xiaomimimo.com/v1".into(),
            models: vec!["mimo-v2.6-pro".into()],
            model_context_sizes: [("mimo-v2.6-pro".to_string(), 1_048_576u32)].into(),
            model_input_modalities: [(
                "mimo-v2.6-pro".to_string(),
                vec!["text".to_string(), "image".to_string()],
            )]
            .into(),
            ..Default::default()
        }];

        let resolved = resolve_model_metadata(
            "reseller",
            "https://reseller.test/v1",
            "mimo-v2.6-pro",
            &BTreeMap::new(),
            &catalog,
        );
        assert_eq!(resolved.context_size.value, Some(1_048_576));
        assert_eq!(
            resolved.context_size.source.kind,
            ModelMetadataSourceKind::Inherited
        );
        assert_eq!(
            resolved.context_size.source.from.as_deref(),
            Some("models.dev:xiaomi/mimo-v2.6-pro")
        );
    }

    // The type is read from `modalities.output`, never guessed from the name.
    #[test]
    fn model_kind_comes_from_the_catalogs_output_modalities() {
        use crate::llm::ModelKind;

        let catalog = vec![DirectProviderCatalogEntry {
            id: "acme".into(),
            base_url: "https://api.acme.test/v1".into(),
            models: vec!["picture-maker".into(), "movie-maker".into()],
            model_output_modalities: [
                ("picture-maker".to_string(), vec!["image".to_string()]),
                ("movie-maker".to_string(), vec!["video".to_string()]),
            ]
            .into(),
            ..Default::default()
        }];

        let picture = resolve_model_metadata(
            "acme",
            "https://api.acme.test/v1",
            "picture-maker",
            &BTreeMap::new(),
            &catalog,
        );
        assert_eq!(picture.kind.value, Some(ModelKind::Image));
        let movie = resolve_model_metadata(
            "acme",
            "https://api.acme.test/v1",
            "movie-maker",
            &BTreeMap::new(),
            &catalog,
        );
        assert_eq!(movie.kind.value, Some(ModelKind::Video));
    }

    // A model that only listens is a transcription model, not a chat one: its
    // `modalities.output` says `["text"]`, which on its own is «text in, text
    // out», and the chat picker offered every whisper (08-12). What separates
    // it is `modalities.input`, and the type is never read from the name.
    #[test]
    fn a_model_that_only_takes_audio_is_a_transcription_model() {
        use crate::llm::ModelKind;

        let catalog = vec![DirectProviderCatalogEntry {
            id: "acme".into(),
            base_url: "https://api.acme.test/v1".into(),
            models: vec!["ear".into(), "talker".into(), "scribe".into()],
            model_input_modalities: [
                ("ear".to_string(), vec!["audio".to_string()]),
                (
                    "talker".to_string(),
                    vec!["text".to_string(), "audio".to_string()],
                ),
                ("scribe".to_string(), vec!["audio".to_string()]),
            ]
            .into(),
            model_output_modalities: [
                ("ear".to_string(), vec!["text".to_string()]),
                ("talker".to_string(), vec!["text".to_string()]),
                // Nothing said about what it produces: not a transcription.
                ("scribe".to_string(), Vec::new()),
            ]
            .into(),
            ..Default::default()
        }];

        let lets_ear = |model: &str| {
            resolve_model_kind(
                "acme",
                "https://api.acme.test/v1",
                model,
                &BTreeMap::new(),
                &catalog,
            )
        };
        assert_eq!(lets_ear("ear").value, Some(ModelKind::Transcription));
        assert_eq!(
            lets_ear("ear").source.from.as_deref(),
            Some("models.dev:acme/ear"),
            "the catalogue said it, and the picker can show where"
        );
        assert_eq!(
            lets_ear("talker").value,
            Some(ModelKind::Chat),
            "one that also reads text talks"
        );
        assert_eq!(
            lets_ear("scribe").value,
            Some(ModelKind::Chat),
            "an empty output list is silence, not «text»"
        );
    }

    // `modalities.output` is the only honest source for a model's type. The
    // parser used to read only `input`, so an image/video model looked like a
    // chat one.
    #[test]
    fn keeps_output_modalities_per_model() {
        let json = r#"{"acme": {"id": "acme", "api": "https://api.acme.test/v1",
            "models": {
              "painter": {"modalities": {"input": ["text"], "output": ["image"]}},
              "filmmaker": {"modalities": {"input": ["text"], "output": ["text", "video"]}},
              "talker": {"modalities": {"input": ["text"], "output": ["text"]}}
            }}}"#;
        let entries = map_models_dev(json).expect("parse");
        let acme = entries.iter().find(|e| e.id == "acme").expect("acme");
        assert_eq!(
            acme.model_output_modalities.get("painter").map(Vec::as_slice),
            Some(["image".to_string()].as_slice())
        );
        assert_eq!(
            acme.model_output_modalities
                .get("filmmaker")
                .map(Vec::as_slice),
            Some(["text".to_string(), "video".to_string()].as_slice())
        );
        assert_eq!(
            acme.model_output_modalities.get("talker").map(Vec::as_slice),
            Some(["text".to_string()].as_slice())
        );
    }

    #[test]
    fn maps_provider_and_models() {
        let entries = map_models_dev(sample()).expect("parse");
        let anthropic = entries
            .iter()
            .find(|e| e.id == "anthropic")
            .expect("anthropic present");

        assert_eq!(anthropic.base_url, "https://api.anthropic.com/v1");
        assert_eq!(anthropic.api_key_env.as_deref(), Some("ANTHROPIC_API_KEY"));
        assert_eq!(anthropic.source.as_deref(), Some("cloud"));

        // both models present
        assert!(anthropic.models.contains(&"claude-sonnet-4".to_string()));
        assert!(anthropic.models.contains(&"claude-haiku-4".to_string()));

        // context windows captured per model
        assert_eq!(
            anthropic.model_context_sizes.get("claude-sonnet-4"),
            Some(&200_000)
        );

        // vision: sonnet yes (image input), haiku no
        assert_eq!(
            anthropic.model_vision_support.get("claude-sonnet-4"),
            Some(&true)
        );
        assert_eq!(
            anthropic.model_vision_support.get("claude-haiku-4"),
            Some(&false)
        );
    }

    #[test]
    fn maps_output_limit_per_model() {
        let entries = map_models_dev(sample()).expect("parse");
        let anthropic = entries
            .iter()
            .find(|e| e.id == "anthropic")
            .expect("anthropic entry");
        // The fixture marks claude-sonnet-4 limit.output:64000, claude-haiku-4:32000.
        assert_eq!(
            anthropic.model_output_tokens.get("claude-sonnet-4"),
            Some(&64_000)
        );
        assert_eq!(
            anthropic.model_output_tokens.get("claude-haiku-4"),
            Some(&32_000)
        );
        // groq's llama-3.3-70b has no `limit.output` in the fixture → absent
        // from the map (callers then fall back to provider-level maxTokens).
        let groq = entries.iter().find(|e| e.id == "groq").expect("groq entry");
        assert!(!groq.model_output_tokens.contains_key("llama-3.3-70b"));
    }

    #[test]
    fn resolves_provider_from_npm_when_api_absent() {
        let entries = map_models_dev(sample()).expect("parse");
        // groq-npm-only has no `api` field, only `npm: @ai-sdk/groq`
        let groq = entries
            .iter()
            .find(|e| e.id == "groq")
            .expect("groq present via npm");
        assert_eq!(groq.base_url, "https://api.groq.com/openai/v1");
        assert_eq!(groq.provider.as_deref(), Some("openai"));
        assert_eq!(groq.api_key_env.as_deref(), Some("GROQ_API_KEY"));
        assert!(groq.models.contains(&"llama-3.3-70b".to_string()));
    }

    #[test]
    fn the_official_openai_sdk_resolves_to_responses_not_chat() {
        // Two packages, two APIs: "@ai-sdk/openai-compatible" is Chat
        // Completions, "@ai-sdk/openai" is the Responses API. This mapping
        // used to say Chat Completions for both, which is invisible against
        // OpenAI (it serves both) and fatal against a Responses-only host.
        let json = r#"{
          "openai": { "id": "openai", "npm": "@ai-sdk/openai", "env": ["OPENAI_API_KEY"],
                      "models": { "gpt-5": {} } }
        }"#;
        let entries = map_models_dev(json).expect("parse");
        let openai = entries.iter().find(|e| e.id == "openai").expect("present");
        assert_eq!(openai.base_url, "https://api.openai.com/v1");
        assert_eq!(openai.provider.as_deref(), Some("responses"));
        assert_eq!(
            crate::llm::ProviderKind::from_str("responses"),
            crate::llm::ProviderKind::OpenAiResponses,
            "the kind string must be one the parser recognises"
        );
    }

    #[test]
    fn the_compat_shim_never_inherits_openais_base_url() {
        // Prefix matching: "@ai-sdk/openai-compatible" starts with
        // "@ai-sdk/openai". Falling through would point a third party's
        // traffic at api.openai.com.
        let json = r#"{
          "somehost": { "id": "somehost", "npm": "@ai-sdk/openai-compatible",
                        "models": { "m": {} } }
        }"#;
        let entries = map_models_dev(json).expect("parse");
        assert!(
            !entries.iter().any(|e| e.id == "somehost"),
            "a compat provider with no api URL must be skipped, never given OpenAI's"
        );
    }

    #[test]
    fn baked_snapshot_parses_and_has_known_provider() {
        let entries = baked_snapshot();
        assert!(
            entries
                .iter()
                .any(|e| e.id == "deepseek" && e.context_size.is_some()),
            "baked snapshot should contain deepseek with a context size"
        );
    }

    /// The endpoint serves names the catalog does not carry: it answered to
    /// `kimi-for-coding` and `kimi-k2.7-code` while the snapshot still lists
    /// `k2p7`. Whatever it serves shares the endpoint's window, so the
    /// provider-level `context_size` has to be a real rung — falling to the 8k
    /// floor told the user a 256k model held 10k, which quietly drives
    /// compaction and truncates the very context it was meant to protect.
    /// models.dev carries a human label per model and Blazer was dropping it
    /// on the floor, so the picker could only offer `k2p7` where opencode
    /// offers "Kimi K2.7 Code".
    ///
    /// Tested on the parser rather than the baked snapshot: that file was
    /// serialized before this field existed, so labels only appear there after
    /// the next catalog regeneration. The live 24h refresh picks them up
    /// without one.
    #[test]
    fn a_models_dev_label_survives_into_the_catalog() {
        let api_json = r#"{
          "kimi-for-coding": {
            "id": "kimi-for-coding",
            "name": "Kimi For Coding",
            "api": "https://api.moonshot.ai/v1",
            "env": ["MOONSHOT_API_KEY"],
            "models": {
              "k2p7": { "name": "Kimi K2.7 Code", "limit": { "context": 262144 } },
              "k3":   { "limit": { "context": 1048576 } }
            }
          }
        }"#;

        let entry = map_models_dev(api_json)
            .expect("valid models.dev json")
            .into_iter()
            .find(|e| e.id == "kimi-for-coding")
            .expect("the provider survives the mapping");

        assert_eq!(
            entry.model_names.get("k2p7").map(String::as_str),
            Some("Kimi K2.7 Code")
        );
        // No label in the source means no invented one: the caller shows the id.
        assert!(!entry.model_names.contains_key("k3"));
    }

    #[test]
    fn kimi_for_coding_declares_a_window_for_names_the_catalog_lacks() {
        // models.dev renamed the provider to kimi-code-plan-global on
        // 2026-09-21; the behaviour under test is the same.
        let entry = baked_snapshot()
            .into_iter()
            .find(|e| e.id == "kimi-code-plan-global")
            .expect("baked snapshot should contain the kimi-code-plan-global entry");

        assert!(
            entry.context_size.is_some_and(|size| size >= 262_144),
            "the provider-level window is the fallback for names the catalog lacks"
        );
        // The endpoint answers to more spellings than models.dev lists — this
        // one is the alias the picker showed while the catalog said
        // `kimi-for-coding`. It must resolve through the provider window.
        assert!(
            !entry.model_context_sizes.contains_key("kimi-k2.7-code"),
            "if the catalog ever gains this id the fallback stops being what is under test"
        );
    }

    #[test]
    fn baked_snapshot_has_kimi_for_coding_served_model_windows() {
        // The kimi-for-coding endpoint serves k3, k3-256k, kimi-for-coding and
        // kimi-for-coding-highspeed. All must carry a context window so the
        // TUI never falls back to the 8k floor for them. k3 gets the 1M window; the
        // K2.x coding models get 256k. (Hermetic: reads the baked snapshot directly,
        // not the merged catalog, which the user's ~/.blazer/models.json cache can
        // shadow.)
        let entries = baked_snapshot();
        let kfc = entries
            .iter()
            .find(|e| e.id == "kimi-code-plan-global")
            .expect("baked snapshot should contain the kimi-code-plan-global entry");
        assert_eq!(kfc.model_context_sizes.get("k3"), Some(&1_048_576));
        // The renamed provider's own coding model now declares the 1M window
        // (it used to be 256k under the old snapshot); the high-speed and
        // 256k variants keep their smaller windows.
        assert_eq!(
            kfc.model_context_sizes.get("kimi-for-coding"),
            Some(&1_048_576)
        );
        assert_eq!(
            kfc.model_context_sizes.get("kimi-for-coding-highspeed"),
            Some(&262_144)
        );
        assert_eq!(kfc.model_context_sizes.get("k3-256k"), Some(&262_144));
    }

    #[test]
    fn maps_reasoning_capability_per_model() {
        let entries = map_models_dev(sample()).expect("parse");
        let anthropic = entries
            .iter()
            .find(|e| e.id == "anthropic")
            .expect("anthropic entry");
        // The fixture marks claude-sonnet-4 reasoning:true, claude-haiku-4 reasoning:false.
        assert_eq!(
            anthropic.model_reasoning_support.get("claude-sonnet-4"),
            Some(&true)
        );
        assert_eq!(
            anthropic.model_reasoning_support.get("claude-haiku-4"),
            Some(&false)
        );
    }

    #[test]
    fn maps_tool_call_capability_per_model() {
        let entries = map_models_dev(sample()).expect("parse");
        let anthropic = entries
            .iter()
            .find(|e| e.id == "anthropic")
            .expect("anthropic entry");
        // The fixture marks both claude models tool_call:true.
        assert_eq!(
            anthropic.model_tool_call.get("claude-sonnet-4"),
            Some(&true)
        );
        let groq = entries.iter().find(|e| e.id == "groq").expect("groq entry");
        // The fixture omits `tool_call` for llama-3.3-70b → defaults to false.
        assert_eq!(groq.model_tool_call.get("llama-3.3-70b"), Some(&false));
    }

    #[test]
    fn baked_snapshot_carries_the_k3_native_override() {
        // Smoke-tested override: only k3 gets native tool calling baked in;
        // the rest of the catalog stays on the text protocol. The 2026-09-21
        // refresh split the provider into kimi-code-plan-global / -cn; both
        // must carry the override.
        let entries = baked_snapshot();
        for id in ["kimi-code-plan-global", "kimi-code-plan-cn"] {
            let kfc = entries
                .iter()
                .find(|e| e.id == id)
                .unwrap_or_else(|| panic!("baked snapshot should contain the {id} entry"));
            assert_eq!(
                kfc.model_tool_modes.get("k3"),
                Some(&crate::llm::ToolMode::Native)
            );
            assert!(!kfc.model_tool_modes.contains_key("k2p5"));
        }
        assert!(entries
            .iter()
            .filter(|e| !is_kimi_for_coding_id(&e.id))
            .all(|e| e.model_tool_modes.is_empty()));
    }

    /// Users who saved the pre-rename id (`provider = "kimi-for-coding"` in
    /// client.toml, an entry in providers.json) must keep resolving to the
    /// renamed endpoint — context windows, effort ladder and tool mode all
    /// hang off the catalog entry.
    #[test]
    fn the_old_kimi_id_resolves_to_the_renamed_provider() {
        // The old provider lived at api.kimi.com/coding/v1; the alias must
        // land on the entry that still serves that endpoint.
        let target = normalize_provider_id("kimi-for-coding");
        let entry = baked_snapshot()
            .into_iter()
            .find(|e| e.id == target)
            .expect("the alias target should be in the baked snapshot");
        assert_eq!(entry.base_url, "https://api.kimi.com/coding/v1");
        // Unknown ids pass through untouched.
        assert_eq!(normalize_provider_id("anthropic"), "anthropic");
        assert_eq!(normalize_provider_id("  kimi-for-coding  "), target);
    }

    #[test]
    fn ams_provider_keeps_mimo_v25_context() {
        // Regression: the live models.dev entry for xiaomi-token-plan-ams lists
        // mimo-v2.5 with context 1048576 (same shape as mimo-v2.5-pro), yet the
        // runtime ended up with mimo-v2.5 ABSENT from model_context_sizes while
        // -pro was present → mimo-v2.5 fell back to the flat 16384. Parse the real
        // captured entry and assert both survive.
        let json = include_str!("../tests/fixtures/ams_modelsdev.json");
        let entries = map_models_dev(json).expect("parse ams");
        let ams = entries
            .iter()
            .find(|e| e.id == "xiaomi-token-plan-ams")
            .expect("ams present");
        assert_eq!(
            ams.model_context_sizes.get("mimo-v2.5-pro"),
            Some(&1_048_576),
            "mimo-v2.5-pro context must be present"
        );
        assert_eq!(
            ams.model_context_sizes.get("mimo-v2.5"),
            Some(&1_048_576),
            "mimo-v2.5 context must ALSO be present (this is the bug)"
        );
    }

    /// Prices have to survive the parse, and — the part that is easy to get
    /// wrong — a model with no `cost` block has to survive it as *absent*.
    /// 436 of the catalogue's 7653 models have no `cost`; parsing those into a
    /// zeroed price would mark every one of them free and green.
    #[test]
    fn maps_cost_per_model_and_keeps_absence_absent() {
        // Shapes taken verbatim from the live catalogue: anthropic publishes all
        // four rates, an openrouter free model publishes only input/output, and
        // some models publish no cost at all.
        let api_json = r#"{
          "anthropic": {
            "id": "anthropic", "api": "https://api.anthropic.com/v1",
            "env": ["ANTHROPIC_API_KEY"],
            "models": {
              "claude-sonnet-4-6": {
                "cost": {"input": 3, "output": 15, "cache_read": 0.3, "cache_write": 3.75}
              },
              "unpriced-preview": { "limit": { "context": 200000 } }
            }
          },
          "opencode": {
            "id": "opencode", "api": "https://opencode.ai/zen/v1",
            "env": ["OPENCODE_API_KEY"],
            "models": {
              "grok-code": {"cost": {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0}},
              "grok-4.5": {
                "cost": {"input": 2, "output": 6, "cache_read": 0.3,
                         "tiers": [{"input": 4, "output": 12, "tier": {"type": "context", "size": 200000}}],
                         "context_over_200k": {"input": 4, "output": 12, "cache_read": 0.6}}
              }
            }
          },
          "groq": {
            "id": "groq", "api": "https://api.groq.com/openai/v1",
            "env": ["GROQ_API_KEY"],
            "models": {
              "allam-2-7b": {"cost": {"input": 0, "output": 0}}
            }
          }
        }"#;

        let entries = map_models_dev(api_json).expect("parse");
        let anthropic = entries.iter().find(|e| e.id == "anthropic").expect("entry");

        let sonnet = anthropic
            .model_costs
            .get("claude-sonnet-4-6")
            .expect("a priced model carries its price");
        assert_eq!(sonnet.input, 3.0);
        assert_eq!(sonnet.output, 15.0);
        assert_eq!(sonnet.cache_read, Some(0.3));
        assert_eq!(sonnet.cache_write, Some(3.75));
        assert!(!sonnet.is_free());

        assert!(
            !anthropic.model_costs.contains_key("unpriced-preview"),
            "no cost block means UNPRICED, never a zeroed price"
        );
        // The model still exists — it is only its price that is unknown.
        assert!(anthropic.models.contains(&"unpriced-preview".to_string()));

        let opencode = entries.iter().find(|e| e.id == "opencode").expect("entry");
        assert!(
            !opencode.models.contains(&"grok-code".to_string()),
            "OpenCode's free tier is not offered at all: {:?}",
            opencode.models
        );
        // Tiered pricing carries keys we do not model; the base rates still parse.
        let grok45 = opencode.model_costs.get("grok-4.5").expect("priced");
        assert_eq!(grok45.input, 2.0);
        assert!(!grok45.is_free());

        // A free model on a provider that does serve it: the price is read,
        // never the name (`allam-2-7b` says nothing).
        let groq = entries.iter().find(|e| e.id == "groq").expect("entry");
        assert!(
            groq.model_costs
                .get("allam-2-7b")
                .expect("allam-2-7b is priced (at zero)")
                .is_free(),
            "a zero price is free however the model is named"
        );

        // The provider's key variable is what names the missing key in the UI.
        assert_eq!(opencode.api_key_env.as_deref(), Some("OPENCODE_API_KEY"));
    }

    /// End-to-end over the entry: the price a caller actually resolves for a
    /// model, and the free/needs-key marking derived from it plus the
    /// provider's `env`.
    #[test]
    fn entry_lookup_prices_models_and_marks_access() {
        use crate::cost::{cost_in_entry, ModelAccess, ModelCost};

        let api_json = r#"{
          "groq": {
            "id": "groq", "api": "https://api.groq.com/openai/v1",
            "env": ["GROQ_API_KEY"],
            "models": {
              "allam-2-7b": {"cost": {"input": 0, "output": 0}},
              "claude-opus-5": {"cost": {"input": 5, "output": 25, "cache_read": 0.5}},
              "local-ish": {}
            }
          }
        }"#;
        let entry = map_models_dev(api_json)
            .expect("parse")
            .into_iter()
            .find(|e| e.id == "groq")
            .expect("entry");
        let env = entry.api_key_env.as_deref();

        assert_eq!(
            cost_in_entry(&entry, "allam-2-7b").map(|c| c.access(env)),
            Some(ModelAccess::Free),
            "free → green, no key needed"
        );
        assert_eq!(
            cost_in_entry(&entry, "claude-opus-5").map(|c| c.access(env)),
            Some(ModelAccess::NeedsKey {
                env: Some("GROQ_API_KEY".to_string())
            }),
            "paid → red, and we can name the variable"
        );
        assert_eq!(
            cost_in_entry(&entry, "local-ish"),
            None,
            "unpriced stays None so no widget is drawn"
        );
        assert_eq!(cost_in_entry(&entry, ""), None);
        assert_eq!(cost_in_entry(&entry, "not-a-model"), None);

        // Suffix tolerance: the served id often carries a vendor prefix the
        // catalogue does not (or the other way round).
        assert_eq!(
            cost_in_entry(&entry, "anthropic/claude-opus-5"),
            Some(ModelCost {
                input: 5.0,
                output: 25.0,
                cache_read: Some(0.5),
                cache_write: None,
            })
        );
    }

    #[test]
    fn cache_is_stale_when_older_than_ttl() {
        let now = 1_000_000u64;
        // fresh: written 100s ago, ttl 3600s → not stale
        assert!(!cache_is_stale(now - 100, now, 3600));
        // stale: written 2h ago, ttl 1h
        assert!(cache_is_stale(now - 7200, now, 3600));
        // missing timestamp (0) → stale
        assert!(cache_is_stale(0, now, 3600));
    }

    /// The bug this whole map exists for.
    ///
    /// OpenCode serves two wire formats at once. Before the per-model
    /// `provider` block was parsed, every one of its models inherited Chat
    /// Completions, and asking for Muse that way came back as a bare
    /// `500 Internal server error` with nothing to diagnose from. Muse is free
    /// tier and so no longer offered at all (lote 188), which is why the
    /// mechanism is pinned with models that are.
    #[test]
    fn opencode_a_per_model_package_decides_the_wire_format() {
        let json = r#"{
          "opencode": {
            "id": "opencode",
            "api": "https://opencode.ai/zen/v1",
            "models": {
              "gpt-6-luna": {
                "name": "GPT-6 Luna",
                "provider": { "npm": "@ai-sdk/openai" },
                "cost": { "input": 1, "output": 4 }
              },
              "kimi-k3": {
                "name": "Kimi K3",
                "cost": { "input": 1, "output": 4 }
              },
              "claude-opus-5": {
                "provider": { "npm": "@ai-sdk/anthropic" }
              }
            }
          }
        }"#;
        let entries = map_models_dev(json).expect("catalogue parses");
        let entry = entries
            .iter()
            .find(|e| e.id == "opencode")
            .expect("opencode present");

        assert_eq!(
            entry.model_api_formats.get("gpt-6-luna"),
            Some(&"responses".to_string()),
            "a model on the OpenAI SDK must resolve to the Responses API"
        );
        assert_eq!(
            entry.model_api_formats.get("claude-opus-5"),
            Some(&"anthropic".to_string())
        );
        assert!(
            !entry.model_api_formats.contains_key("kimi-k3"),
            "a model with no per-model package must inherit the provider format, \
             not be pinned to one"
        );
    }

    #[test]
    fn the_effort_ladder_is_read_per_model() {
        // The two Muse variants differ by exactly one rung, and no
        // name-matching heuristic could tell them apart: the free one rejects
        // `max` with a 400 while its paid sibling accepts it.
        let json = r#"{
          "opencode": {
            "id": "opencode", "api": "https://opencode.ai/zen/v1",
            "models": {
              "muse-free": { "reasoning_options": [{"type":"effort","values":["minimal","low","medium","high","xhigh"]}] },
              "muse-paid": { "reasoning_options": [{"type":"effort","values":["minimal","low","medium","high","xhigh","max"]}] },
              "nemotron":  { "reasoning_options": [] }
            }
          }
        }"#;
        let entry = map_models_dev(json)
            .expect("parses")
            .into_iter()
            .find(|e| e.id == "opencode")
            .expect("present");

        assert!(!entry.model_effort_values["muse-free"].contains(&"max".to_string()));
        assert!(entry.model_effort_values["muse-paid"].contains(&"max".to_string()));
        assert!(
            !entry.model_effort_values.contains_key("nemotron"),
            "an empty ladder is 'unknown', not 'no efforts allowed' — the \
             caller must fall back, not offer nothing"
        );
    }

    #[test]
    fn a_null_inside_the_ladder_does_not_take_the_catalogue_down() {
        // Real shape, from Sarvam-105B: `"values":[null,"low",...]`. Typed as
        // Vec<String> this aborts the parse of the entire 4 MB document — 200
        // providers lost over one entry in one field nothing had read before.
        let json = r#"{
          "sarvam": {
            "id": "sarvam", "api": "https://api.sarvam.ai/v1",
            "models": {
              "sarvam-105b": { "reasoning_options": [{"type":"effort","values":[null,"low","medium","high"]}] },
              "other": { "reasoning_options": [{"type":null,"values":["low"]}] }
            }
          }
        }"#;
        let entries = map_models_dev(json).expect("a null must not abort the parse");
        let entry = entries.iter().find(|e| e.id == "sarvam").expect("present");
        assert_eq!(
            entry.model_effort_values["sarvam-105b"],
            vec!["low", "medium", "high"],
            "the null rung is dropped, the rest survives"
        );
        assert!(
            !entry.model_effort_values.contains_key("other"),
            "an option group with no type is not the effort group"
        );
    }

    #[test]
    fn the_compatible_shim_is_not_mistaken_for_the_official_sdk() {
        // "@ai-sdk/openai-compatible" starts with "@ai-sdk/openai". Matching
        // in the wrong order would send every Chat Completions model to
        // /responses — the exact inverse of the bug being fixed.
        assert_eq!(
            wire_format_for_model_npm("@ai-sdk/openai-compatible"),
            Some("openai")
        );
        assert_eq!(
            wire_format_for_model_npm("@ai-sdk/openai"),
            Some("responses")
        );
        assert_eq!(
            wire_format_for_model_npm("@ai-sdk/openai@3.0.88"),
            Some("responses")
        );
    }

    #[test]
    fn an_unknown_package_changes_nothing() {
        // Silence beats a guess: an unrecognised SDK leaves the provider-wide
        // format in charge rather than reshaping the request on a hunch.
        assert_eq!(wire_format_for_model_npm("@ai-sdk/some-new-thing"), None);
        assert_eq!(wire_format_for_model_npm(""), None);
    }

    /// Against the real catalogue when it has been fetched. Skipped otherwise,
    /// so the suite never depends on the network.
    #[test]
    fn the_live_catalogue_agrees_when_present() {
        let Some(path) = cache_path() else { return };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(cache) = serde_json::from_str::<CacheFile>(&text) else {
            return;
        };
        let Some(entry) = cache.providers.iter().find(|e| e.id == "opencode") else {
            return;
        };
        if !entry.models.iter().any(|m| m.contains("muse-spark")) {
            return; // catalogue predates Muse
        }
        if entry.model_api_formats.is_empty() {
            // Cache written by a parser that did not know about per-model
            // formats. It is stale by definition and the next refresh fixes
            // it; failing here would just be reporting the age of a file.
            return;
        }
        for model in entry.models.iter().filter(|m| m.contains("muse-spark")) {
            assert_eq!(
                entry.model_api_formats.get(model),
                Some(&"responses".to_string()),
                "{model} should be Responses in the live catalogue"
            );
        }
    }

    // ── find_model_origin / origin_model_metadata ──────────────────────────

    fn make_entry(id: &str, models: &[&str]) -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: id.to_string(),
            models: models.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    /// 2026-11-05: GLM-5.3-Flash came out with 1M of context from a reseller
    /// ("blueclaw") while its lab says 262K. The lab's entry must win even when
    /// the reseller sorts first by every other rule (bare id, family share, name).
    #[test]
    fn the_models_own_lab_beats_a_reseller() {
        let mut reseller = make_entry("blueclaw", &["glm-5.3-flash"]);
        reseller
            .model_context_sizes
            .insert("glm-5.3-flash".into(), 1_000_000);
        let mut lab = make_entry("zai", &["glm-5.3-flash", "glm-5.3", "other-3"]);
        lab.model_context_sizes
            .insert("glm-5.3-flash".into(), 262_144);
        let catalog = vec![reseller, lab];
        let meta = origin_model_metadata("PrimaLabs/GLM-5.3-Flash", &catalog).unwrap();
        assert_eq!(meta.origin.provider_id, "zai");
        assert_eq!(meta.context_size, Some(262_144));
    }

    /// `MiMo-V2.6-Pro-RL` used to take vultr's data because vultr lists the
    /// `-rl` id verbatim; the lab's base model is the better source.
    #[test]
    fn a_labs_base_model_beats_a_resellers_exact_checkpoint() {
        let mut reseller = make_entry("vultr", &["mimo-v2.6-pro-rl"]);
        reseller
            .model_context_sizes
            .insert("mimo-v2.6-pro-rl".into(), 131_072);
        let mut lab = make_entry("xiaomi", &["mimo-v2.6-pro"]);
        lab.model_context_sizes
            .insert("mimo-v2.6-pro".into(), 1_048_576);
        let meta =
            origin_model_metadata("primalabs-ai/MiMo-V2.6-Pro-RL", &[reseller, lab]).unwrap();
        assert_eq!(meta.origin.source_label(), "xiaomi/mimo-v2.6-pro");
        assert_eq!(meta.context_size, Some(1_048_576));
    }

    /// The origin lookup used to walk the WHOLE catalogue for every model of
    /// every provider: 223 baked entries and 7667 models (plus the refreshed
    /// cache, 314 and 8878) compared against each id, several times per
    /// refresh. Measured on the real catalogue 2026-11-28 in a debug build,
    /// 60 lookups took long enough that the server's startup refresh never
    /// finished inside 25 minutes.
    ///
    /// 60 models is about what one provider advertises. In a debug build —
    /// no optimisation at all — the whole batch has to come back in seconds.
    #[test]
    fn sixty_origin_lookups_take_seconds_not_minutes() {
        let catalog = baked_snapshot();
        // Ids a reselling provider would serve: prefixed and mixed-case, so the
        // lookup cannot shortcut on an exact byte match.
        let ids: Vec<String> = catalog
            .iter()
            .flat_map(|entry| {
                entry
                    .models
                    .iter()
                    .take(2)
                    .map(|model| format!("reseller-ai/{model}"))
            })
            .take(60)
            .collect();
        assert_eq!(ids.len(), 60);

        let started = std::time::Instant::now();
        let index = CatalogIndex::build(&catalog);
        let found = ids
            .iter()
            .filter(|id| index.find_origin(id, &catalog, None).is_some())
            .count();
        let elapsed = started.elapsed();

        assert_eq!(found, 60, "every catalogued model must still resolve");
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "60 origin lookups took {elapsed:?}; the catalogue index is not being used"
        );
    }

    /// PrimaLabs (`primalabs`, not in models.dev at all) re-serves the exact
    /// weights xiaomi's own catalogue entry calls `mimo-v2.6-pro`, with a
    /// vendor prefix and an `-RL` checkpoint tag models.dev's id doesn't
    /// carry. This is the concrete bug the whole feature exists for.
    #[test]
    fn finds_mimo_origin_in_the_real_catalogue() {
        let catalog = baked_snapshot();
        // The plain model, not the `-RL` checkpoint: the catalogue now lists
        // `mimo-v2.6-pro-rl` verbatim under vultr, and an exact listing rightly
        // wins over suffix-stripping to xiaomi (2026-10-22).
        let origin = find_model_origin("primalabs-ai/MiMo-V2.6-Pro", &catalog)
            .expect("MiMo should resolve to its xiaomi origin");
        assert_eq!(origin.provider_id, "xiaomi");
        assert_eq!(origin.model_key, "mimo-v2.6-pro");
        assert_eq!(origin.source_label(), "xiaomi/mimo-v2.6-pro");

        let meta = origin_model_metadata("primalabs-ai/MiMo-V2.6-Pro-RL", &catalog)
            .expect("metadata should resolve");
        assert!(
            meta.context_size.is_some_and(|c| c >= 1_000_000),
            "MiMo's real context is ~1M, got {:?}",
            meta.context_size
        );
    }

    /// DeepSeek V4 Flash: same normalization/suffix-stripping machinery, but
    /// this model has NO vision — the case that catches a naive
    /// "just copy the provider's visionSupported checkbox" implementation.
    #[test]
    fn finds_deepseek_origin_in_the_real_catalogue_with_no_vision() {
        let catalog = baked_snapshot();
        let origin = find_model_origin("primalabs-ai/DeepSeek-V4-Flash-0731", &catalog)
            .expect("DeepSeek V4 Flash should resolve to an origin");
        // Case-insensitive: some catalogue entries keep mixed-case served ids
        // verbatim (e.g. `scnet-token-plan`'s own "DeepSeek-V4-Flash-0731").
        assert_eq!(
            origin.model_key.to_ascii_lowercase(),
            "deepseek-v4-flash-0731"
        );

        let meta = origin_model_metadata("primalabs-ai/DeepSeek-V4-Flash-0731", &catalog)
            .expect("metadata should resolve");
        assert_eq!(
            meta.vision_support,
            Some(false),
            "DeepSeek V4 Flash has no vision"
        );
        assert!(
            meta.context_size.is_some_and(|c| c >= 1_000_000),
            "DeepSeek V4 Flash's real context is ~1M, got {:?}",
            meta.context_size
        );
    }

    #[test]
    fn an_unknown_model_resolves_to_none() {
        let catalog = baked_snapshot();
        assert!(find_model_origin("primalabs-ai/TotallyMadeUpModel-9000", &catalog).is_none());
        assert!(origin_model_metadata("primalabs-ai/TotallyMadeUpModel-9000", &catalog).is_none());
        // Edge cases: empty and whitespace-only ids.
        assert!(find_model_origin("", &catalog).is_none());
        assert!(find_model_origin("   ", &catalog).is_none());
    }

    /// An exact (bare, normalized) match must win over anything only
    /// reachable by stripping a suffix, even when a stripped match exists
    /// too — stripping is a fallback for when nothing named itself exactly
    /// that way, not a first resort.
    #[test]
    fn exact_match_is_preferred_over_suffix_stripped() {
        let catalog = vec![
            // Only reachable by stripping the trailing date "-2024".
            make_entry("only-via-strip", &["foo-bar"]),
            // Carries the exact (dated) id itself.
            make_entry("exact-carrier", &["foo-bar-2024"]),
        ];
        let origin = find_model_origin("acme-corp/foo-bar-2024", &catalog).expect("resolves");
        assert_eq!(origin.provider_id, "exact-carrier");
        assert_eq!(origin.model_key, "foo-bar-2024");
    }

    /// Several providers can carry the same bare model id — most of them
    /// marketplaces that only re-list a handful of models from many
    /// unrelated families. The one whose OWN catalogue is mostly that family
    /// (the lab) wins, deterministically.
    #[test]
    fn the_labs_own_provider_is_preferred_among_several_bare_matches() {
        let catalog = vec![
            make_entry(
                "big-marketplace",
                &[
                    "gpt-9",
                    "claude-x",
                    "llama-5",
                    "gemini-3",
                    "mimo-v2.6-pro",
                    "grok-7",
                ],
            ),
            make_entry(
                "another-reseller",
                &["mimo-v2.6-pro", "totally-unrelated-model"],
            ),
            make_entry(
                "xiaomi",
                &["mimo-v2-flash", "mimo-v2-omni", "mimo-v2.6-pro"],
            ),
        ];
        let origin = find_model_origin("primalabs-ai/mimo-v2.6-pro", &catalog).expect("resolves");
        assert_eq!(
            origin.provider_id, "xiaomi",
            "the entry that is mostly the same model family should win over marketplaces \
             that only happen to also list it"
        );
    }

    /// A bare listing (no `vendor/` prefix in the candidate's own model list)
    /// beats a prefixed one outright, regardless of family share.
    #[test]
    fn a_bare_listing_beats_a_vendor_prefixed_one() {
        let catalog = vec![
            // Prefixed, and otherwise a pure MiMo shop (would win on family
            // share alone) — but the bare listing must still win.
            make_entry("openrouter-mirror", &["xiaomi/mimo-v2.6-pro"]),
            make_entry(
                "aggregator",
                &["mimo-v2.6-pro", "some-other-model", "yet-another"],
            ),
        ];
        let origin = find_model_origin("mimo-v2.6-pro", &catalog).expect("resolves");
        assert_eq!(origin.provider_id, "aggregator");
        assert_eq!(origin.model_key, "mimo-v2.6-pro");
    }

    /// `fill_model_metadata_from_origins` gap-fills per-model maps from the
    /// origin entry, but never overwrites a value the entry already carries
    /// (even a deliberately "wrong" one — a user override or a models.dev
    /// value must win), and never touches price.
    #[test]
    fn fill_model_metadata_from_origins_only_fills_gaps_and_never_price() {
        let mut xiaomi = make_entry(
            "xiaomi",
            &["mimo-v2.6-pro", "mimo-v2-flash", "deepseek-v4-flash-0731"],
        );
        xiaomi
            .model_context_sizes
            .insert("mimo-v2.6-pro".to_string(), 1_048_576);
        xiaomi
            .model_vision_support
            .insert("mimo-v2.6-pro".to_string(), true);
        xiaomi
            .model_context_sizes
            .insert("deepseek-v4-flash-0731".to_string(), 1_000_000);
        xiaomi
            .model_vision_support
            .insert("deepseek-v4-flash-0731".to_string(), false);
        let catalog = vec![xiaomi];

        let mut prima = make_entry(
            "primalabs",
            &["primalabs-ai/MiMo-V2.6-Pro-RL", "deepseek-v4-flash-0731"],
        );
        // A pre-existing (user-set) value for one model must survive untouched.
        prima
            .model_context_sizes
            .insert("primalabs-ai/MiMo-V2.6-Pro-RL".to_string(), 42);
        prima.model_costs.insert(
            "deepseek-v4-flash-0731".to_string(),
            crate::cost::ModelCost {
                input: 1.0,
                output: 2.0,
                cache_read: None,
                cache_write: None,
            },
        );

        fill_model_metadata_from_origins(&mut prima, &catalog);

        assert_eq!(
            prima
                .model_context_sizes
                .get("primalabs-ai/MiMo-V2.6-Pro-RL"),
            Some(&42),
            "an existing value must never be overridden"
        );
        assert_eq!(
            prima.model_context_sizes.get("deepseek-v4-flash-0731"),
            Some(&1_000_000),
            "the gap is filled from the origin"
        );
        assert_eq!(
            prima.model_vision_support.get("deepseek-v4-flash-0731"),
            Some(&false)
        );
        // Price is a provider-specific fact, never copied from the origin.
        assert_eq!(
            prima
                .model_costs
                .get("deepseek-v4-flash-0731")
                .map(|c| c.input),
            Some(1.0),
            "the pre-existing price is untouched, and nothing else adds one"
        );
    }

    /// Regression: `catalog` here is the FULL merged catalog, which includes
    /// `entry` itself. `primalabs-ai/MiMo-V2.6-Pro-RL` normalizes to exactly
    /// the same string whether it is read off PrimaLabs' own listing or
    /// xiaomi's — so scanning the whole catalog without excluding `entry`
    /// "resolved" the model to its OWN (empty) listing before the
    /// suffix-stripping pass ever got a chance to reach xiaomi. Caught by
    /// `load_direct_provider_catalog_fills_primalabs_models_from_their_origins`
    /// in llm.rs, which exercises this through the real, self-inclusive
    /// catalog exactly as the TUI and server see it.
    #[test]
    fn fill_model_metadata_from_origins_does_not_match_the_entry_against_itself() {
        let xiaomi = {
            let mut e = make_entry("xiaomi", &["mimo-v2.6-pro"]);
            e.model_context_sizes
                .insert("mimo-v2.6-pro".to_string(), 1_048_576);
            e
        };
        let mut prima = make_entry("primalabs", &["primalabs-ai/MiMo-V2.6-Pro-RL"]);
        // The catalog passed in is self-inclusive, exactly like the merged
        // catalog `load_direct_provider_catalog` builds.
        let catalog = vec![xiaomi, prima.clone()];

        fill_model_metadata_from_origins(&mut prima, &catalog);

        assert_eq!(
            prima
                .model_context_sizes
                .get("primalabs-ai/MiMo-V2.6-Pro-RL"),
            Some(&1_048_576),
            "must resolve through xiaomi, not self-match its own (empty) listing"
        );
    }
}

/// The one chain, pinned. Both surfaces that paint or budget a session's
/// window (the server's agent, the TUI's bar) come through here, so these four
/// cases are the whole disagreement that used to exist between them.
#[cfg(test)]
mod context_window_chain_tests {
    use super::{
        provider_window_is_ceiling, resolve_context_window, DeclaredContextWindow, IndexedCatalog,
    };
    use crate::llm::DirectProviderCatalogEntry;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    /// An OpenRouter-shaped entry: a cloud vendor that publishes `fireworks/ember-1`
    /// at 1M, and whose flat window is the (smaller) default it was created with.
    fn openrouter() -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: "openrouter".into(),
            label: Some("OpenRouter".into()),
            base_url: "https://openrouter.ai/api/v1".into(),
            default_model: Some("vendor/small-1".into()),
            models: vec!["vendor/small-1".into(), "fireworks/ember-1".into()],
            context_size: Some(131_072),
            model_context_sizes: [
                ("vendor/small-1".to_string(), 131_072u32),
                ("fireworks/ember-1".to_string(), 1_048_576),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        }
    }

    /// A lab that publishes the same weights under its own bare id, which is
    /// how a re-selling provider's model is described.
    fn fireworks() -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: "fireworks-ai".into(),
            base_url: "https://api.fireworks.ai/inference/v1".into(),
            models: vec!["accounts/fireworks/models/ember-1".into()],
            model_context_sizes: [(
                "accounts/fireworks/models/ember-1".to_string(),
                1_048_576u32,
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        }
    }

    fn catalog() -> IndexedCatalog {
        IndexedCatalog::new(Arc::new(vec![openrouter(), fireworks()]))
    }

    #[test]
    fn a_cloud_providers_flat_window_yields_to_the_catalogue() {
        // The live finding of 15-12: a cloud aggregator's flat figure is the
        // default it was created with, not this model's window. The bar said
        // 1.0M and the agent compacted at 90% of 262k.
        let empty = BTreeMap::new();
        let window = resolve_context_window(
            "openrouter",
            "https://openrouter.ai/api/v1",
            "fireworks/ember-1",
            DeclaredContextWindow {
                per_model: &empty,
                provider_window: Some(262_144),
                provider_window_is_ceiling: provider_window_is_ceiling("cloud"),
            },
            &catalog(),
        );
        assert_eq!(window, Some(1_048_576));
    }

    #[test]
    fn a_local_endpoints_configured_window_beats_the_catalogue() {
        // A llama.cpp started with `-c 450000` holds 450k whatever the weights
        // could: it is the real ceiling of that server.
        let empty = BTreeMap::new();
        let window = resolve_context_window(
            "local",
            "http://192.168.1.9:8080/v1",
            "fireworks/ember-1",
            DeclaredContextWindow {
                per_model: &empty,
                provider_window: Some(450_000),
                provider_window_is_ceiling: provider_window_is_ceiling("lan"),
            },
            &catalog(),
        );
        assert_eq!(window, Some(450_000));
    }

    #[test]
    fn the_persons_per_model_figure_is_the_first_word() {
        let mut declared = BTreeMap::new();
        declared.insert("fireworks/ember-1".to_string(), 200_000u32);
        let window = resolve_context_window(
            "openrouter",
            "https://openrouter.ai/api/v1",
            "fireworks/ember-1",
            DeclaredContextWindow {
                per_model: &declared,
                provider_window: Some(262_144),
                provider_window_is_ceiling: provider_window_is_ceiling("cloud"),
            },
            &catalog(),
        );
        assert_eq!(window, Some(200_000));
    }

    #[test]
    fn a_model_nobody_describes_keeps_the_flat_figure() {
        let empty = BTreeMap::new();
        let window = resolve_context_window(
            "openrouter",
            "https://openrouter.ai/api/v1",
            "vendor/unknown-9",
            DeclaredContextWindow {
                per_model: &empty,
                provider_window: Some(262_144),
                provider_window_is_ceiling: provider_window_is_ceiling("cloud"),
            },
            &catalog(),
        );
        assert_eq!(window, Some(262_144));
    }

    #[test]
    fn a_resold_model_takes_the_window_its_lab_publishes() {
        // Not in the aggregator's own table, and the flat figure says nothing:
        // the lab that publishes the weights is the answer.
        let mut entry = openrouter();
        entry.model_context_sizes.remove("fireworks/ember-1");
        let catalog = IndexedCatalog::new(Arc::new(vec![entry, fireworks()]));
        let empty = BTreeMap::new();
        let window = resolve_context_window(
            "openrouter",
            "https://openrouter.ai/api/v1",
            "fireworks/ember-1",
            DeclaredContextWindow {
                per_model: &empty,
                provider_window: Some(262_144),
                provider_window_is_ceiling: provider_window_is_ceiling("cloud"),
            },
            &catalog,
        );
        assert_eq!(window, Some(1_048_576));
    }
}
