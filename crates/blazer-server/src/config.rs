//! blazer-server configuration (loaded from TOML).

use anyhow::{Context, Result};
use blazer_common::llm::load_direct_provider_catalog_shared;
use blazer_common::{
    auth_lookup_namespaces, expand_env_placeholders, load_dotenv_for_path, ClientSurface,
    PromptWorkload,
};
use blazer_core::{UserAgentGenerationConfig, UserAgentProfile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,

    #[serde(default)]
    pub llm: LlmConfig,

    #[serde(default)]
    pub backend: BackendConfig,

    #[serde(default)]
    pub providers: BTreeMap<String, LlmConfig>,

    #[serde(default)]
    pub storage: StorageConfig,

    #[serde(default)]
    pub agent: AgentConfig,

    #[serde(default)]
    pub tools: ToolsConfig,

    /// `[sandbox]` — the places this server opens to the cage its own agents
    /// run commands in (lote 226). The web chat has no shell of its own; a
    /// coder job does, and its build wrapper may need a lock outside the repo.
    #[serde(default)]
    pub sandbox: SandboxConfig,

    /// Deep Research feature config (§B6 of the deep-research spec). All
    /// helper roles default to "session" — the session's own provider/model —
    /// so a local-model user configures nothing.
    #[serde(default)]
    pub research: ResearchConfig,

    /// Large-PDF conversion (spec 2026-07-28, §5): page chunking, how many
    /// chunks go to the OCR at once, and the deadline for one chunk.
    #[serde(default)]
    pub pdf: PdfConfig,

    /// User-defined agent profiles. Key = profile name.
    /// After parsing, merged into `agent.generation.profiles`.
    #[serde(default)]
    pub agents: BTreeMap<String, UserAgentProfile>,

    /// `[chatgpt]` — which sign-in path this server's subscription uses.
    #[serde(default)]
    pub chatgpt: ChatgptConfig,

    #[serde(skip)]
    config_dir: Option<PathBuf>,
}

/// `[chatgpt] signin = "codex" | "official"` on the server side.
///
/// Same two paths as the TUI's `[chatgpt]` table and the same rule: the file
/// wins, then the credential, then `chatgpt_oauth::DEFAULT_SIGN_IN`. Absent is
/// not a third value.
///
/// The server cannot run the official browser flow — the callback must be
/// `127.0.0.1` on the machine with the browser, which a server on another box
/// is not — so on this side `official` changes where the credential comes from:
/// a login pushed from the laptop (`blazer chatgpt push-login <server>`), not a
/// code typed into a page.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ChatgptConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signin: Option<String>,
}

// ---------------------------------------------------------------------------

/// Knobs for converting PDFs a chunk at a time (spec 2026-07-28, §5).
///
/// Defaults matter more than the knobs: 50 pages sits safely under the suspected
/// 100-page glmocr limit, three chunks at once keeps glmocr and RAM calm, and 25
/// seconds is enough for a 50-page chunk — the number the whole-document path
/// used to spend on a 3,200-page manual.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PdfConfig {
    #[serde(default = "PdfConfig::default_chunk_pages")]
    pub chunk_pages: usize,
    #[serde(default = "PdfConfig::default_ocr_concurrency")]
    pub ocr_concurrency: usize,
    #[serde(default = "PdfConfig::default_per_chunk_timeout_secs")]
    pub per_chunk_timeout_secs: u64,
}

impl PdfConfig {
    fn default_chunk_pages() -> usize {
        50
    }
    fn default_ocr_concurrency() -> usize {
        3
    }
    fn default_per_chunk_timeout_secs() -> u64 {
        25
    }
}

impl Default for PdfConfig {
    fn default() -> Self {
        Self {
            chunk_pages: Self::default_chunk_pages(),
            ocr_concurrency: Self::default_ocr_concurrency(),
            per_chunk_timeout_secs: Self::default_per_chunk_timeout_secs(),
        }
    }
}

/// `[sandbox]` on the server: what its own agent runs (a coder job's shell,
/// which is the only one that has one) may write beyond its checkout.
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct SandboxConfig {
    /// The places the `auto` jail mounts read-write, besides the workspace and
    /// the toolchain caches (lote 226). Absolute paths; `~`, `/` and every key
    /// store are refused when the list is read
    /// ([`blazer_common::sandbox::valid_jail_writable_path`]).
    #[serde(default)]
    pub writable_paths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct ToolsConfig {
    /// Inline Exa API key. Prefer `exa_api_key_env` for real deployments.
    #[serde(default)]
    pub exa_api_key: Option<String>,
    /// Env var name whose value is the Exa API key.
    #[serde(default)]
    pub exa_api_key_env: Option<String>,
    #[serde(default)]
    pub parallel_api_key: Option<String>,
    #[serde(default)]
    pub parallel_api_key_env: Option<String>,
    #[serde(default)]
    pub tavily_api_key: Option<String>,
    #[serde(default)]
    pub tavily_api_key_env: Option<String>,
    /// Which tier to buy from each provider, by provider id
    /// (`parallel = "turbo"`). The tier is money, not taste: Parallel's turbo
    /// is $1 per thousand against advanced's $5, so on a fixed monthly
    /// allowance the word decides how many searches exist. Unset takes each
    /// adapter's cheap default.
    #[serde(default)]
    pub search_tiers: std::collections::BTreeMap<String, String>,
    /// Order in which to spend the search allowances.
    ///
    /// Not sorted by the size of each free tier, because a chain that falls
    /// through spends them all anyway — this is which one to prefer while
    /// several still have credit. Parallel leads on merit: it scored highest in
    /// the Artificial Analysis search index, answers a whole batch in one
    /// request, and ranks against the goal server-side, which saves the
    /// separate filter inference the other providers need.
    #[serde(default)]
    pub search_order: Option<Vec<String>>,
    /// Zone A toggles for the web tools themselves (§A3 of the deep-research
    /// spec). Global — every surface's web_search/web_fetch honors these.
    #[serde(default)]
    pub web: ToolsWebConfig,
}

/// `[tools.web]` — Zone A config for `web_search` / `web_fetch`.
///
/// All defaults keep today's behavior (legacy mode): the filter pass off and
/// `web_fetch` returning content in context. Deep Research runs force these
/// on for the run without changing the global config.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolsWebConfig {
    /// When true (and the merged result set exceeds `filter_min_results`),
    /// a helper call to the `web_filter` workload ranks the search results
    /// down to `filter_keep` before they enter the agent context.
    #[serde(default)]
    pub search_filter_enabled: bool,
    /// Merged result count that triggers the filter pass.
    #[serde(default = "ToolsWebConfig::default_filter_min_results")]
    pub filter_min_results: usize,
    /// Number of results the filter keeps.
    #[serde(default = "ToolsWebConfig::default_filter_keep")]
    pub filter_keep: usize,
    /// `"context"` (legacy) | `"auto"` (to-file over ~8K chars) | `"file"`.
    #[serde(default = "ToolsWebConfig::default_fetch_mode")]
    pub fetch_mode: String,
}

impl ToolsWebConfig {
    fn default_filter_min_results() -> usize {
        8
    }
    fn default_filter_keep() -> usize {
        8
    }
    fn default_fetch_mode() -> String {
        "context".into()
    }
}

impl Default for ToolsWebConfig {
    fn default() -> Self {
        Self {
            search_filter_enabled: false,
            filter_min_results: Self::default_filter_min_results(),
            filter_keep: Self::default_filter_keep(),
            fetch_mode: Self::default_fetch_mode(),
        }
    }
}

// ---------------------------------------------------------------------------

/// `[research]` — Deep Research budgets and helper roles (§B6).
///
/// Helper role values are model specs resolved at run time: `"session"`
/// (default) = the session's own provider/model; `"provider_id"` = that
/// provider's default model; `"provider_id/model"` = a specific model.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ResearchConfig {
    /// Query planning (feature-only specialist).
    #[serde(default = "ResearchConfig::default_role")]
    pub searcher_model: String,
    /// Snapshot compaction + final curation.
    #[serde(default = "ResearchConfig::default_role")]
    pub curator_model: String,
    /// Coverage critique.
    #[serde(default = "ResearchConfig::default_role")]
    pub reviewer_model: String,
    /// false = precision→economy switch (skip the reviewer).
    #[serde(default = "ResearchConfig::default_reviewer_enabled")]
    pub reviewer_enabled: bool,
    /// Hard cap on tool calls per run.
    #[serde(default = "ResearchConfig::default_max_tool_calls")]
    pub max_tool_calls: usize,
    /// Hard cap on searches per sub-question.
    #[serde(default = "ResearchConfig::default_max_searches_per_topic")]
    pub max_searches_per_topic: usize,
    /// Assembled-prompt % of the model's context that triggers compaction.
    #[serde(default = "ResearchConfig::default_snapshot_context_pct")]
    pub snapshot_context_pct: u32,
    /// TTL (hours) for run-dir ephemerals (pages/log/evidence/state).
    #[serde(default = "ResearchConfig::default_retention_hours")]
    pub retention_hours: u64,
}

impl ResearchConfig {
    fn default_role() -> String {
        "session".into()
    }
    fn default_reviewer_enabled() -> bool {
        true
    }
    fn default_max_tool_calls() -> usize {
        40
    }
    fn default_max_searches_per_topic() -> usize {
        5
    }
    fn default_snapshot_context_pct() -> u32 {
        85
    }
    fn default_retention_hours() -> u64 {
        24
    }
}

impl Default for ResearchConfig {
    fn default() -> Self {
        Self {
            searcher_model: Self::default_role(),
            curator_model: Self::default_role(),
            reviewer_model: Self::default_role(),
            reviewer_enabled: Self::default_reviewer_enabled(),
            max_tool_calls: Self::default_max_tool_calls(),
            max_searches_per_topic: Self::default_max_searches_per_topic(),
            snapshot_context_pct: Self::default_snapshot_context_pct(),
            retention_hours: Self::default_retention_hours(),
        }
    }
}

/// Resolve the Exa key with precedence: a runtime-stored key (from `AuthStore`)
/// wins, then the `ToolsConfig` inline/env value, then `None`. Blank values are
/// treated as unset at every layer. Pure — unit-tested.
pub fn pick_exa_key(stored: Option<String>, tools: &ToolsConfig) -> Option<String> {
    stored
        .filter(|value| !value.trim().is_empty())
        .or_else(|| tools.resolved_exa_api_key())
}

/// The default order: Parallel, then Exa, then Tavily. See `search_order`.
pub const DEFAULT_SEARCH_ORDER: [blazer_core::tools::web::SearchProvider; 3] = [
    blazer_core::tools::web::SearchProvider::Parallel,
    blazer_core::tools::web::SearchProvider::Exa,
    blazer_core::tools::web::SearchProvider::Tavily,
];

impl ToolsConfig {
    /// The configured chain, or the default when unset. Names we do not know
    /// are dropped with a warning rather than failing the whole config — a
    /// typo in one entry should not take down search entirely.
    pub fn search_order(&self) -> Vec<blazer_core::tools::web::SearchProvider> {
        let Some(names) = self.search_order.as_ref().filter(|list| !list.is_empty()) else {
            return DEFAULT_SEARCH_ORDER.to_vec();
        };
        let mut order = Vec::new();
        for name in names {
            match blazer_core::tools::web::SearchProvider::parse(name) {
                Some(provider) if !order.contains(&provider) => order.push(provider),
                Some(_) => {}
                None => tracing::warn!(
                    name = %name,
                    "unknown search provider in [tools] search_order; ignoring it"
                ),
            }
        }
        if order.is_empty() {
            return DEFAULT_SEARCH_ORDER.to_vec();
        }
        order
    }

    /// The configured tier for this provider, if any.
    pub fn search_tier(&self, provider: blazer_core::tools::web::SearchProvider) -> Option<&str> {
        self.search_tiers
            .get(provider.id())
            .map(String::as_str)
            .map(str::trim)
            .filter(|tier| !tier.is_empty())
    }

    /// This provider's key from the config file: inline first, then the named
    /// env var. Blank counts as unset at every layer.
    pub fn configured_search_key(
        &self,
        provider: blazer_core::tools::web::SearchProvider,
    ) -> Option<String> {
        use blazer_core::tools::web::SearchProvider;
        let (inline, env) = match provider {
            SearchProvider::Exa => (&self.exa_api_key, &self.exa_api_key_env),
            SearchProvider::Parallel => (&self.parallel_api_key, &self.parallel_api_key_env),
            SearchProvider::Tavily => (&self.tavily_api_key, &self.tavily_api_key_env),
        };
        inline.clone().filter(|v| !v.trim().is_empty()).or_else(|| {
            env.as_ref()
                .and_then(|name| std::env::var(name).ok())
                .filter(|v| !v.trim().is_empty())
        })
    }

    pub fn resolved_exa_api_key(&self) -> Option<String> {
        self.exa_api_key
            .clone()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                self.exa_api_key_env
                    .as_ref()
                    .and_then(|name| std::env::var(name).ok())
                    .filter(|v| !v.trim().is_empty())
            })
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    /// Directory to serve as the web UI (SPA). Defaults to "web/build".
    /// Set to empty string or omit to disable static file serving.
    #[serde(default)]
    pub web_dir: Option<String>,
    /// Origins allowed to call the API from a browser other than this one.
    /// Empty by default, and that is the right value in production: the web UI
    /// is served from the same origin and needs no CORS. Fill it with the
    /// origin of the Vite dev server (`http://localhost:5173`) while working on
    /// `web/`. A wrong entry costs a broken dev session, not an open door.
    #[serde(default)]
    pub cors_allowed_origins: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            // Only this machine: until somebody creates the admin account, whoever
            // reaches the port can. Opening it to the network is a decision.
            host: "127.0.0.1".into(),
            port: 8080,
            web_dir: None, // defaults to "web/build" in main.rs
            cors_allowed_origins: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderSource {
    Local,
    Lan,
    Cloud,
}

impl Default for ProviderSource {
    fn default() -> Self {
        Self::Local
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LlmConfig {
    /// Human-friendly label surfaced to UIs.
    #[serde(default)]
    pub label: Option<String>,
    /// Whether this provider may be used at all. `None`/`true` is on, which is
    /// what every file written before this field existed says; `false` keeps
    /// the key, the models and every other setting and only removes the
    /// provider from what the server will choose (lote 163).
    ///
    /// Same shape as `preserve_reasoning` below, and for the same reason: the
    /// absent value has to keep meaning what it always meant.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Backend: "llamacpp" | "openai_compat" | "lmstudio" | "ollama" | "vllm" | "sglang"
    #[serde(default = "LlmConfig::default_provider")]
    pub provider: String,
    /// Where this endpoint lives from the app point of view.
    #[serde(default)]
    pub source: ProviderSource,
    /// Seconds to wait for the first byte of a stream. `None` takes the
    /// default for `source` (see `blazer_common::stream_guard`). A local model
    /// reading a huge prompt may need more.
    #[serde(default)]
    pub first_byte_timeout_secs: Option<u64>,
    /// Longest silence, in seconds, between two chunks of a stream that has
    /// started. `None` takes the default for `source`.
    #[serde(default)]
    pub silence_timeout_secs: Option<u64>,
    /// Base URL (see blazer_common::llm::ProviderConfig for format)
    pub base_url: String,
    /// Model name — required for OpenAI-compat providers, ignored by llama.cpp
    #[serde(default)]
    pub model_name: Option<String>,
    /// Optional set of advertised models for UI pickers.
    #[serde(default)]
    pub models: Vec<String>,
    /// Models the user explicitly deleted. `refresh_models` must not merge
    /// these back in from the live `/v1/models` list (the "deleted models
    /// reappear" bug); explicitly re-adding a model clears it from here.
    #[serde(default)]
    pub removed_models: Vec<String>,
    /// Model ids the person added by hand (typed in the custom-model field),
    /// not read from the provider's own `/v1/models`. A cloud refresh keeps
    /// these even when the provider stops publishing them: what goes is only
    /// what the provider no longer publishes **and** nobody wrote by hand
    /// (13-12, lote 34's ficha reversed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_models: Vec<String>,
    /// Per-model context windows, when a provider exposes mixed limits.
    #[serde(default)]
    pub model_context_sizes: BTreeMap<String, u32>,
    /// Per-model maximum output tokens, keyed by model id. Holds the user's
    /// per-model overrides (persisted to providers.json via
    /// `set_model_output_tokens`) and, gap-filled, the models.dev
    /// `limit.output` catalog values — same pattern as `model_context_sizes`.
    /// Wins over the provider-level `max_tokens` below.
    #[serde(default)]
    pub model_output_tokens: BTreeMap<String, u32>,
    /// Per-model vision capability, when a provider exposes mixed modalities.
    #[serde(default)]
    pub model_vision_support: BTreeMap<String, bool>,
    /// What every model of this provider accepts as input ("text", "image",
    /// "audio", "video"), for providers the catalogue does not know: PrimaLabs
    /// is `["text", "image", "video"]` (no audio, measured 2026-09-27).
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
    /// Per-model input modalities from the catalogue; wins over the above.
    #[serde(default)]
    pub model_input_modalities: BTreeMap<String, Vec<String>>,
    /// Per-model output modalities: what each model produces, from models.dev
    /// `modalities.output` or, for a model the catalogue has never seen, from
    /// the provider's own `/models` (OpenRouter's
    /// `architecture.output_modalities`). The fact `model_kind_with_catalog`
    /// reads when nobody else states a kind, so an image generator that is
    /// only declared by its provider stops being offered for chat.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_output_modalities: BTreeMap<String, Vec<String>>,
    /// Per-model reasoning support from the catalogue (models.dev `reasoning`).
    /// Display only: what the model picker lists as a capability.
    #[serde(default)]
    pub model_reasoning_support: BTreeMap<String, bool>,
    /// Optional inline API key. Prefer `api_key_env` for real deployments.
    #[serde(default)]
    pub api_key: Option<String>,
    /// Optional env var name used to resolve the API key at startup/runtime.
    #[serde(default)]
    pub api_key_env: Option<String>,
    pub context_size: u32,
    /// `None`/omitted means nothing declared a provider-wide temperature —
    /// the request then omits it unless a per-model value or the family
    /// table (`blazer_common::llm::resolve_sampling`) fills the gap. Also
    /// `None` when this is exactly the old baked-in 0.2/0.95/`<|im_end|>`
    /// triple every provider used to get regardless of what it actually
    /// was — see `LlmConfig::sampling_for_active_model`.
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Provider-level output-token cap (maxTokens). `None`/omitted means the
    /// provider declares none — the request then omits `max_tokens` unless a
    /// per-model value (user override or models.dev) wins above it. No floor.
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub stop_sequences: Vec<String>,
    /// Ceiling for the image bytes one request may carry, before base64.
    /// `None` uses blazer_common's default. Persisted to providers.json as
    /// `maxRequestImageBytes`.
    #[serde(default)]
    pub max_request_image_bytes: Option<u64>,
    /// llama-server slot positions reserved for CONVERSATIONS (`id_slot`).
    ///
    /// llama.cpp serves `-np N` slots and hands each request the least
    /// recently used one, which is what flattened an agent's 43k cache with a
    /// stray 735-token request on 2026-11-27. Listing slots here makes a
    /// conversation come back to its own KV cache instead.
    ///
    /// Empty (the default) means "nothing reserved": every request leaves
    /// `id_slot` out and llama.cpp chooses, exactly as before. A provider that
    /// is not llama.cpp ignores this.
    #[serde(default)]
    pub agent_slots: Vec<u32>,
    /// The slot that takes everything which is NOT a conversation: titles,
    /// recaps, the web filter, any one-shot call. Optional; without it those
    /// requests compete with the conversations for a slot, as they did before.
    #[serde(default)]
    pub aux_slot: Option<u32>,
    /// Write the KV cache of a conversation that leaves its slot to disk, so
    /// coming back does not re-read 100k tokens (~61 s measured, against ~3 s
    /// to save and ~3 s to restore).
    #[serde(default)]
    pub slot_cache_to_disk: bool,
    /// Ceiling for those files on disk, in GB. Oldest go first. `None` takes
    /// [`DEFAULT_SLOT_CACHE_MAX_GB`] (10): a 100k-token cache is roughly
    /// 2.8 GB, so ten is disk for a handful of conversations.
    #[serde(default)]
    pub slot_cache_max_gb: Option<u32>,
    /// Per-model temperature override, keyed by model id. Beats the
    /// provider-wide `temperature` above — same per-model pattern as
    /// `model_output_tokens`.
    #[serde(default)]
    pub model_temperatures: BTreeMap<String, f32>,
    /// Per-model top_p override, keyed by model id. Same pattern as
    /// `model_temperatures`.
    #[serde(default)]
    pub model_top_p: BTreeMap<String, f32>,
    /// Every sampling knob this provider's models take, keyed by model id and
    /// split by mode (`thinking`/`plain`, or a shared block that answers for
    /// both). Persisted to providers.json as `modelSampling`; in the TOML it is
    /// `model_sampling`. This is the layer that makes a local model fully
    /// configurable without a rebuild — see
    /// `blazer_common::sampling::resolve_turn_sampling` for where it sits.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_sampling: BTreeMap<String, blazer_common::sampling::ModelSampling>,
    /// Models with a name of their own that point at a real one and add fields
    /// to its requests — `model_variants` here, `modelVariants` in
    /// providers.json. A variant is a model of this provider in every list the
    /// surfaces read, inherits every per-model value from the model it names,
    /// and the request carries THAT id plus its `body`. See
    /// `blazer_common::variants`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_variants: BTreeMap<String, blazer_common::variants::ModelVariant>,
    /// Per-model stop sequences, keyed by model id. Beats the provider-wide
    /// `stop_sequences` above. No family-table fallback for this one — only
    /// per model, only when set.
    #[serde(default)]
    pub model_stop_sequences: BTreeMap<String, Vec<String>>,
    /// Per-model reasoning effort ("low", "medium", "high", "none", ...), keyed
    /// by model id. A single provider (e.g. OpenRouter) hosts many models with
    /// wildly different reasoning-effort support, so this mirrors
    /// `model_context_sizes` rather than being one flat provider-wide value.
    #[serde(default)]
    pub model_reasoning_efforts: BTreeMap<String, String>,
    /// Whether prior-turn reasoning is sent back to this provider on the next
    /// request (signed Anthropic thinking blocks, encrypted Responses items,
    /// `reasoning_content` on Chat Completions). Default ON (`None` = on):
    /// the toggle governs cost, and the default is the mode that makes the
    /// round-trip work. One hard exception: on Anthropic with native tools it
    /// is NOT a toggle — off means the API refuses the turn, so the blocks
    /// travel regardless (with a warning).
    #[serde(default)]
    pub preserve_reasoning: Option<bool>,
    /// Set true for vision-capable models (GLM-4V, Gemma3n, Qwen-VL…)
    #[serde(default)]
    pub vision_supported: bool,
    /// Provider-level tool-calling mode: "text" (default) | "native" | "auto".
    /// Parsed leniently — an unknown value degrades to "text", never breaks load.
    #[serde(default)]
    pub tool_mode: Option<String>,
    /// Per-model tool-calling mode overrides, keyed by model id (same pattern
    /// as `model_reasoning_efforts`). Values: "text" | "native" | "auto".
    #[serde(default)]
    pub model_tool_modes: BTreeMap<String, String>,
    /// Per-model native tool-call capability, gap-filled from the models.dev
    /// catalog (`tool_call` flag). Only consulted when the mode is "auto".
    #[serde(default)]
    pub model_tool_call: BTreeMap<String, bool>,
    /// Where a model's per-model metadata above actually came from, when it
    /// was gap-filled from a DIFFERENT catalog entry — e.g. PrimaLabs isn't
    /// in models.dev at all, so its MiMo model's context/vision here were
    /// resolved from xiaomi's own `mimo-v2.6-pro` entry
    /// (`blazer_common::models_dev::find_model_origin`). `"xiaomi/mimo-v2.6-pro"`.
    /// Empty for a model whose data came from its own provider's catalog
    /// entry, or from nowhere at all.
    #[serde(default)]
    pub model_metadata_source: BTreeMap<String, String>,
    /// Hand-written facts per model, the user's layer over the catalogue.
    /// Persisted to providers.json in this shape; every field absent means
    /// "not set here" and resolution falls through.
    #[serde(default)]
    pub model_overrides: BTreeMap<String, blazer_common::llm::ModelOverride>,
    /// Raw LLM options, provider channel (apiKey, baseURL, organization, headers, body…).
    /// Lowered per dialect by blazer_common::provider_options::ConfigProviderOptionsV1.
    #[serde(default)]
    pub provider_options: BTreeMap<String, toml::Value>,
    /// Raw per-request LLM params (request channel). Same lowering.
    #[serde(default)]
    pub request_options: BTreeMap<String, toml::Value>,
}

impl LlmConfig {
    fn default_provider() -> String {
        "llamacpp".into()
    }

    /// Whether this provider is on. Absent — and an explicit `true` — mean on;
    /// only `Some(false)` switches it off.
    pub fn is_enabled(&self) -> bool {
        self.enabled != Some(false)
    }

    pub fn resolved_api_key(&self) -> Option<String> {
        self.api_key
            .clone()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                self.api_key_env
                    .as_ref()
                    .and_then(|name| std::env::var(name).ok())
                    .filter(|value| !value.trim().is_empty())
            })
    }

    pub fn advertised_models(&self) -> Vec<String> {
        if self.models.is_empty() && self.model_variants.is_empty() {
            return vec![];
        }
        // A variant is a model of this provider: every list a surface reads —
        // the pickers, `/api/backend`, the model metadata — goes through here.
        let mut models = blazer_common::variants::models_with_variants(
            &self.models,
            &self.model_variants,
        );
        if let Some(current) = self
            .model_name
            .clone()
            .filter(|value| !value.trim().is_empty())
        {
            if let Some(existing) = models.iter().position(|value| value == &current) {
                if existing != 0 {
                    models.swap(0, existing);
                }
            } else {
                models.insert(0, current);
            }
        }
        models
    }

    /// The model whose per-model data answers for `model`: a variant borrows
    /// everything from the model it points at, so every lookup below runs on
    /// this one.
    fn base_model<'a>(&'a self, model: &'a str) -> &'a str {
        blazer_common::variants::base_model(&self.model_variants, model)
    }

    /// One per-model value, resolved the way inheritance needs it: the entry of
    /// `model` itself when a hand-written map names it, else the entry of the
    /// model a variant points at.
    fn model_value<T: Clone>(&self, values: &BTreeMap<String, T>, model: &str) -> Option<T> {
        let model = model.trim();
        let found = Self::lookup_model_value(values, model);
        if found.is_some() {
            return found;
        }
        let base = self.base_model(model);
        (base != model)
            .then(|| Self::lookup_model_value(values, base))
            .flatten()
    }

    /// A per-model map with a line for every card too, so a surface that reads
    /// the map finds under the card's name what the card inherits.
    pub fn with_cards<T: Clone>(&self, values: &BTreeMap<String, T>) -> BTreeMap<String, T> {
        let mut all = values.clone();
        for id in self.model_variants.keys() {
            if let Some(value) = self.model_value(values, id) {
                all.entry(id.clone()).or_insert(value);
            }
        }
        all
    }

    pub fn context_size_for_active_model(&self) -> u32 {
        let Some(model) = self
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return self.context_size;
        };

        if let Some(size) =
            self.model_value(&self.model_context_sizes, model).filter(|size| *size > 0)
        {
            return size;
        }

        self.context_size
    }

    /// The context window of this provider's active model, through the ONE
    /// chain every surface shares (`blazer_common::models_dev::resolve_context_window`):
    /// what the person declared for the model, the provider's own window when
    /// it is a real ceiling (a local endpoint's `-c`), models.dev, and the flat
    /// figure as the last word.
    ///
    /// This is the number an agent is built with. `context_size_for_active_model`
    /// above stays the *declared* pair (map, else flat) — that is what the
    /// state view publishes as «the provider's figure», and it answers a
    /// different question: a cloud aggregator's flat 262k is not the 1M window
    /// of a model it re-serves. Using it for the agent is how a session painted
    /// «98.3k/1.0M» while compacting at 90% of 262k (live, 15-12).
    pub fn context_window_tokens_for_active_model(&self, provider_id: &str) -> usize {
        let model = self.model_name.as_deref().unwrap_or_default();
        let catalog = blazer_common::cost::models_dev_catalog();
        self.context_window_tokens_for(provider_id, model, &catalog)
    }

    /// [`Self::context_window_tokens_for_active_model`] for one model, against
    /// a catalogue the caller already holds — which is how a test pins the
    /// answer without depending on whose `~/.blazer/models.json` is on disk.
    pub fn context_window_tokens_for(
        &self,
        provider_id: &str,
        model: &str,
        catalog: &blazer_common::models_dev::IndexedCatalog,
    ) -> usize {
        // A variant is the same weights under another name: its window is the
        // one of the model it points at.
        let model = self.base_model(model.trim());
        let declared = blazer_common::models_dev::DeclaredContextWindow {
            per_model: &self.model_context_sizes,
            provider_window: Some(self.context_size),
            provider_window_is_ceiling:
                blazer_common::models_dev::provider_window_is_ceiling(self.source.as_str()),
        };
        blazer_common::models_dev::resolve_context_window(
            provider_id,
            &self.base_url,
            model,
            declared,
            catalog,
        )
        .unwrap_or(blazer_common::llm::DEFAULT_CONTEXT_WINDOW_TOKENS as usize)
    }

    /// Effective kind of one model: user override > catalogue modalities
    /// (output, and an audio-only input for a transcription model) > what the
    /// provider itself declares > chat. Never inferred from the model id.
    pub fn model_kind(&self, provider_id: &str, model: &str) -> blazer_common::llm::ModelKind {
        let catalog = blazer_common::cost::models_dev_catalog();
        self.model_kind_with_catalog(provider_id, model, &catalog)
    }

    /// The kind somebody actually stated for `model`, or `None` when nobody
    /// describes it (lote 195).
    ///
    /// `model_kind` answers `Chat` for those, and must keep doing it: a chat
    /// list that dropped every model newer than the catalogue would hide the
    /// one the person just added. But «chat because nothing said otherwise» and
    /// «chat because somebody said so» are different answers, and the picker
    /// has to tell them apart to mark the first one «unknown type» instead of
    /// quietly presenting a guess as a fact.
    pub fn known_model_kind(
        &self,
        provider_id: &str,
        model: &str,
    ) -> Option<blazer_common::llm::ModelKind> {
        let catalog = blazer_common::cost::models_dev_catalog();
        self.known_model_kind_with_catalog(provider_id, model, &catalog)
    }

    fn model_kind_with_catalog(
        &self,
        provider_id: &str,
        model: &str,
        catalog: &blazer_common::models_dev::IndexedCatalog,
    ) -> blazer_common::llm::ModelKind {
        self.known_model_kind_with_catalog(provider_id, model, catalog)
            .unwrap_or(blazer_common::llm::ModelKind::Chat)
    }

    fn known_model_kind_with_catalog(
        &self,
        provider_id: &str,
        model: &str,
        catalog: &blazer_common::models_dev::IndexedCatalog,
    ) -> Option<blazer_common::llm::ModelKind> {
        // `qwen4-35b-a3b+lora` is a chat model because `qwen4-35b-a3b` is: the
        // catalogue describes the weight, and a variant is that weight with
        // something switched on.
        let model = self.base_model(model);
        let resolved = blazer_common::models_dev::resolve_model_kind_indexed(
            provider_id,
            &self.base_url,
            model,
            &self.model_overrides,
            catalog.entries(),
            catalog.index(),
        );
        // The two sources that state a kind rather than fall back to «chat»:
        // the person's own word and the catalogue's `modalities.output`. The
        // catalogue answer that only says «it's listed» has no opinion to
        // offer, and the provider's declaration below is better evidence.
        if resolved.source.kind != blazer_common::llm::ModelMetadataSourceKind::Default {
            return resolved.value;
        }
        // The hole this fills: OpenRouter re-serves models models.dev has
        // never seen (nano-banana-3, 08-12), and every one of them used to
        // arrive as a chat model, image generators included. Its declaration
        // carries both sides, and a model whose only declared input is audio
        // while its output is text is a transcription model: a whisper
        // produces text, and «text out» alone offered it to talk.
        let inputs = self.model_value(&self.model_input_modalities, model);
        let outputs = self.model_value(&self.model_output_modalities, model);
        // `None` here is the honest answer for a model nobody describes, and
        // the caller turns it into `Chat` when a list needs a kind. A model
        // that declared anything at all is not undescribed: «text in, text out»
        // is the normal chat case and `from_declared_modalities` rightly
        // announces nothing for it — but it did say something, and saying
        // «unknown» over it would badge every model that chats.
        let declared = |list: &Option<Vec<String>>| list.as_ref().is_some_and(|names| !names.is_empty());
        if !declared(&inputs) && !declared(&outputs) {
            return None;
        }
        Some(
            blazer_common::llm::ModelKind::from_declared_modalities(
                inputs.as_deref(),
                outputs.as_deref(),
            )
            .unwrap_or(blazer_common::llm::ModelKind::Chat),
        )
    }

    /// Every advertised model with its effective kind, for the model picker.
    pub fn model_types(
        &self,
        provider_id: &str,
    ) -> BTreeMap<String, blazer_common::llm::ModelKind> {
        let catalog = blazer_common::cost::models_dev_catalog();
        self.model_types_with_catalog(provider_id, &catalog)
    }

    /// `model_types`, `chat_models` and the ids nobody describes for one
    /// provider, in a single pass.
    ///
    /// All three walk the same advertised models and ask the same question of
    /// each, so answering them separately resolved every model twice — with two
    /// catalog lookups, on every `/api/backend`, for every provider.
    ///
    /// The untyped ones stay in `chat_models`: hiding a model that probably
    /// chats is worse than offering a marked guess (encargo 195). They are the
    /// ones the pickers badge instead of pretending to know.
    pub fn model_types_and_chat_models(
        &self,
        provider_id: &str,
    ) -> (
        BTreeMap<String, blazer_common::llm::ModelKind>,
        Vec<String>,
        Vec<String>,
    ) {
        let catalog = blazer_common::cost::models_dev_catalog();
        self.model_types_and_chat_models_with_catalog(provider_id, &catalog)
    }

    fn model_types_and_chat_models_with_catalog(
        &self,
        provider_id: &str,
        catalog: &blazer_common::models_dev::IndexedCatalog,
    ) -> (
        BTreeMap<String, blazer_common::llm::ModelKind>,
        Vec<String>,
        Vec<String>,
    ) {
        let mut types = BTreeMap::new();
        let mut chat = Vec::new();
        let mut untyped = Vec::new();
        for model in self.advertised_models() {
            match self.known_model_kind_with_catalog(provider_id, &model, catalog) {
                Some(kind) => {
                    if kind == blazer_common::llm::ModelKind::Chat {
                        chat.push(model.clone());
                    }
                    types.insert(model, kind);
                }
                None => {
                    chat.push(model.clone());
                    untyped.push(model.clone());
                    types.insert(model, blazer_common::llm::ModelKind::Chat);
                }
            }
        }
        (types, chat, untyped)
    }

    fn model_types_with_catalog(
        &self,
        provider_id: &str,
        catalog: &blazer_common::models_dev::IndexedCatalog,
    ) -> BTreeMap<String, blazer_common::llm::ModelKind> {
        self.advertised_models()
            .into_iter()
            .map(|model| {
                let kind = self.model_kind_with_catalog(provider_id, &model, catalog);
                (model, kind)
            })
            .collect()
    }

    /// The subset of `models` that may be picked as a chat model. `models`
    /// itself keeps every id because other routes (vision, embeddings) need
    /// them; chat surfaces read this one.
    pub fn chat_models(&self, provider_id: &str) -> Vec<String> {
        let catalog = blazer_common::cost::models_dev_catalog();
        self.chat_models_with_catalog(provider_id, &catalog)
    }

    fn chat_models_with_catalog(
        &self,
        provider_id: &str,
        catalog: &blazer_common::models_dev::IndexedCatalog,
    ) -> Vec<String> {
        self.advertised_models()
            .into_iter()
            .filter(|model| {
                self.model_kind_with_catalog(provider_id, model, catalog)
                    == blazer_common::llm::ModelKind::Chat
            })
            .collect()
    }

    /// One model resolved field by field, with where each value came from.
    pub fn resolved_model_metadata(
        &self,
        provider_id: &str,
        model: &str,
    ) -> blazer_common::llm::ResolvedModelMetadata {
        let catalog = blazer_common::cost::models_dev_catalog();
        // A variant inherits the whole sheet: every fact is the real model's.
        let model = self.base_model(model);
        blazer_common::models_dev::resolve_model_metadata_indexed(
            provider_id,
            &self.base_url,
            model,
            &self.model_overrides,
            catalog.entries(),
            catalog.index(),
        )
    }

    /// Max output tokens for the active model. `model_output_tokens` holds both
    /// user overrides and (gap-filled) models.dev `limit.output` values, so a
    /// per-model hit covers the two top precedence tiers; the provider-level
    /// `max_tokens` is next, and when even that is unset the result is `None` —
    /// the request then omits `max_tokens` entirely (no artificial floor).
    /// Mirrors `context_size_for_active_model`.
    pub fn max_output_tokens_for_active_model(&self) -> Option<u32> {
        let per_model = self
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .and_then(|model| self.model_value(&self.model_output_tokens, model));
        blazer_common::llm::resolve_max_output_tokens(per_model, None, self.max_tokens)
    }

    /// Resolved (temperature, top_p, top_k, stop_sequences) for the active
    /// model: provider-wide value (unless it is exactly the old baked-in
    /// 0.2/0.95/`<|im_end|>` triple, treated as never set) > family table >
    /// omitted. The single choke point both branches of `to_provider_config_for`
    /// go through — see `blazer_common::llm::resolve_sampling`. The per-model
    /// layer (`modelSampling`) is above all of this and is resolved per turn, by
    /// mode, in `model_sampling_for_active_model` + `turn_sampling`.
    pub fn sampling_for_active_model(
        &self,
    ) -> (Option<f32>, Option<f32>, Option<u32>, Vec<String>) {
        let model = self
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        blazer_common::llm::resolve_sampling(
            model,
            self.temperature,
            self.top_p,
            &self.stop_sequences,
            &self.model_stop_sequences,
        )
    }

    /// The active model's own `modelSampling` block, both modes, with the older
    /// per-model maps (`modelTemperatures`/`modelTopP`) read as the same layer:
    /// a file written before this block existed keeps meaning what it meant.
    pub fn model_sampling_for_active_model(&self) -> blazer_common::sampling::ModelSampling {
        let Some(model) = self
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return blazer_common::sampling::ModelSampling::default();
        };
        self.model_sampling_for(model)
    }

    /// The sampling block of one model, both modes, with the older per-model
    /// maps read as the same layer and a variant's own numbers laid on top of
    /// the ones it inherits.
    pub fn model_sampling_for(&self, model: &str) -> blazer_common::sampling::ModelSampling {
        let block = self
            .model_value(&self.model_sampling, model)
            .unwrap_or_default()
            .with_legacy_values(
                self.model_value(&self.model_temperatures, model),
                self.model_value(&self.model_top_p, model),
            );
        match blazer_common::variants::sampling_for(&self.model_variants, model) {
            Some(higher) => block.overlaid_by(higher),
            None => block,
        }
    }

    pub fn vision_supported_for_active_model(&self) -> bool {
        let Some(model) = self
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return self.vision_supported;
        };

        self.model_value(&self.model_vision_support, model).unwrap_or(self.vision_supported)
    }

    /// Whether the active model accepts `modality` ("audio", "video") as input:
    /// the model's catalogue entry first, then the provider-wide declaration.
    fn accepts_input_for_active_model(&self, modality: &str) -> bool {
        self.model_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .and_then(|model| self.model_value(&self.model_input_modalities, model))
            .or_else(|| self.input_modalities.clone())
            .is_some_and(|inputs| inputs.iter().any(|input| input == modality))
    }

    pub fn audio_supported_for_active_model(&self) -> bool {
        self.accepts_input_for_active_model("audio")
    }

    pub fn video_supported_for_active_model(&self) -> bool {
        self.accepts_input_for_active_model("video")
    }

    /// True when ANY advertised model (or the active one) supports vision. Used to
    /// filter the VISION-route provider picker — surfaces show only providers that
    /// can actually do vision, instead of every configured provider.
    /// What each advertised model accepts and can do, for the model picker:
    /// `vision`, `audio`, `video` (from its input modalities, or its vision
    /// flag), `tools` and `reasoning`. Models with nothing to report are left
    /// out rather than listed empty.
    ///
    /// The rule itself lives in `blazer_common::llm::capabilities_from`: the
    /// direct TUI paints its picker from the same one, so the two surfaces
    /// cannot describe one model differently (lote 190).
    pub fn model_capabilities(&self) -> BTreeMap<String, Vec<String>> {
        let mut out = BTreeMap::new();
        for model in self.advertised_models() {
            let modalities = self.model_value(&self.model_input_modalities, &model);
            let flag = |map: &BTreeMap<String, bool>| {
                self.model_value(map, &model).unwrap_or(false)
            };
            let caps = blazer_common::llm::capabilities_from(
                modalities.as_ref(),
                flag(&self.model_vision_support),
                flag(&self.model_tool_call),
                flag(&self.model_reasoning_support),
            );
            if !caps.is_empty() {
                out.insert(model, caps);
            }
        }
        out
    }

    /// The reasoning-effort ladder each model carries in this provider's config,
    /// keyed by model id — the counterpart of `model_reasoning_efforts`, which
    /// holds the chosen value. The providers store folds a catalogue ladder into
    /// `model_overrides[model].effort_values` on the way in, so this is a plain
    /// read of the config: no catalogue scan, which the snapshot cannot afford
    /// (it answers every `/api/backend`).
    pub fn model_effort_values(&self) -> BTreeMap<String, Vec<String>> {
        let mut out = BTreeMap::new();
        for (model, over) in &self.model_overrides {
            let Some(values) = over.effort_values.as_ref() else {
                continue;
            };
            if !values.is_empty() {
                out.insert(model.clone(), values.clone());
            }
        }
        out
    }

    /// The effort ladder the person wrote by hand for one model, if any.
    ///
    /// It beats what the endpoint announces about itself and what the
    /// catalogue lists: a hand-written `effortValues` in `providers.json` is a
    /// statement about a model the endpoint may describe wrong. An empty list
    /// is not a ladder, so it lets the automatic answers speak.
    pub fn manual_effort_values_for(&self, model: &str) -> Option<Vec<String>> {
        self.model_value(&self.model_effort_values(), model)
            .filter(|values| !values.is_empty())
    }

    pub fn any_model_supports_vision(&self) -> bool {
        if self.vision_supported_for_active_model() {
            return true;
        }
        self.advertised_models()
            .iter()
            .any(|m| self.model_value(&self.model_vision_support, m).unwrap_or(false))
    }

    /// Reasoning effort configured for the active model, if any — looked up in
    /// `model_reasoning_efforts` the same way `context_size_for_active_model`
    /// looks up `model_context_sizes`. `None` means "no override"; callers fall
    /// back to per-model heuristics (see `reasoning_effort_for_model`).
    pub fn reasoning_effort_for_active_model(&self) -> Option<String> {
        let model = self
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        self.model_value(&self.model_reasoning_efforts, model)
    }

    /// Effective tool-calling mode for the active model: per-model override
    /// (`model_tool_modes`) > provider default (`tool_mode`) > catalog flag
    /// under Auto > Text. Same precedence as
    /// `blazer_common::llm::resolve_tool_mode`, but reading this config's own
    /// (catalog-enriched) maps with suffix-insensitive lookup.
    pub fn tool_mode_for_active_model(&self) -> blazer_common::llm::ToolMode {
        let model = self
            .model_name
            .as_deref()
            .map(str::trim)
            .unwrap_or_default();
        self.tool_mode_for_model(model)
    }

    /// The same resolution as [`Self::tool_mode_for_active_model`], for any
    /// model this provider serves. A session may run a model that is not the
    /// server's active one, and it still needs its own effective mode.
    pub fn tool_mode_for_model(&self, model: &str) -> blazer_common::llm::ToolMode {
        use blazer_common::llm::ToolMode;
        let model = model.trim();
        let provider_default = self.tool_mode.as_deref().and_then(parse_tool_mode);
        let (model_override, catalog_flag) = if model.is_empty() {
            (None, None)
        } else {
            (
                self.model_value(&self.model_tool_modes, model)
                    .and_then(|value| parse_tool_mode(&value)),
                self.model_value(&self.model_tool_call, model),
            )
        };
        match model_override.or(provider_default) {
            Some(ToolMode::Native) => ToolMode::Native,
            Some(ToolMode::Text) => ToolMode::Text,
            // Same rule as `blazer_common::llm::resolve_tool_mode`: native
            // whenever the catalogue says so, with explicit Text as the only
            // way back to the prose protocol.
            _ if catalog_flag == Some(true) => ToolMode::Native,
            _ => ToolMode::Text,
        }
    }

    /// Which precedence rung decided [`Self::tool_mode_for_model`]:
    /// `model`, `provider`, `catalog` or `default` (text).
    pub fn tool_mode_origin_for_model(&self, model: &str) -> &'static str {
        let model = model.trim();
        let has_model_override = !model.is_empty()
            && self.model_value(&self.model_tool_modes, model)
                .and_then(|value| parse_tool_mode(&value))
                .is_some();
        if has_model_override {
            return "model";
        }
        if self.tool_mode.as_deref().and_then(parse_tool_mode).is_some() {
            return "provider";
        }
        let catalog_flag = if model.is_empty() {
            None
        } else {
            self.model_value(&self.model_tool_call, model)
        };
        if catalog_flag == Some(true) {
            "catalog"
        } else {
            "default"
        }
    }

    fn lookup_model_value<T: Clone>(values: &BTreeMap<String, T>, model: &str) -> Option<T> {
        values.get(model).cloned().or_else(|| {
            values.iter().find_map(|(known_model, value)| {
                let matches = known_model
                    .rsplit_once('/')
                    .map(|(_, suffix)| suffix == model)
                    .or_else(|| {
                        model
                            .rsplit_once('/')
                            .map(|(_, suffix)| suffix == known_model.as_str())
                    })
                    .unwrap_or(false);
                matches.then(|| value.clone())
            })
        })
    }

    pub fn display_name(&self, fallback_id: &str) -> String {
        self.label
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| fallback_id.to_string())
    }

    /// Strip the `{provider_id}/` prefix from the active model name so it is
    /// sent to the upstream API without the provider namespace. This handles the
    /// common pattern where TOML entries use `opencode-go/kimi-k2.6` for unique
    /// identification but the API expects just `kimi-k2.6`.
    ///
    /// Also handles sub-provider suffixes: `opencode-go-minimax` (provider_id)
    /// strips the `opencode-go/` namespace from `opencode-go/minimax-m2.7`
    /// because `provider_id.starts_with("opencode-go")`.
    pub fn api_model_name(&self, provider_id: &str) -> Option<String> {
        self.model_name
            .as_deref()
            .map(|name| self.strip_provider_namespace(name, provider_id))
    }

    /// The id as the endpoint wants it: a providers.json entry may name a model
    /// with the provider's namespace in front (`opencode-go/kimi-k2.6`), which
    /// the API does not know.
    fn strip_provider_namespace(&self, name: &str, provider_id: &str) -> String {
        // 1. Exact prefix match: "opencode-go/model" with provider "opencode-go"
        let exact_prefix = format!("{}/", provider_id);
        if let Some(stripped) = name.strip_prefix(exact_prefix.as_str()) {
            return stripped.to_string();
        }
        // 2. Namespace prefix match: "opencode-go/model" with provider "opencode-go-minimax"
        // Handles sub-providers that share the same model namespace as their parent.
        if let Some((namespace, model)) = name.split_once('/') {
            let namespace_is_simple = namespace.chars().all(|c| c.is_alphanumeric() || c == '-');
            if namespace_is_simple && !model.contains('/') && provider_id.starts_with(namespace) {
                return model.to_string();
            }
        }
        name.to_string()
    }

    pub fn to_provider_config(&self) -> blazer_common::llm::ProviderConfig {
        self.to_provider_config_for("")
    }

    pub fn to_provider_config_for(&self, provider_id: &str) -> blazer_common::llm::ProviderConfig {
        // Provider-channel lowering of the raw `provider_options` table:
        // url → base_url, the auth header → api_key, the remaining headers →
        // extra_headers, and the provider-channel body → extra_body (merged
        // guarded at the client, losing to managed keys). The `settings`
        // remainder still has no consumer — kept for future client support.
        let lowered = blazer_common::provider_options::ConfigProviderOptionsV1::get(&self.provider)
            .provider(&toml_options_to_json(&self.provider_options));
        let base_url = lowered.url.unwrap_or_else(|| self.base_url.clone());
        // An explicit api_key/api_key_env always wins; the lowered auth header
        // (Authorization: Bearer / x-api-key) only fills the gap.
        let api_key = self
            .resolved_api_key()
            .or_else(|| auth_key_from_lowered_headers(&lowered.headers));
        // The auth headers traveled via api_key — forwarding them again would
        // double-send (and the client skips managed headers anyway).
        let extra_headers = lowered
            .headers
            .into_iter()
            .filter(|(name, _)| {
                !name.eq_ignore_ascii_case("authorization")
                    && !name.eq_ignore_ascii_case("x-api-key")
            })
            .collect();
        let extra_body = lowered.body.map(serde_json::Value::Object);
        let (temperature, top_p, top_k, stop_sequences) = self.sampling_for_active_model();
        // A variant is a model with a name of its own that borrows a real one:
        // the request carries the REAL id and the variant's own body. The
        // picked name is kept in `variant` so the surfaces (and the slot that
        // keeps this model's KV cache) can still tell the two apart.
        let variant = self
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .and_then(|model| blazer_common::variants::binding(&self.model_variants, model));
        // The id the endpoint receives: the real model a variant points at,
        // else the active model. Either way the provider namespace a
        // providers.json entry may carry is stripped (`opencode-go/kimi-k2.6`
        // reaches the API as `kimi-k2.6`).
        let wire_model = self.model_name.as_deref().map(|name| {
            let real = self.base_model(name);
            self.strip_provider_namespace(real, provider_id)
        });
        // The ChatGPT subscription is an account, not a provider with a base
        // URL: the endpoint is first-party and fixed, the credential is an
        // OAuth token from the store, and it needs an account header beside the
        // bearer. Overwriting rather than defaulting is deliberate — whatever
        // `providers.json` holds for this id is either stale or a guess, and a
        // subscription request must not inherit it.
        //
        // Reads the store, never refreshes: renewal is async and belongs to
        // `ensure_chatgpt_credential_fresh`, which writes the new token back
        // here for this function to find.
        if provider_id == "chatgpt" {
            // The path decides both the endpoint and which credential may be
            // spent: the two paths cannot renew each other's tokens, so serving
            // one with the other's token is a request that dies at the first
            // hour (lote 86).
            //
            // Read off the credential, not off `[chatgpt] signin`: this is the
            // request path, and the only question it can answer is "which
            // `client_id` issued these tokens". The table decides which login
            // the surfaces offer (`Config::chatgpt_sign_in`); it cannot make a
            // Codex token renewable by the official endpoint.
            let sign_in = blazer_common::chatgpt_oauth::stored_sign_in("server")
                .unwrap_or(blazer_common::chatgpt_oauth::DEFAULT_SIGN_IN);
            let stored = blazer_common::auth::AuthStore::load()
                .ok()
                .and_then(|store| {
                    let credential = store.get_oauth_token("server", "chatgpt")?;
                    (blazer_common::chatgpt_oauth::credential_signin(credential) == sign_in)
                        .then(|| {
                            blazer_common::chatgpt_oauth::StoredTokens::from_credential(credential)
                        })
                        .flatten()
                });
            if let Some(tokens) = stored {
                return blazer_common::llm::ProviderConfig {
                    provider: blazer_common::llm::ProviderKind::OpenAiResponses,
                    base_url: match sign_in {
                        blazer_common::chatgpt_oauth::SignInMethod::Codex => {
                            blazer_common::chatgpt_oauth::SUBSCRIPTION_ENDPOINT
                        }
                        blazer_common::chatgpt_oauth::SignInMethod::Official => {
                            blazer_common::chatgpt_oauth::OFFICIAL_RESPONSES_ENDPOINT
                        }
                    }
                    .to_string(),
                    extra_headers: tokens.extra_headers(),
                    api_key: Some(tokens.access_token),
                    model_name: wire_model.clone(),
                    temperature,
                    max_tokens: self.max_output_tokens_for_active_model(),
                    top_p,
                    top_k,
                    model_sampling: self.model_sampling_for_active_model(),
                    variant: variant.clone(),
                    stop_sequences: stop_sequences.clone(),
                    reasoning_effort: self.reasoning_effort_for_active_model(),
                    vision_supported: self.vision_supported_for_active_model(),
                    audio_supported: self.audio_supported_for_active_model(),
                    video_supported: self.video_supported_for_active_model(),
                    tool_mode: Some(self.tool_mode_for_active_model()),
                    preserve_reasoning: self.preserve_reasoning.unwrap_or(true),
                    extra_body,
                    // A subscription is a cloud endpoint whatever `source` a
                    // stale providers.json entry claims.
                    stream_limits: blazer_common::stream_guard::StreamLimits::CLOUD
                        .with_overrides(self.first_byte_timeout_secs, self.silence_timeout_secs),
                    max_request_image_bytes: self.max_request_image_bytes,
                    context_window_tokens: Some(self.context_window_tokens_for_active_model(provider_id)),
                    // A provider this server was configured with is a real one:
                    // it books nothing, and no Blazer-only field goes upstream.
                    blazer_relay: false,
                    // This is the plan's restricted endpoint: the address alone
                    // does not say it any more (`api.openai.com` serves the
                    // plain API too).
                    chatgpt_plan: true,
                };
            }
        }

        blazer_common::llm::ProviderConfig {
            provider: blazer_common::llm::ProviderKind::from_str(&self.provider),
            base_url,
            api_key,
            model_name: wire_model.clone(),
            temperature,
            max_tokens: self.max_output_tokens_for_active_model(),
            top_p,
            top_k,
            model_sampling: self.model_sampling_for_active_model(),
            variant,
            stop_sequences,
            reasoning_effort: self.reasoning_effort_for_active_model(),
            vision_supported: self.vision_supported_for_active_model(),
            audio_supported: self.audio_supported_for_active_model(),
            video_supported: self.video_supported_for_active_model(),
            tool_mode: Some(self.tool_mode_for_active_model()),
            preserve_reasoning: self.preserve_reasoning.unwrap_or(true),
            extra_headers,
            extra_body,
            stream_limits: self.stream_limits(),
            max_request_image_bytes: self.max_request_image_bytes,
            context_window_tokens: Some(self.context_window_tokens_for_active_model(provider_id)),
            // This server calls the provider itself; it is not behind a relay.
            blazer_relay: false,
            // Only the `chatgpt` arm above serves a plan; a base URL of one is
            // not enough to tell (lote 86).
            chatgpt_plan: false,
        }
    }

    /// The first-byte and silence deadlines for this provider's streams: the
    /// default for its `source`, with any per-provider override on top.
    pub fn stream_limits(&self) -> blazer_common::stream_guard::StreamLimits {
        let source = match self.source {
            ProviderSource::Local => "local",
            ProviderSource::Lan => "lan",
            ProviderSource::Cloud => "cloud",
        };
        blazer_common::stream_guard::StreamLimits::for_source(Some(source))
            .with_overrides(self.first_byte_timeout_secs, self.silence_timeout_secs)
    }

    fn resolve_env_placeholders(&mut self) {
        self.label = self
            .label
            .take()
            .map(|value| expand_env_placeholders(&value));
        self.provider = expand_env_placeholders(&self.provider);
        self.base_url = expand_env_placeholders(&self.base_url);
        self.model_name = self
            .model_name
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.models = self
            .models
            .iter()
            .map(|value| expand_env_placeholders(value))
            .filter(|value| !value.trim().is_empty())
            .collect();
        self.model_context_sizes = std::mem::take(&mut self.model_context_sizes)
            .into_iter()
            .map(|(model, size)| (expand_env_placeholders(&model).trim().to_string(), size))
            .filter(|(model, size)| !model.is_empty() && *size > 0)
            .collect();
        self.model_output_tokens = std::mem::take(&mut self.model_output_tokens)
            .into_iter()
            .map(|(model, tokens)| (expand_env_placeholders(&model).trim().to_string(), tokens))
            .filter(|(model, tokens)| !model.is_empty() && *tokens > 0)
            .collect();
        self.model_vision_support = std::mem::take(&mut self.model_vision_support)
            .into_iter()
            .map(|(model, supported)| {
                (
                    expand_env_placeholders(&model).trim().to_string(),
                    supported,
                )
            })
            .filter(|(model, _)| !model.is_empty())
            .collect();
        self.api_key = self
            .api_key
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.api_key_env = self
            .api_key_env
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.stop_sequences = self
            .stop_sequences
            .iter()
            .map(|value| expand_env_placeholders(value))
            .collect();
        self.model_reasoning_efforts = std::mem::take(&mut self.model_reasoning_efforts)
            .into_iter()
            .map(|(model, effort)| {
                (
                    expand_env_placeholders(&model).trim().to_string(),
                    expand_env_placeholders(&effort).trim().to_string(),
                )
            })
            .filter(|(model, effort)| !model.is_empty() && !effort.is_empty())
            .collect();
        self.tool_mode = self
            .tool_mode
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.model_tool_modes = std::mem::take(&mut self.model_tool_modes)
            .into_iter()
            .map(|(model, mode)| {
                (
                    expand_env_placeholders(&model).trim().to_string(),
                    expand_env_placeholders(&mode).trim().to_string(),
                )
            })
            .filter(|(model, mode)| !model.is_empty() && !mode.is_empty())
            .collect();
        self.model_tool_call = std::mem::take(&mut self.model_tool_call)
            .into_iter()
            .map(|(model, supported)| {
                (
                    expand_env_placeholders(&model).trim().to_string(),
                    supported,
                )
            })
            .filter(|(model, _)| !model.is_empty())
            .collect();
    }

    fn from_catalog_entry(
        defaults: &LlmConfig,
        entry: blazer_common::llm::DirectProviderCatalogEntry,
    ) -> Self {
        let mut config = defaults.clone();
        config.label = entry.label;
        // The switch travels both ways: a provider turned off in
        // `providers.json` arrives off, and the TOML's own `enabled` keeps
        // meaning what it said when the store has no entry for that id.
        config.enabled = entry.enabled;
        config.provider = entry
            .provider
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "openai_compat".into());
        config.source = entry
            .source
            .as_deref()
            .and_then(ProviderSource::from_hint)
            .unwrap_or_else(|| ProviderSource::infer_from_base_url(&entry.base_url));
        config.first_byte_timeout_secs = entry.first_byte_timeout_secs;
        config.silence_timeout_secs = entry.silence_timeout_secs;
        config.base_url = entry.base_url;
        config.model_name = entry.default_model;
        config.models = entry.models;
        config.removed_models = entry.removed_models;
        config.manual_models = entry.manual_models;
        config.model_context_sizes = entry.model_context_sizes;
        config.model_output_tokens = entry.model_output_tokens;
        config.model_vision_support = entry.model_vision_support;
        config.input_modalities = entry.input_modalities;
        config.model_input_modalities = entry.model_input_modalities;
        config.api_key = entry.api_key;
        config.api_key_env = entry.api_key_env;
        config.context_size = entry.context_size.unwrap_or(defaults.context_size);
        config.temperature = entry.temperature.or(defaults.temperature);
        config.max_tokens = entry.max_tokens.or(defaults.max_tokens);
        config.top_p = entry.top_p.or(defaults.top_p);
        config.max_request_image_bytes = entry.max_request_image_bytes;
        config.agent_slots = entry.agent_slots;
        config.aux_slot = entry.aux_slot;
        config.slot_cache_to_disk = entry.slot_cache_to_disk.unwrap_or(false);
        config.slot_cache_max_gb = entry.slot_cache_max_gb;
        config.model_temperatures = entry.model_temperatures;
        config.model_top_p = entry.model_top_p;
        config.model_sampling = entry.model_sampling;
        config.model_variants = entry.model_variants;
        config.model_stop_sequences = entry.model_stop_sequences;
        config.model_reasoning_efforts = entry.model_reasoning_efforts;
        config.model_tool_call = entry.model_tool_call;
        config.model_overrides = entry.model_overrides;
        config.model_tool_modes = entry
            .model_tool_modes
            .into_iter()
            .map(|(model, mode)| (model, tool_mode_str(mode).to_string()))
            .collect();
        if !entry.stop_sequences.is_empty() {
            config.stop_sequences = entry.stop_sequences;
        }
        config.vision_supported = entry.vision_supported.unwrap_or(defaults.vision_supported);
        config
    }
}

/// Convert a raw options table (`provider_options` / `request_options`) to the
/// JSON map the lowerer speaks. Values that have no JSON representation
/// (TOML datetimes) are skipped with a warning rather than failing the load.
#[doc(hidden)]
pub fn toml_options_to_json(
    options: &BTreeMap<String, toml::Value>,
) -> blazer_common::provider_options::JsonMap {
    let mut out = blazer_common::provider_options::JsonMap::new();
    for (key, value) in options {
        match serde_json::to_value(value) {
            Ok(value) => {
                out.insert(key.clone(), value);
            }
            Err(error) => {
                tracing::warn!("skipping option '{key}': TOML→JSON conversion failed: {error}");
            }
        }
    }
    out
}

/// Extract a usable API key from lowered provider-channel headers:
/// `Authorization: Bearer <key>` (OpenAI dialect) or `x-api-key: <key>`
/// (Anthropic dialect). Header lookup is case-insensitive per HTTP semantics.
fn auth_key_from_lowered_headers(headers: &BTreeMap<String, String>) -> Option<String> {
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("authorization") {
            if let Some(key) = value.strip_prefix("Bearer ") {
                return Some(key.trim().to_string()).filter(|key| !key.is_empty());
            }
        }
        if name.eq_ignore_ascii_case("x-api-key") {
            return Some(value.trim().to_string()).filter(|key| !key.is_empty());
        }
    }
    None
}

/// Parse a TOML tool-mode value ("text" | "native" | "auto"). Unknown values
/// degrade to `None` with a warning so a typo never breaks the config load.
fn parse_tool_mode(value: &str) -> Option<blazer_common::llm::ToolMode> {
    match value.trim().to_lowercase().as_str() {
        "text" => Some(blazer_common::llm::ToolMode::Text),
        "native" => Some(blazer_common::llm::ToolMode::Native),
        "auto" => Some(blazer_common::llm::ToolMode::Auto),
        _ => {
            tracing::warn!(
                "ignoring unknown tool_mode value '{value}' (expected text|native|auto)"
            );
            None
        }
    }
}

/// Canonical string form of a `ToolMode` for the TOML-shaped maps.
pub(crate) fn tool_mode_str(mode: blazer_common::llm::ToolMode) -> &'static str {
    match mode {
        blazer_common::llm::ToolMode::Text => "text",
        blazer_common::llm::ToolMode::Native => "native",
        blazer_common::llm::ToolMode::Auto => "auto",
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            label: None,
            enabled: None,
            provider: Self::default_provider(),
            source: ProviderSource::Local,
            first_byte_timeout_secs: None,
            silence_timeout_secs: None,
            base_url: "http://localhost:8081".into(),
            model_name: None,
            models: Vec::new(),
            removed_models: Vec::new(),
            manual_models: Vec::new(),
            model_context_sizes: BTreeMap::new(),
            model_output_tokens: BTreeMap::new(),
            model_vision_support: BTreeMap::new(),
            input_modalities: None,
            model_input_modalities: BTreeMap::new(),
            model_output_modalities: BTreeMap::new(),
            model_reasoning_support: BTreeMap::new(),
            api_key: None,
            api_key_env: None,
            // A provider nobody gave a window to runs at 32k (decision of
            // 10-12; it was 16 384). The selector still says the window is
            // unknown and offers to set a real one.
            context_size: blazer_common::llm::DEFAULT_CONTEXT_WINDOW_TOKENS,
            // Nothing declared: the request omits temperature/top_p/stop and
            // the model-family table (`blazer_common::llm::resolve_sampling`)
            // or the provider's own default applies. This used to bake in a
            // llama.cpp-flavoured 0.2/0.95/`<|im_end|>` regardless of what
            // provider or model was actually configured.
            temperature: None,
            // Built-in local preset keeps its declared provider-level cap.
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
            vision_supported: true,
            tool_mode: None,
            model_tool_modes: BTreeMap::new(),
            model_tool_call: BTreeMap::new(),
            model_metadata_source: BTreeMap::new(),
            model_overrides: BTreeMap::new(),
            preserve_reasoning: None,
            provider_options: BTreeMap::new(),
            request_options: BTreeMap::new(),
        }
    }
}

impl ProviderSource {
    pub(crate) fn from_hint(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "local" => Some(Self::Local),
            "lan" => Some(Self::Lan),
            "cloud" => Some(Self::Cloud),
            _ => None,
        }
    }

    /// The word the wire uses (`local`, `lan`, `cloud`): the same one
    /// `blazer_common::models_dev::provider_window_is_ceiling` reads to decide
    /// whether this provider's flat window is a real ceiling or just a default.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Lan => "lan",
            Self::Cloud => "cloud",
        }
    }

    /// Where an endpoint lives, read from its address. A name only a home or an
    /// office network can resolve (`model-box`, `nas.local`) is as private as
    /// `192.168.…`; so is what Tailscale hands out.
    pub(crate) fn infer_from_base_url(base_url: &str) -> Self {
        let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
            return Self::Cloud;
        };
        let host = url.host_str().unwrap_or_default().trim_end_matches('.').to_lowercase();
        if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
            if ip.is_loopback() {
                return Self::Local;
            }
            let private = match ip {
                std::net::IpAddr::V4(ip) => {
                    let [a, b, ..] = ip.octets();
                    ip.is_private() || ip.is_link_local() || (a == 100 && (64..128).contains(&b))
                }
                std::net::IpAddr::V6(ip) => {
                    let first = ip.segments()[0];
                    (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
                }
            };
            return if private { Self::Lan } else { Self::Cloud };
        }
        if host == "localhost" || host.ends_with(".localhost") {
            return Self::Local;
        }
        let private_name = !host.is_empty()
            && (!host.contains('.')
                || [".local", ".lan", ".home", ".internal", ".home.arpa", ".ts.net"]
                    .iter()
                    .any(|end| host.ends_with(end)));
        if private_name {
            return Self::Lan;
        }

        Self::Cloud
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BackendConfig {
    /// Provider key from `[providers.<id>]`.
    #[serde(default)]
    pub active_provider: Option<String>,
    /// Optional dedicated provider key for FIM.
    #[serde(default)]
    pub fim_provider: Option<String>,
    /// Optional dedicated provider key for vision/image analysis.
    #[serde(default)]
    pub vision_provider: Option<String>,
    /// Optional dedicated provider key for oracle consultations (cloud model).
    /// When set, enables the oracle_call tool so the local agent can ask for help.
    #[serde(default)]
    pub oracle_provider: Option<String>,
    /// Optional dedicated provider key for OCR (image/PDF text extraction).
    /// Points at a vision/OCR model (e.g. GLM-OCR via llama.cpp). Falls back to
    /// the vision provider, then the active provider, when unset.
    #[serde(default)]
    pub ocr_provider: Option<String>,
    /// Dedicated provider for session-title generation (e.g. a tiny title
    /// model). Falls back to the active provider when unset.
    #[serde(default)]
    pub title_provider: Option<String>,
    /// Dedicated provider for the Zone A web_search filter pass (the
    /// `web_filter` workload). Falls back to the active provider when unset.
    #[serde(default)]
    pub web_filter_provider: Option<String>,
    /// Dedicated provider for the `auto`-mode decision model (P4): the cheap
    /// `/v1/systemone` service that judges High-risk actions. No fallback —
    /// unset means no reviewer at all.
    #[serde(default)]
    pub decision_provider_id: Option<String>,
    /// Dedicated provider for the agent designer (the web builder chat). Unset
    /// means "the local model that serves Inkling", else the active provider.
    #[serde(default)]
    pub designer_provider: Option<String>,
    /// Per-workload model overrides — when set, the workload targets this
    /// specific model on the routed provider instead of the provider's default.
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
    /// Model override for the designer route: when unset the routed provider's
    /// own model is used.
    #[serde(default)]
    pub designer_model: Option<String>,
    /// Block threshold for the `auto`-mode reviewer: a `noul` answer above this
    /// blocks the action. Unset means `blazer_core::reviewer::DEFAULT_BLOCK_THRESHOLD`.
    /// A value set at runtime is persisted in `routes.json` and wins over this.
    #[serde(default)]
    pub decision_threshold: Option<f64>,
    /// Credential namespace used in `~/.blazer/auth.json`.
    #[serde(default)]
    pub auth_namespace: Option<String>,
    /// Enables cloud-only tools such as web/oracle escalation.
    #[serde(default)]
    pub allow_outbound_api: bool,
    /// Hours between re-reads of each provider's own price and model table
    /// (`/v1/model/info`, one GET per provider that has a key). Unset means 6;
    /// 0 turns the re-reading off.
    #[serde(default)]
    pub price_refresh_hours: Option<u64>,
}

impl Default for BackendConfig {
    fn default() -> Self {
        Self {
            active_provider: None,
            fim_provider: None,
            vision_provider: None,
            oracle_provider: None,
            ocr_provider: None,
            title_provider: None,
            web_filter_provider: None,
            decision_provider_id: None,
            designer_provider: None,
            fim_model: None,
            vision_model: None,
            oracle_model: None,
            ocr_model: None,
            title_model: None,
            web_filter_model: None,
            decision_model: None,
            designer_model: None,
            decision_threshold: None,
            auth_namespace: Some("server".into()),
            allow_outbound_api: false,
            price_refresh_hours: None,
        }
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StorageConfig {
    pub sessions_dir: String,
    pub shadow_git_dir: String,
    pub worktrees_dir: String,
    #[serde(default = "StorageConfig::default_retention_days")]
    pub session_retention_days: u32,
    #[serde(default = "StorageConfig::default_max_count")]
    pub session_max_count: u32,
    #[serde(default = "StorageConfig::default_max_total_mb")]
    pub session_max_total_mb: u32,
}

impl StorageConfig {
    fn default_retention_days() -> u32 {
        0 // 0 = indefinite (never prune by age)
    }
    fn default_max_count() -> u32 {
        0 // 0 = no limit
    }
    fn default_max_total_mb() -> u32 {
        0 // 0 = no limit
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            sessions_dir: "./data/sessions".into(),
            shadow_git_dir: "./data/shadow-git".into(),
            worktrees_dir: "./data/worktrees".into(),
            session_retention_days: 0,
            session_max_count: 0,
            session_max_total_mb: 0,
        }
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AgentConfig {
    pub max_iterations: usize,
    pub tool_timeout_seconds: u64,
    pub auto_approve_read_only: bool,
    /// Assistant identity shown through prompt profiles.
    #[serde(default = "AgentConfig::default_assistant_name")]
    pub assistant_name: String,
    /// Fallback surface when the client does not send one.
    #[serde(default)]
    pub default_surface: ClientSurface,
    /// Fallback workload when the client does not send one.
    #[serde(default)]
    pub default_workload: PromptWorkload,
    /// Per-app system prompt injected before tool definitions.
    /// Appended after the generated prompt profile if not set empty.
    #[serde(default)]
    pub system_prompt: Option<String>,

    /// System prompt for the FIM endpoint. If empty, falls back to the
    /// server-level PromptWorkload::Fim profile. FenixPad is the primary consumer.
    #[serde(default)]
    pub fim_system_prompt: Option<String>,

    /// How many oracle consultations before generating a human-readable escalation prompt.
    /// 0 = never escalate. Defaults to 3.
    #[serde(default = "AgentConfig::default_oracle_escalation_threshold")]
    pub oracle_escalation_threshold: u32,

    /// When true (default), skills engine is active: the SKILLS.md index is injected
    /// into the system prompt and skill tools are registered.
    #[serde(default = "AgentConfig::default_true")]
    pub skills_enabled: bool,

    /// When true (default), blazer also imports Claude Code's user-level
    /// content READ-ONLY: skills from `~/.claude/skills` (discovery +
    /// `skill_read` fallback) and memory from `~/.claude/CLAUDE.md`. Set false
    /// to keep the two tools fully isolated.
    #[serde(default = "AgentConfig::default_true")]
    pub claude_code_skills_enabled: bool,

    /// Interval in hours between periodic skill audit runs. 0 = disabled (default).
    #[serde(default)]
    pub skills_audit_interval_hours: u64,

    /// Per-agent-type generation parameter overrides read from `[agent.generation.*]`.
    #[serde(default)]
    pub generation: UserAgentGenerationConfig,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            // High per-batch safety net; the context budget is the real governor
            // (see core's should_auto_continue_after_cap). 50 capped the agent —
            // and subagents — far too early for capable models.
            max_iterations: 1000,
            tool_timeout_seconds: 30,
            auto_approve_read_only: true,
            assistant_name: Self::default_assistant_name(),
            default_surface: ClientSurface::Web,
            default_workload: PromptWorkload::Chat,
            system_prompt: None,
            fim_system_prompt: None,
            oracle_escalation_threshold: 3,
            skills_enabled: true,
            claude_code_skills_enabled: true,
            skills_audit_interval_hours: 0,
            generation: UserAgentGenerationConfig::default(),
        }
    }
}

impl AgentConfig {
    fn default_assistant_name() -> String {
        "Blazer".into()
    }

    fn default_oracle_escalation_threshold() -> u32 {
        3
    }

    fn default_true() -> bool {
        true
    }
}

// ---------------------------------------------------------------------------

impl Config {
    /// Which sign-in path this server's ChatGPT subscription uses.
    ///
    /// Read from `[chatgpt] signin`, else from the credential the store holds,
    /// else the shared default. The server keeps its own credential in its own
    /// namespace, so the answer can differ from the laptop's — and that is
    /// fine: each machine spends what it can renew.
    pub fn chatgpt_sign_in(&self) -> blazer_common::chatgpt_oauth::SignInMethod {
        use blazer_common::chatgpt_oauth as oauth;
        let configured = self
            .chatgpt
            .signin
            .as_deref()
            .and_then(oauth::SignInMethod::parse);
        let (codex, official) = oauth::stored_paths("server");
        oauth::resolve_sign_in(configured, codex, official)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        load_dotenv_for_path(path.as_ref().parent());
        let text = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("reading config {:?}", path.as_ref()))?;
        let mut config: Self = toml::from_str(&text).context("parsing config TOML")?;
        config.config_dir = path.as_ref().parent().map(Path::to_path_buf);
        config.merge_cascade_provider_options(path.as_ref());
        config.resolve_env_placeholders();
        config.infer_missing_sources(&text);
        // A `modelVariants` block nobody can honour is a file to fix, and this
        // is the moment the person is looking at it: the message names the
        // provider, the variant and the key.
        config
            .validate_model_variants()
            .with_context(|| format!("checking model variants in {:?}", path.as_ref()))?;
        Ok(config)
    }

    /// A provider that does not say where it lives is where its address says.
    /// serde can only fill in a constant, so a cloud provider with no `source`
    /// was taken for one on this machine.
    fn infer_missing_sources(&mut self, text: &str) {
        let Ok(raw) = text.parse::<toml::Table>() else {
            return;
        };
        let unsaid = |table: Option<&toml::Value>| {
            table.and_then(toml::Value::as_table).is_some_and(|t| !t.contains_key("source"))
        };
        if unsaid(raw.get("llm")) {
            self.llm.source = ProviderSource::infer_from_base_url(&self.llm.base_url);
        }
        for (id, config) in &mut self.providers {
            if unsaid(raw.get("providers").and_then(|all| all.get(id))) {
                config.source = ProviderSource::infer_from_base_url(&config.base_url);
            }
        }
    }

    /// Every `[llm]`/`[providers.*]` variant block against the rules of
    /// `blazer_common::variants::validate` — a managed key in a `body`, a
    /// variant pointing at another one, a target the provider does not list.
    fn validate_model_variants(&self) -> Result<()> {
        let mut blocks: Vec<(&str, &LlmConfig)> = vec![("llm", &self.llm)];
        blocks.extend(
            self.providers
                .iter()
                .map(|(id, config)| (id.as_str(), config)),
        );
        for (id, config) in blocks {
            if config.model_variants.is_empty() {
                continue;
            }
            blazer_common::variants::validate(id, &config.models, &config.model_variants)
                .map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }

    /// Search for `blazer-server.toml` in CWD → every ancestor → `~/.blazer/config.toml`.
    /// Returns the first path found, or `None` if no config exists anywhere.
    pub fn find_config_file() -> Option<std::path::PathBuf> {
        Self::find_config_files().into_iter().next()
    }

    /// The full config cascade, nearest first: every `blazer-server.toml` from
    /// CWD upward, then `~/.blazer/config.toml`. Unlike `find_config_file`
    /// this does not stop at the first hit — the farther files still
    /// contribute `provider_options`/`request_options` (see
    /// `merge_cascade_provider_options`).
    pub fn find_config_files() -> Vec<std::path::PathBuf> {
        let mut files = Vec::new();
        // Walk CWD upward
        if let Ok(cwd) = std::env::current_dir() {
            let mut dir: &Path = &cwd;
            loop {
                let candidate = dir.join("blazer-server.toml");
                if candidate.exists() {
                    files.push(candidate);
                }
                match dir.parent() {
                    Some(p) => dir = p,
                    None => break,
                }
            }
        }
        // Fallback: ~/.blazer/config.toml, which follows `blazer_dir()` so a
        // build under test reads the barrier's copy and not the person's.
        let global = blazer_core::blazer_dir().join("config.toml");
        if global.exists() {
            files.push(global);
        }
        files
    }

    /// Merge `providers.<id>.provider_options` / `request_options` from every
    /// cascade file farther away than the loaded one. This is a key-level
    /// merge, not a map replacement, and on key collision the NEARER file
    /// wins. Options for providers that exist only in a farther file are
    /// ignored — providers themselves are never created by the cascade, so a
    /// stray global config cannot inject endpoints the project never declared.
    fn merge_cascade_provider_options(&mut self, loaded_path: &Path) {
        for path in Self::find_config_files() {
            if path == loaded_path {
                continue;
            }
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) => {
                    tracing::warn!(
                        "cascade: skipping unreadable config {}: {error}",
                        path.display()
                    );
                    continue;
                }
            };
            let layer: Config = match toml::from_str(&text) {
                Ok(layer) => layer,
                Err(error) => {
                    tracing::warn!(
                        "cascade: skipping unparseable config {}: {error}",
                        path.display()
                    );
                    continue;
                }
            };
            Self::merge_provider_options_layer(self, &layer);
        }
    }

    /// One cascade layer: merge each provider's option maps key-by-key,
    /// keeping the keys already present (nearer files win). Split out from
    /// `merge_cascade_provider_options` so tests can drive it without the
    /// filesystem walk.
    fn merge_provider_options_layer(config: &mut Config, layer: &Config) {
        for (id, layer_provider) in &layer.providers {
            let Some(provider) = config.providers.get_mut(id) else {
                continue; // providers are never created from farther files
            };
            for (key, value) in &layer_provider.provider_options {
                provider
                    .provider_options
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
            for (key, value) in &layer_provider.request_options {
                provider
                    .request_options
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
        }
    }

    pub fn normalized_provider_configs(&self) -> BTreeMap<String, LlmConfig> {
        match self.normalized_provider_configs_strict() {
            Ok(providers) => providers,
            Err(error) => {
                tracing::warn!("{error}; using the providers declared in the server config only");
                let mut providers = self.config_provider_configs();
                if providers.is_empty() {
                    providers.insert("default".into(), self.llm.clone());
                }
                providers
            }
        }
    }

    /// `normalized_provider_configs`, but a `providers.json` that does not parse
    /// is an error instead of "the person has no providers".
    ///
    /// The lenient form reads an unreadable store as empty, which is right for a
    /// server starting up (it still has the TOML providers) and wrong for a
    /// live reload: rebuilding from it would drop every provider the file used
    /// to hold. A hand edit caught mid-write is exactly that case.
    pub fn normalized_provider_configs_strict(
        &self,
    ) -> std::result::Result<BTreeMap<String, LlmConfig>, String> {
        let mut providers = self.config_provider_configs();

        // Runtime provider management writes here. Apply it last so edits made
        // from the web/TUI survive a server restart, even when the provider was
        // originally declared in blazer-server.toml.
        if let Some(path) = blazer_common::llm::writable_providers_path() {
            let store = blazer_common::providers_store::load_strict_at(&path)?;
            for entry in store.providers {
                providers.insert(
                    entry.id.clone(),
                    LlmConfig::from_catalog_entry(&self.llm, entry),
                );
            }
            for disconnected in store.disconnected {
                providers.remove(&disconnected);
            }
        }

        if providers.is_empty() {
            let mut providers = BTreeMap::new();
            providers.insert("default".into(), self.llm.clone());
            Ok(providers)
        } else {
            Ok(providers)
        }
    }

    /// The providers this config alone declares: the shared catalog plus the
    /// `[providers.*]` tables. No store, no fallback.
    fn config_provider_configs(&self) -> BTreeMap<String, LlmConfig> {
        let mut providers = BTreeMap::new();

        for entry in load_direct_provider_catalog_shared(self.config_dir.as_deref()).iter() {
            providers.insert(
                entry.id.clone(),
                LlmConfig::from_catalog_entry(&self.llm, entry.clone()),
            );
        }

        for (id, config) in &self.providers {
            providers.insert(id.clone(), config.clone());
        }

        providers
    }

    /// The map an `AgentBuilder` takes as its provider catalogue: the providers
    /// this server has that are on (lote 163). A profile pinned to a provider
    /// somebody switched off therefore finds nothing to dial, instead of
    /// reaching a service nobody pays for any more.
    pub fn agent_provider_catalog(
        &self,
    ) -> std::collections::HashMap<String, blazer_common::llm::ProviderConfig> {
        self.normalized_provider_configs()
            .into_iter()
            .filter(|(_, config)| config.is_enabled())
            .map(|(id, config)| {
                let provider_config = config.to_provider_config_for(&id);
                (id, provider_config)
            })
            .collect()
    }

    pub fn active_provider_id(&self) -> String {
        let providers = self.normalized_provider_configs();
        if let Some(id) = self.resolve_provider_id(self.backend.active_provider.as_deref()) {
            return id;
        }

        if providers.contains_key("default") {
            return "default".into();
        }

        providers
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| "default".into())
    }

    pub fn fim_provider_id(&self) -> Option<String> {
        self.resolve_provider_id(self.backend.fim_provider.as_deref())
    }

    pub fn vision_provider_id(&self) -> Option<String> {
        self.resolve_provider_id(self.backend.vision_provider.as_deref())
    }

    pub fn oracle_provider_id(&self) -> Option<String> {
        self.resolve_provider_id(self.backend.oracle_provider.as_deref())
    }

    pub fn ocr_provider_id(&self) -> Option<String> {
        self.resolve_provider_id(self.backend.ocr_provider.as_deref())
    }

    pub fn title_provider_id(&self) -> Option<String> {
        self.resolve_provider_id(self.backend.title_provider.as_deref())
    }

    pub fn web_filter_provider_id(&self) -> Option<String> {
        self.resolve_provider_id(self.backend.web_filter_provider.as_deref())
    }

    pub fn decision_provider_id(&self) -> Option<String> {
        self.resolve_provider_id(self.backend.decision_provider_id.as_deref())
    }

    pub fn designer_provider_id(&self) -> Option<String> {
        self.resolve_provider_id(self.backend.designer_provider.as_deref())
    }

    pub fn vision_model(&self) -> Option<String> {
        self.backend.vision_model.clone()
    }
    pub fn ocr_model(&self) -> Option<String> {
        self.backend.ocr_model.clone()
    }
    pub fn oracle_model(&self) -> Option<String> {
        self.backend.oracle_model.clone()
    }
    pub fn fim_model(&self) -> Option<String> {
        self.backend.fim_model.clone()
    }
    pub fn title_model(&self) -> Option<String> {
        self.backend.title_model.clone()
    }
    pub fn web_filter_model(&self) -> Option<String> {
        self.backend.web_filter_model.clone()
    }
    pub fn decision_model(&self) -> Option<String> {
        self.backend.decision_model.clone()
    }
    pub fn designer_model(&self) -> Option<String> {
        self.backend.designer_model.clone()
    }
    /// Block threshold for the `auto`-mode reviewer, as configured (no
    /// default substitution here — the reviewer falls back to
    /// `DEFAULT_BLOCK_THRESHOLD` itself).
    pub fn decision_threshold(&self) -> Option<f64> {
        self.backend.decision_threshold
    }

    pub fn auth_namespaces(&self) -> Vec<String> {
        auth_lookup_namespaces(self.backend.auth_namespace.as_deref().or(Some("server")))
    }

    fn resolve_provider_id(&self, candidate: Option<&str>) -> Option<String> {
        let providers = self.normalized_provider_configs();
        candidate
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .filter(|value| providers.contains_key(*value))
            .map(str::to_string)
    }

    fn resolve_env_placeholders(&mut self) {
        self.server.host = expand_env_placeholders(&self.server.host);
        self.server.web_dir = self
            .server
            .web_dir
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());

        self.llm.resolve_env_placeholders();

        self.backend.active_provider = self
            .backend
            .active_provider
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.backend.fim_provider = self
            .backend
            .fim_provider
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.backend.vision_provider = self
            .backend
            .vision_provider
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.backend.oracle_provider = self
            .backend
            .oracle_provider
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.backend.ocr_provider = self
            .backend
            .ocr_provider
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.backend.auth_namespace = self
            .backend
            .auth_namespace
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());

        self.providers = self
            .providers
            .iter()
            .map(|(id, cfg)| {
                let mut resolved = cfg.clone();
                resolved.resolve_env_placeholders();
                (expand_env_placeholders(id), resolved)
            })
            .collect();

        self.storage.sessions_dir = expand_env_placeholders(&self.storage.sessions_dir);
        self.storage.shadow_git_dir = expand_env_placeholders(&self.storage.shadow_git_dir);
        self.storage.worktrees_dir = expand_env_placeholders(&self.storage.worktrees_dir);

        self.agent.system_prompt = self
            .agent
            .system_prompt
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.agent.assistant_name = expand_env_placeholders(&self.agent.assistant_name);
        self.agent.fim_system_prompt = self
            .agent
            .fim_system_prompt
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());

        self.tools.exa_api_key = self
            .tools
            .exa_api_key
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());
        self.tools.exa_api_key_env = self
            .tools
            .exa_api_key_env
            .take()
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());

        // Merge top-level [agents.*] into agent.generation.profiles
        self.agent.generation.profiles = self.agents.clone();
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            llm: LlmConfig::default(),
            backend: BackendConfig::default(),
            providers: BTreeMap::new(),
            storage: StorageConfig::default(),
            agent: AgentConfig::default(),
            tools: ToolsConfig::default(),
            sandbox: SandboxConfig::default(),
            research: ResearchConfig::default(),
            pdf: PdfConfig::default(),
            agents: BTreeMap::new(),
            chatgpt: ChatgptConfig::default(),
            config_dir: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A model whose catalogue says it produces images is an image model and
    // must not appear in the chat picker, even though its id is still served
    // and stays in `models`. No name heuristics involved.
    #[test]
    fn catalog_output_modalities_classify_and_filter_models() {
        let catalog = vec![blazer_common::llm::DirectProviderCatalogEntry {
            id: "acme".into(),
            base_url: "https://api.acme.test/v1".into(),
            models: vec![
                "talker".into(),
                "painter".into(),
                "filmmaker".into(),
                "speaker".into(),
            ],
            model_output_modalities: BTreeMap::from([
                ("talker".to_string(), vec!["text".to_string()]),
                ("painter".to_string(), vec!["image".to_string()]),
                ("filmmaker".to_string(), vec!["video".to_string()]),
                ("speaker".to_string(), vec!["audio".to_string()]),
            ]),
            ..Default::default()
        }];
        let config = LlmConfig {
            base_url: "https://api.acme.test/v1".into(),
            model_name: Some("talker".into()),
            models: catalog[0].models.clone(),
            ..LlmConfig::default()
        };

        let indexed = blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(catalog.clone()));
        let types = config.model_types_with_catalog("acme", &indexed);
        assert_eq!(types.get("talker"), Some(&blazer_common::llm::ModelKind::Chat));
        assert_eq!(types.get("painter"), Some(&blazer_common::llm::ModelKind::Image));
        assert_eq!(types.get("filmmaker"), Some(&blazer_common::llm::ModelKind::Video));
        assert_eq!(types.get("speaker"), Some(&blazer_common::llm::ModelKind::Speech));

        assert_eq!(
            config.chat_models_with_catalog("acme", &indexed),
            vec!["talker".to_string()]
        );
    }

    // OpenRouter's own `/models` says what each model produces, and it is the
    // only word on a model the catalogue has never seen: nano-banana-3
    // (`["image","text"]`, 08-12) filled the chat picker because nothing else
    // described it. The declaration fills that hole and nothing more.
    #[test]
    fn what_the_provider_declares_classifies_a_model_the_catalogue_never_saw() {
        let config = LlmConfig {
            base_url: "https://openrouter.test/api/v1".into(),
            model_name: Some("google/gemini-nano-banana-3".into()),
            models: vec![
                "google/gemini-nano-banana-3".into(),
                "openai/gpt-5.4".into(),
            ],
            model_output_modalities: BTreeMap::from([
                (
                    "google/gemini-nano-banana-3".to_string(),
                    vec!["image".to_string(), "text".to_string()],
                ),
                ("openai/gpt-5.4".to_string(), vec!["text".to_string()]),
            ]),
            ..LlmConfig::default()
        };
        // An empty catalogue: on this model it knows nothing at all.
        let indexed = blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(vec![]));

        let types = config.model_types_with_catalog("openrouter", &indexed);
        assert_eq!(
            types.get("google/gemini-nano-banana-3"),
            Some(&blazer_common::llm::ModelKind::Image)
        );
        assert_eq!(
            types.get("openai/gpt-5.4"),
            Some(&blazer_common::llm::ModelKind::Chat),
            "text in, text out stays chat"
        );
        assert_eq!(
            config.chat_models_with_catalog("openrouter", &indexed),
            vec!["openai/gpt-5.4".to_string()],
            "the painter leaves the chat list"
        );
    }

    // A model that only listens produces text, so `output_modalities` alone
    // files it as chat and the picker offered it to talk (08-12). OpenRouter
    // also declares `input_modalities`, and «audio in, text out» is a
    // transcription model: out of the chat list, and refusing to be the chat
    // model any surface picks.
    #[test]
    fn a_model_that_only_takes_audio_is_left_out_of_chat() {
        let config = LlmConfig {
            base_url: "https://openrouter.test/api/v1".into(),
            model_name: Some("openai/gpt-5.4".into()),
            models: vec![
                "openai/whisper-large-v3".into(),
                "meta/muse-ember-1.1:free".into(),
                "openai/gpt-5.4".into(),
            ],
            model_input_modalities: BTreeMap::from([
                ("openai/whisper-large-v3".to_string(), vec!["audio".to_string()]),
                (
                    "meta/muse-ember-1.1:free".to_string(),
                    vec!["text".to_string(), "audio".to_string()],
                ),
                ("openai/gpt-5.4".to_string(), vec!["text".to_string()]),
            ]),
            model_output_modalities: BTreeMap::from([
                ("openai/whisper-large-v3".to_string(), vec!["text".to_string()]),
                ("meta/muse-ember-1.1:free".to_string(), vec!["text".to_string()]),
                ("openai/gpt-5.4".to_string(), vec!["text".to_string()]),
            ]),
            ..LlmConfig::default()
        };
        let indexed = blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(vec![]));

        let types = config.model_types_with_catalog("openrouter", &indexed);
        assert_eq!(
            types.get("openai/whisper-large-v3"),
            Some(&blazer_common::llm::ModelKind::Transcription),
            "audio in, text out: it listens"
        );
        assert_eq!(
            types.get("meta/muse-ember-1.1:free"),
            Some(&blazer_common::llm::ModelKind::Chat),
            "it also reads text, so it can talk"
        );
        assert_eq!(
            config.chat_models_with_catalog("openrouter", &indexed),
            vec![
                // The active model leads the list (`advertised_models`), and
                // the one that also reads text follows.
                "openai/gpt-5.4".to_string(),
                "meta/muse-ember-1.1:free".to_string()
            ],
            "the ear leaves the chat list and nothing else does"
        );
    }

    // A model the provider serves and nobody describes — no hand-written kind,
    // no catalogue entry that states one, no declaration — has no type to
    // offer. It must not vanish from the chat list (it probably chats: it is
    // new), and the surfaces need to know it is a guess so they can badge it
    // (lote 195). `model_kind` keeps saying chat for it.
    #[test]
    fn a_model_nobody_describes_is_reported_as_untyped() {
        let config = LlmConfig {
            base_url: "https://openrouter.test/api/v1".into(),
            model_name: Some("openai/gpt-5.4".into()),
            models: vec![
                "openai/gpt-5.4".into(),
                "acme/mystery-1".into(),
                "openai/whisper-large-v3".into(),
            ],
            model_input_modalities: BTreeMap::from([
                ("openai/gpt-5.4".to_string(), vec!["text".to_string()]),
                ("openai/whisper-large-v3".to_string(), vec!["audio".to_string()]),
            ]),
            model_output_modalities: BTreeMap::from([
                ("openai/gpt-5.4".to_string(), vec!["text".to_string()]),
                ("openai/whisper-large-v3".to_string(), vec!["text".to_string()]),
            ]),
            ..LlmConfig::default()
        };
        let indexed = blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(vec![]));

        let (types, chat, untyped) =
            config.model_types_and_chat_models_with_catalog("openrouter", &indexed);

        assert_eq!(
            untyped,
            vec!["acme/mystery-1".to_string()],
            "only the one nobody described"
        );
        assert!(
            chat.contains(&"acme/mystery-1".to_string()),
            "an unknown model is not hidden from chat: {chat:?}"
        );
        assert_eq!(
            types.get("acme/mystery-1"),
            Some(&blazer_common::llm::ModelKind::Chat),
            "the kind a list shows is still chat"
        );
        assert!(
            !chat.contains(&"openai/whisper-large-v3".to_string()),
            "the one that listens leaves the chat list and is not «untyped»"
        );
        assert_eq!(
            config.known_model_kind_with_catalog("openrouter", "acme/mystery-1", &indexed),
            None
        );
        assert_eq!(
            config.known_model_kind_with_catalog("openrouter", "openai/whisper-large-v3", &indexed),
            Some(blazer_common::llm::ModelKind::Transcription)
        );
        assert_eq!(
            config.model_kind_with_catalog("openrouter", "acme/mystery-1", &indexed),
            blazer_common::llm::ModelKind::Chat,
            "the old answer for a list stays"
        );
    }

    // What the provider declares fills the hole; it does not overrule the two
    // words that come before it. The catalogue's `modalities.output` is the
    // whole reason `ModelKind` exists, and the person's own kind is the last
    // word by design.
    #[test]
    fn the_catalogue_and_the_persons_word_still_beat_the_declaration() {
        let catalog = vec![blazer_common::llm::DirectProviderCatalogEntry {
            id: "openrouter".into(),
            base_url: "https://openrouter.test/api/v1".into(),
            models: vec!["acme/talker".into()],
            model_output_modalities: BTreeMap::from([(
                "acme/talker".to_string(),
                vec!["text".to_string()],
            )]),
            ..Default::default()
        }];
        let config = LlmConfig {
            base_url: "https://openrouter.test/api/v1".into(),
            models: vec!["acme/talker".into(), "acme/painter".into()],
            model_output_modalities: BTreeMap::from([
                (
                    "acme/talker".to_string(),
                    vec!["image".to_string(), "text".to_string()],
                ),
                (
                    "acme/painter".to_string(),
                    vec!["image".to_string(), "text".to_string()],
                ),
            ]),
            model_overrides: BTreeMap::from([(
                "acme/painter".to_string(),
                blazer_common::llm::ModelOverride {
                    kind: Some(blazer_common::llm::ModelKind::Video),
                    ..Default::default()
                },
            )]),
            ..LlmConfig::default()
        };
        let indexed =
            blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(catalog));

        let types = config.model_types_with_catalog("openrouter", &indexed);
        assert_eq!(
            types.get("acme/talker"),
            Some(&blazer_common::llm::ModelKind::Chat),
            "the catalogue says what it produces and that is that"
        );
        assert_eq!(
            types.get("acme/painter"),
            Some(&blazer_common::llm::ModelKind::Video),
            "the person's kind is the last word"
        );
    }

    // The web's model picker had only the active model's vision flag to go
    // on, so every other model showed no capabilities at all — mimo-v2.6-pro
    // looked like a text-only model next to the flash (2026-10-19).
    #[test]
    fn every_model_reports_what_the_catalogue_says_it_accepts() {
        let config = LlmConfig {
            model_name: Some("mimo-v2.6-flash".into()),
            models: vec![
                "mimo-v2.6-flash".into(),
                "mimo-v2.6-pro".into(),
                "mimo-v2.5-tts".into(),
            ],
            model_input_modalities: BTreeMap::from([
                (
                    "mimo-v2.6-flash".into(),
                    vec![
                        "text".into(),
                        "image".into(),
                        "audio".into(),
                        "video".into(),
                    ],
                ),
                (
                    "mimo-v2.6-pro".into(),
                    vec![
                        "text".into(),
                        "image".into(),
                        "audio".into(),
                        "video".into(),
                    ],
                ),
                ("mimo-v2.5-tts".into(), vec!["text".into()]),
            ]),
            model_tool_call: BTreeMap::from([
                ("mimo-v2.6-flash".into(), true),
                ("mimo-v2.6-pro".into(), true),
                ("mimo-v2.5-tts".into(), false),
            ]),
            model_reasoning_support: BTreeMap::from([("mimo-v2.6-pro".into(), true)]),
            ..LlmConfig::default()
        };
        let caps = config.model_capabilities();
        assert_eq!(
            caps["mimo-v2.6-pro"],
            ["vision", "audio", "video", "tools", "reasoning"]
        );
        assert_eq!(
            caps["mimo-v2.6-flash"],
            ["vision", "audio", "video", "tools"]
        );
        // Nothing to say about a text-only model: no entry rather than an empty one.
        assert!(!caps.contains_key("mimo-v2.5-tts"));
    }

    #[test]
    fn a_vision_flag_without_modalities_still_counts_as_vision() {
        let config = LlmConfig {
            models: vec!["glm-4v".into()],
            model_vision_support: BTreeMap::from([("glm-4v".into(), true)]),
            ..LlmConfig::default()
        };
        assert_eq!(config.model_capabilities()["glm-4v"], ["vision"]);
    }

    #[test]
    fn stream_limits_follow_the_source_and_take_per_provider_overrides() {
        use blazer_common::stream_guard::StreamLimits;
        use std::time::Duration;

        let mut config: LlmConfig = toml::from_str(
            "base_url = \"https://api.example.com/v1\"\nsource = \"cloud\"\ncontext_size = 8192",
        )
        .unwrap();
        assert_eq!(config.stream_limits(), StreamLimits::CLOUD);
        assert_eq!(
            config.to_provider_config().stream_limits,
            StreamLimits::CLOUD
        );

        // A providers.json written before these fields existed still loads and
        // gets the defaults for its source.
        config.source = ProviderSource::Lan;
        assert_eq!(config.stream_limits(), StreamLimits::LOCAL);

        let tuned: LlmConfig = toml::from_str(
            "base_url = \"http://gpu:8080/v1\"\nsource = \"lan\"\ncontext_size = 8192\nfirst_byte_timeout_secs = 1800\nsilence_timeout_secs = 400",
        )
        .unwrap();
        let limits = tuned.to_provider_config().stream_limits;
        assert_eq!(limits.first_byte, Duration::from_secs(1800));
        assert_eq!(limits.silence, Duration::from_secs(400));
    }

    /// The block lives in `providers.json` under the same rule as every other
    /// per-model fact: the file wins, the TOML has the same field in snake_case,
    /// and both reach the `ProviderConfig` the turn is built from.
    #[test]
    fn model_sampling_is_read_from_providers_json_and_from_the_toml() {
        let entry: blazer_common::llm::DirectProviderCatalogEntry = serde_json::from_str(
            r#"{
                "id": "local",
                "baseUrl": "http://127.0.0.1:8081",
                "provider": "llamacpp",
                "defaultModel": "qwen4-35b-a3b",
                "contextSize": 262144,
                "modelSampling": {
                    "qwen4-35b-a3b": {
                        "thinking": { "temperature": 1.0, "top_p": 0.95, "top_k": 20, "min_p": 0.05 },
                        "plain": { "temperature": 0.7, "presence_penalty": 1.5 }
                    }
                }
            }"#,
        )
        .expect("the entry parses");

        let config = LlmConfig::from_catalog_entry(&LlmConfig::default(), entry);
        assert_eq!(
            config.model_name.as_deref(),
            Some("qwen4-35b-a3b"),
            "the fixture must name the model the block is keyed by"
        );
        let thinking = config.model_sampling_for_active_model().for_mode(true);
        assert_eq!(thinking.temperature, Some(1.0));
        assert_eq!(thinking.top_k, Some(20));
        assert_eq!(thinking.min_p, Some(0.05));

        // And it survives the trip into the config a request is built from.
        let provider = config.to_provider_config_for("local");
        assert_eq!(
            provider.model_sampling.for_mode(false).temperature,
            Some(0.7)
        );
        assert_eq!(
            provider.model_sampling.for_mode(false).presence_penalty,
            Some(1.5)
        );

        // The TOML spells it snake_case; the same shape, one mode for both.
        let toml_config: LlmConfig = toml::from_str(
            r#"
base_url = "http://127.0.0.1:8081"
provider = "llamacpp"
model_name = "qwen4-35b-a3b"
context_size = 262144

[model_sampling.qwen4-35b-a3b]
temperature = 0.9
top_k = 12
"#,
        )
        .unwrap();
        let mode = toml_config.model_sampling_for_active_model().for_mode(true);
        assert_eq!(mode.temperature, Some(0.9));
        assert_eq!(mode.top_k, Some(12));
        assert_eq!(
            toml_config
                .model_sampling_for_active_model()
                .for_mode(false)
                .temperature,
            Some(0.9),
            "the shared block answers for both modes"
        );
    }

    // ── model variants (`modelVariants` / `model_variants`) ─────────────────

    fn lora_provider(active: &str) -> LlmConfig {
        let mut config: LlmConfig = toml::from_str(
            r#"
base_url = "http://127.0.0.1:8081"
provider = "llamacpp"
context_size = 16384
models = ["qwen4-35b-a3b"]

[model_context_sizes]
"qwen4-35b-a3b" = 262144

[model_output_tokens]
"qwen4-35b-a3b" = 32768

[model_sampling.qwen4-35b-a3b]
top_k = 20
temperature = 1.0

[model_variants."qwen4-35b-a3b+lora"]
model = "qwen4-35b-a3b"
label = "Qwen4 + LoRA Blazer"

[model_variants."qwen4-35b-a3b+lora".body]
lora = [{ id = 0, scale = 1.0 }]
"#,
        )
        .unwrap();
        config.model_name = Some(active.to_string());
        config
    }

    /// The variant is a model of the provider: every list the surfaces read —
    /// the pickers, `/api/backend`, the effort ladder — has it in there.
    #[test]
    fn a_variant_is_a_model_of_the_provider() {
        let config = lora_provider("qwen4-35b-a3b+lora");
        let listed = config.advertised_models();
        assert_eq!(
            listed,
            ["qwen4-35b-a3b+lora".to_string(), "qwen4-35b-a3b".to_string()],
            "the active model first, then the rest, the variant included"
        );
        assert!(config
            .chat_models("local")
            .contains(&"qwen4-35b-a3b+lora".to_string()));
        assert_eq!(
            config.model_types("local").get("qwen4-35b-a3b+lora"),
            Some(&blazer_common::llm::ModelKind::Chat)
        );
    }

    /// Inheritance, field by field: the context window, the output cap, the
    /// sampling block and the effort ladder all answer with the real model's
    /// values while the variant is the active one.
    #[test]
    fn a_variant_inherits_every_per_model_value_from_the_model_it_points_at() {
        let config = lora_provider("qwen4-35b-a3b+lora");
        assert_eq!(config.context_size_for_active_model(), 262144);
        assert_eq!(config.max_output_tokens_for_active_model(), Some(32768));
        assert_eq!(
            config.model_sampling_for_active_model().for_mode(true).top_k,
            Some(20)
        );
        // The whole sheet is the model's: the same answer for both, because a
        // variant is that model with something switched on.
        assert_eq!(
            config.resolved_model_metadata("local", "qwen4-35b-a3b+lora"),
            config.resolved_model_metadata("local", "qwen4-35b-a3b")
        );
    }

    /// And the request it builds carries the REAL model id plus the variant's
    /// body — that is the whole point of the block.
    #[test]
    fn a_variant_request_sends_the_real_model_and_its_body() {
        let config = lora_provider("qwen4-35b-a3b+lora");
        let provider = config.to_provider_config_for("local");
        assert_eq!(provider.model_name.as_deref(), Some("qwen4-35b-a3b"));
        let variant = provider.variant.expect("the variant travels with the request");
        assert_eq!(variant.id, "qwen4-35b-a3b+lora");
        assert_eq!(variant.body.unwrap()["lora"][0]["id"], 0);

        // The real model on its own is no variant: nothing extra in its body.
        let plain = lora_provider("qwen4-35b-a3b").to_provider_config_for("local");
        assert_eq!(plain.model_name.as_deref(), Some("qwen4-35b-a3b"));
        assert!(plain.variant.is_none());
    }

    /// The variant may answer with its own numbers; the knobs it says nothing
    /// about keep coming from the model.
    #[test]
    fn a_variant_overrides_only_the_sampling_knobs_it_names() {
        let mut config = lora_provider("qwen4-35b-a3b+lora");
        config
            .model_variants
            .get_mut("qwen4-35b-a3b+lora")
            .unwrap()
            .model_sampling = serde_json::from_str(r#"{"plain": {"temperature": 0.4}}"#).unwrap();
        let block = config.model_sampling_for_active_model();
        assert_eq!(block.for_mode(false).temperature, Some(0.4), "its own number");
        assert_eq!(
            block.for_mode(false).top_k,
            Some(20),
            "and the rest is the model's"
        );
    }

    /// A text-only variant (`prompt`, no body) loads from the TOML and travels
    /// in the binding, so the request carries its system text: the real model
    /// id, and the sentence that tells it it hears.
    #[test]
    fn a_text_only_variant_loads_and_travels_in_the_binding() {
        let config: LlmConfig = toml::from_str(
            r#"
base_url = "http://127.0.0.1:8081"
provider = "llamacpp"
context_size = 16384
models = ["hearing-model"]

[model_variants."hearing-model+ear"]
model = "hearing-model"
prompt = "You receive audio attachments."
"#,
        )
        .unwrap();
        let mut config = config;
        config.model_name = Some("hearing-model+ear".to_string());

        let provider = config.to_provider_config_for("local");
        assert_eq!(provider.model_name.as_deref(), Some("hearing-model"));
        let variant = provider.variant.expect("the variant travels");
        assert_eq!(variant.id, "hearing-model+ear");
        assert_eq!(variant.prompt.as_deref(), Some("You receive audio attachments."));
        assert_eq!(variant.body, None);
    }

    /// The case the field exists for: a model that admits audio, picked under
    /// a variant's own name. The variant inherits the base model's declared
    /// input modalities — audio support, and the picker's capability row —
    /// because every lookup runs on the real model.
    #[test]
    fn a_variant_inherits_audio_from_the_model_it_points_at() {
        let mut config = lora_provider("qwen4-35b-a3b+lora");
        config.models = vec!["qwen4-35b-a3b".to_string()];
        config.model_input_modalities = BTreeMap::from([(
            "qwen4-35b-a3b".to_string(),
            vec!["text".to_string(), "audio".to_string()],
        )]);

        assert!(
            config.audio_supported_for_active_model(),
            "the variant hears because its model does"
        );
        assert!(
            !config.video_supported_for_active_model(),
            "and nothing the model does not declare leaks in"
        );
        let provider = config.to_provider_config_for("local");
        assert!(provider.audio_supported, "the request knows it hears");

        let caps = config.model_capabilities();
        assert_eq!(
            caps.get("qwen4-35b-a3b+lora").map(Vec::as_slice),
            Some(["audio".to_string()].as_slice()),
            "the picker shows the variant with the audio it inherits: {caps:?}"
        );

        // The base model itself keeps hearing; a text model under a variant
        // of a text model does not gain audio it never declared.
        let mut plain = lora_provider("qwen4-35b-a3b");
        plain.model_input_modalities = BTreeMap::from([(
            "qwen4-35b-a3b".to_string(),
            vec!["text".to_string()],
        )]);
        assert!(!plain.audio_supported_for_active_model());
    }

    /// A hand-written block that names a key Blazer writes itself is refused at
    /// load, with the key in the message: silence would leave the person with a
    /// file that says something Blazer will not do.
    #[test]
    fn a_variant_body_that_names_a_managed_key_fails_the_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(
            &path,
            r#"
[llm]
base_url = "http://127.0.0.1:8081"
provider = "llamacpp"
context_size = 16384
models = ["qwen4-35b-a3b"]

[llm.model_variants."qwen4-35b-a3b+lora"]
model = "qwen4-35b-a3b"

[llm.model_variants."qwen4-35b-a3b+lora".body]
lora = [{ id = 0, scale = 1.0 }]
temperature = 0.4
"#,
        )
        .unwrap();

        let error = Config::load(&path).expect_err("a managed key must fail the load");
        let message = format!("{error:#}");
        assert!(message.contains("'temperature'"), "{message}");
        assert!(message.contains("qwen4-35b-a3b+lora"), "{message}");
    }

    /// `modelTemperatures`/`modelTopP` are the same layer the block is: a file
    /// written before this lot keeps meaning what it meant, and an explicit
    /// block wins where both speak.
    #[test]
    fn the_older_per_model_maps_fill_the_block_and_lose_to_it() {
        let legacy: LlmConfig = toml::from_str(
            r#"
base_url = "http://127.0.0.1:8081"
model_name = "ornith-1.0-35b"
context_size = 32768

[model_temperatures]
"ornith-1.0-35b" = 0.4

[model_top_p]
"ornith-1.0-35b" = 0.8
"#,
        )
        .unwrap();
        let block = legacy.model_sampling_for_active_model();
        assert_eq!(block.for_mode(true).temperature, Some(0.4));
        assert_eq!(block.for_mode(false).top_p, Some(0.8));

        let both: LlmConfig = toml::from_str(
            r#"
base_url = "http://127.0.0.1:8081"
model_name = "ornith-1.0-35b"
context_size = 32768

[model_temperatures]
"ornith-1.0-35b" = 0.4

[model_sampling."ornith-1.0-35b"]
temperature = 0.65
"#,
        )
        .unwrap();
        assert_eq!(
            both.model_sampling_for_active_model()
                .for_mode(true)
                .temperature,
            Some(0.65)
        );
    }

    #[test]
    fn the_default_order_leads_with_parallel() {
        use blazer_core::tools::web::SearchProvider;
        let tools = ToolsConfig::default();
        assert_eq!(
            tools.search_order(),
            vec![
                SearchProvider::Parallel,
                SearchProvider::Exa,
                SearchProvider::Tavily
            ]
        );
    }

    #[test]
    fn a_typo_in_the_order_drops_that_entry_not_the_whole_chain() {
        use blazer_core::tools::web::SearchProvider;
        // Search going dark because of one misspelt word would be a far worse
        // failure than quietly ignoring it.
        let tools = ToolsConfig {
            search_order: Some(vec!["tavily".into(), "paralell".into(), "exa".into()]),
            ..Default::default()
        };
        assert_eq!(
            tools.search_order(),
            vec![SearchProvider::Tavily, SearchProvider::Exa]
        );
    }

    #[test]
    fn a_repeated_provider_is_listed_once() {
        use blazer_core::tools::web::SearchProvider;
        let tools = ToolsConfig {
            search_order: Some(vec!["exa".into(), "exa".into()]),
            ..Default::default()
        };
        assert_eq!(tools.search_order(), vec![SearchProvider::Exa]);
    }

    #[test]
    fn an_order_of_nothing_recognisable_falls_back_to_the_default() {
        // Otherwise a config full of typos would leave an empty chain and every
        // search would fail with "no provider configured", which points at the
        // wrong thing entirely.
        let tools = ToolsConfig {
            search_order: Some(vec!["brave".into(), "bing".into()]),
            ..Default::default()
        };
        assert_eq!(tools.search_order(), DEFAULT_SEARCH_ORDER.to_vec());
    }

    #[test]
    fn an_inline_key_beats_the_env_var_and_blank_means_unset() {
        use blazer_core::tools::web::SearchProvider;
        std::env::set_var("BLAZER_TEST_TAVILY_KEY", "from-env");
        let tools = ToolsConfig {
            parallel_api_key: Some("inline-parallel".into()),
            tavily_api_key: Some("   ".into()),
            tavily_api_key_env: Some("BLAZER_TEST_TAVILY_KEY".into()),
            ..Default::default()
        };
        assert_eq!(
            tools
                .configured_search_key(SearchProvider::Parallel)
                .as_deref(),
            Some("inline-parallel")
        );
        assert_eq!(
            tools
                .configured_search_key(SearchProvider::Tavily)
                .as_deref(),
            Some("from-env"),
            "a blank inline value is unset, not an override with an empty key"
        );
        assert_eq!(tools.configured_search_key(SearchProvider::Exa), None);
        std::env::remove_var("BLAZER_TEST_TAVILY_KEY");
    }

    #[test]
    fn pick_exa_key_prefers_stored_over_config() {
        let tools = ToolsConfig {
            exa_api_key: Some("inline-key".into()),
            exa_api_key_env: None,
            ..Default::default()
        };
        assert_eq!(
            pick_exa_key(Some("stored-key".into()), &tools),
            Some("stored-key".into())
        );
    }

    #[test]
    fn pick_exa_key_falls_back_to_inline_when_no_stored() {
        let tools = ToolsConfig {
            exa_api_key: Some("inline-key".into()),
            exa_api_key_env: None,
            ..Default::default()
        };
        assert_eq!(pick_exa_key(None, &tools), Some("inline-key".into()));
    }

    #[test]
    fn pick_exa_key_ignores_blank_stored() {
        let tools = ToolsConfig {
            exa_api_key: Some("inline-key".into()),
            exa_api_key_env: None,
            ..Default::default()
        };
        assert_eq!(
            pick_exa_key(Some("   ".into()), &tools),
            Some("inline-key".into())
        );
    }

    #[test]
    fn pick_exa_key_returns_none_when_nothing_set() {
        let tools = ToolsConfig {
            exa_api_key: None,
            exa_api_key_env: None,
            ..Default::default()
        };
        assert_eq!(pick_exa_key(None, &tools), None);
    }

    #[test]
    fn reasoning_effort_for_active_model_looks_up_per_model_map() {
        // The bug this replaces: reasoning_effort used to be one flat value per
        // provider, so a provider hosting many models (OpenRouter) could not
        // give each model its own effort. Now it's keyed by model id, mirroring
        // model_context_sizes/context_size_for_active_model exactly.
        let mut config = LlmConfig {
            model_name: Some("gpt-5".into()),
            ..LlmConfig::default()
        };
        config
            .model_reasoning_efforts
            .insert("gpt-5".into(), "high".into());
        config
            .model_reasoning_efforts
            .insert("gpt-5-mini".into(), "low".into());

        assert_eq!(
            config.reasoning_effort_for_active_model(),
            Some("high".into())
        );

        config.model_name = Some("gpt-5-mini".into());
        assert_eq!(
            config.reasoning_effort_for_active_model(),
            Some("low".into())
        );

        // A model with no entry in the map gets no override (falls back to
        // per-model heuristics further down the stack).
        config.model_name = Some("unmapped-model".into());
        assert_eq!(config.reasoning_effort_for_active_model(), None);

        // No active model at all → no override either.
        config.model_name = None;
        assert_eq!(config.reasoning_effort_for_active_model(), None);
    }

    #[test]
    fn an_address_says_where_an_endpoint_lives() {
        use ProviderSource::*;
        for (url, where_) in [
            ("http://localhost:8081", Local),
            ("http://127.0.0.1:1234/v1", Local),
            ("http://[::1]:8080", Local),
            ("http://192.168.0.7:8080", Lan),
            ("http://172.20.0.3:8080", Lan),
            ("http://100.100.1.2:11434", Lan),
            ("http://model-box:8081", Lan),
            ("http://nas.local:8081", Lan),
            ("http://host.docker.internal:11434/v1", Lan),
            ("https://box.tail1234.ts.net/v1", Lan),
            ("https://api.example.com/v1", Cloud),
            ("https://10.example.com/v1", Cloud),
            ("http://100.20.1.2/v1", Cloud),
        ] {
            assert_eq!(ProviderSource::infer_from_base_url(url), where_, "{url}");
        }
    }

    #[test]
    fn a_provider_with_no_source_is_where_its_address_says() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(
            &path,
            r#"
[providers.far]
base_url = "https://api.example.com/v1"
context_size = 32768
[providers.near]
base_url = "http://model-box:8081"
context_size = 32768
[providers.said]
base_url = "https://models.example.com/v1"
source = "lan"
context_size = 32768
"#,
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.providers["far"].source, ProviderSource::Cloud);
        assert_eq!(config.providers["near"].source, ProviderSource::Lan);
        assert_eq!(config.providers["said"].source, ProviderSource::Lan, "what is said stays");
    }

    #[test]
    fn context_size_prefers_user_declared_per_model_over_flat_fallback() {
        let mut cfg = LlmConfig {
            model_name: Some("ornith-1.0-35b".into()),
            context_size: 16_384,
            ..LlmConfig::default()
        };
        cfg.model_context_sizes
            .insert("ornith-1.0-35b".to_string(), 262_144);
        assert_eq!(cfg.context_size_for_active_model(), 262_144);
    }

    #[test]
    fn context_size_falls_back_to_flat_when_no_per_model_entry() {
        let cfg = LlmConfig {
            model_name: Some("some-model".into()),
            context_size: 16_384,
            ..LlmConfig::default()
        };
        assert_eq!(cfg.context_size_for_active_model(), 16_384);
    }

    /// A catalogue shaped like a cloud aggregator: one model models.dev
    /// publishes at 1M, and a flat provider figure that is not that model's.
    fn catalog_with_one_million_window() -> blazer_common::models_dev::IndexedCatalog {
        use blazer_common::llm::DirectProviderCatalogEntry;
        blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(vec![
            DirectProviderCatalogEntry {
                id: "openrouter".into(),
                base_url: "https://openrouter.ai/api/v1".into(),
                models: vec!["fireworks/ember-1".into()],
                model_context_sizes: [("fireworks/ember-1".to_string(), 1_000_000u32)]
                    .into_iter()
                    .collect(),
                context_size: Some(131_072),
                ..Default::default()
            },
        ]))
    }

    /// The live finding of 15-12, as one number. The bar painted
    /// «98.3k/1.0M» for an OpenRouter model and the session compacted at 90%
    /// of 262 144 («Sesión compactada · 239.0k → 4.7k», Part 3): the agent of a
    /// cloud provider was built with the provider's flat figure, which is a
    /// default it was created with and not the window of the model it serves.
    ///
    /// Seen failing before the fix, through the call the turn used then
    /// (`context_size_for_active_model`): 262 144 against this 1 000 000.
    #[test]
    fn the_agents_window_is_the_catalogued_one_for_a_cloud_provider() {
        let cfg = LlmConfig {
            model_name: Some("fireworks/ember-1".into()),
            context_size: 262_144,
            source: ProviderSource::Cloud,
            base_url: "https://openrouter.ai/api/v1".into(),
            ..LlmConfig::default()
        };
        let catalog = catalog_with_one_million_window();
        let window = cfg.context_window_tokens_for("openrouter", "fireworks/ember-1", &catalog);
        assert_eq!(window, 1_000_000, "the window the bar paints");
        let compaction = blazer_core::compaction::CompactionConfig {
            max_context_tokens: window,
            ..Default::default()
        };
        assert_eq!(
            compaction.trigger_threshold(),
            900_000,
            "0,90 of 1M, not 0,90 of 262k"
        );
    }

    /// The other half of the same rule: a llama.cpp started with `-c 450000`
    /// holds 450k whatever the weights could. Its configured window is the
    /// real ceiling of that server and beats what models.dev says the model
    /// can hold.
    #[test]
    fn a_local_endpoints_configured_window_beats_the_catalog() {
        let cfg = LlmConfig {
            model_name: Some("fireworks/ember-1".into()),
            context_size: 450_000,
            source: ProviderSource::Lan,
            base_url: "http://192.168.1.9:8080/v1".into(),
            ..LlmConfig::default()
        };
        let catalog = catalog_with_one_million_window();
        assert_eq!(
            cfg.context_window_tokens_for("local", "fireworks/ember-1", &catalog),
            450_000,
            "the window the bar paints, and the one the agent compacts at"
        );
    }

    /// A provider nobody gave a window to runs with 32k, not 16k (decision of
    /// 10-12): the same number the web's selector reports as «the default»
    /// while saying the window is unknown, and the one the TUI reads back
    /// through `/api/backend`.
    #[test]
    fn a_provider_that_declares_no_window_defaults_to_32k() {
        let cfg = LlmConfig {
            model_name: Some("undocumented".into()),
            ..LlmConfig::default()
        };
        assert_eq!(cfg.context_size_for_active_model(), 32_768);
    }

    #[test]
    fn max_output_tokens_prefers_per_model_over_provider_flat() {
        // The per-model value (user override or models.dev `limit.output`,
        // both stored in `model_output_tokens`) beats the provider-level
        // max_tokens, and the built ProviderConfig carries the resolved value.
        let mut cfg = LlmConfig {
            model_name: Some("k3".into()),
            max_tokens: Some(8_192),
            ..LlmConfig::default()
        };
        cfg.model_output_tokens.insert("k3".into(), 131_072);
        assert_eq!(cfg.max_output_tokens_for_active_model(), Some(131_072));
        assert_eq!(cfg.to_provider_config().max_tokens, Some(131_072));

        // Suffix-insensitive lookup, same as model_context_sizes.
        cfg.model_name = Some("kimi-for-coding/k3".into());
        assert_eq!(cfg.max_output_tokens_for_active_model(), Some(131_072));
    }

    #[test]
    fn max_output_tokens_falls_back_to_provider_flat_then_none() {
        // No per-model entry → provider-level max_tokens.
        let cfg = LlmConfig {
            model_name: Some("some-model".into()),
            max_tokens: Some(8_192),
            ..LlmConfig::default()
        };
        assert_eq!(cfg.max_output_tokens_for_active_model(), Some(8_192));
        assert_eq!(cfg.to_provider_config().max_tokens, Some(8_192));

        // Nothing declared at any level → None: the request omits max_tokens.
        let unset = LlmConfig {
            model_name: Some("some-model".into()),
            max_tokens: None,
            ..LlmConfig::default()
        };
        assert_eq!(unset.max_output_tokens_for_active_model(), None);
        assert_eq!(unset.to_provider_config().max_tokens, None);

        // A zero provider-level value counts as "unset" too → None.
        let zero = LlmConfig {
            model_name: Some("some-model".into()),
            max_tokens: Some(0),
            ..LlmConfig::default()
        };
        assert_eq!(zero.max_output_tokens_for_active_model(), None);
    }

    #[test]
    fn model_output_tokens_parse_from_toml() {
        let cfg: LlmConfig = toml::from_str(
            r#"
base_url = "http://localhost:8081"
context_size = 8192
temperature = 0.2
max_tokens = 4096
top_p = 0.95
stop_sequences = []
model_name = "m1"
model_output_tokens = { m1 = 65536, m2 = 8192 }
"#,
        )
        .unwrap();
        assert_eq!(cfg.model_output_tokens.get("m1"), Some(&65_536));
        assert_eq!(cfg.max_output_tokens_for_active_model(), Some(65_536));
        assert_eq!(cfg.to_provider_config().max_tokens, Some(65_536));
    }

    #[test]
    fn preserve_reasoning_defaults_on_and_parses_from_toml() {
        // Absent = on: the round-trip is the default, so every config written
        // before the toggle existed behaves exactly as it does now.
        let absent: LlmConfig = toml::from_str(
            r#"
base_url = "http://localhost:8081"
context_size = 8192
temperature = 0.2
top_p = 0.95
stop_sequences = []
model_name = "m1"
"#,
        )
        .unwrap();
        assert!(absent.preserve_reasoning.is_none());
        assert!(absent.to_provider_config().preserve_reasoning);

        // Explicit off reaches the wire clients.
        let off: LlmConfig = toml::from_str(
            r#"
base_url = "http://localhost:8081"
context_size = 8192
temperature = 0.2
top_p = 0.95
stop_sequences = []
model_name = "m1"
preserve_reasoning = false
"#,
        )
        .unwrap();
        assert_eq!(off.preserve_reasoning, Some(false));
        assert!(!off.to_provider_config().preserve_reasoning);
    }

    /// Lote 163: the switch, in the shape a file may carry it. Absent is on —
    /// which is what every `blazer-server.toml` written before this says — and
    /// `enabled = false` is what keeps a provider in the file and out of use.
    #[test]
    fn a_provider_is_enabled_unless_the_toml_says_otherwise() {
        let absent: LlmConfig = toml::from_str(
            r#"
base_url = "http://localhost:8081"
context_size = 8192
model_name = "m1"
"#,
        )
        .unwrap();
        assert!(absent.enabled.is_none());
        assert!(absent.is_enabled());

        let on: LlmConfig = toml::from_str(
            r#"
base_url = "http://localhost:8081"
context_size = 8192
model_name = "m1"
enabled = true
"#,
        )
        .unwrap();
        assert!(on.is_enabled());

        let off: LlmConfig = toml::from_str(
            r#"
base_url = "http://localhost:8081"
context_size = 8192
model_name = "m1"
enabled = false
"#,
        )
        .unwrap();
        assert_eq!(off.enabled, Some(false));
        assert!(!off.is_enabled());

        // The same answer when the provider comes from `providers.json`: the
        // entry's switch travels into the config the runtime is built from.
        let entry: blazer_common::llm::DirectProviderCatalogEntry =
            serde_json::from_str(r#"{"id":"lapsed","baseUrl":"https://x/v1","models":["m"],"enabled":false}"#)
                .unwrap();
        let from_store = LlmConfig::from_catalog_entry(&LlmConfig::default(), entry);
        assert!(!from_store.is_enabled());

        let entry: blazer_common::llm::DirectProviderCatalogEntry =
            serde_json::from_str(r#"{"id":"mine","baseUrl":"https://x/v1","models":["m"]}"#).unwrap();
        let from_store = LlmConfig::from_catalog_entry(&LlmConfig::default(), entry);
        assert!(from_store.is_enabled());
    }

    /// The catalogue a child agent is built with is the providers that are on:
    /// a profile pinned to a provider somebody switched off must not be able to
    /// dial it (lote 163).
    #[test]
    fn the_agent_provider_catalog_leaves_out_the_switched_off_provider() {
        let mut config = Config::default();
        config.providers.insert(
            "alpha".into(),
            LlmConfig {
                base_url: "http://127.0.0.1:9/v1".into(),
                model_name: Some("alpha-model".into()),
                models: vec!["alpha-model".into()],
                ..LlmConfig::default()
            },
        );
        config.providers.insert(
            "lapsed".into(),
            LlmConfig {
                base_url: "http://127.0.0.1:10/v1".into(),
                model_name: Some("lapsed-model".into()),
                models: vec!["lapsed-model".into()],
                enabled: Some(false),
                ..LlmConfig::default()
            },
        );

        let catalog = config.agent_provider_catalog();
        assert!(catalog.contains_key("alpha"));
        assert!(
            !catalog.contains_key("lapsed"),
            "a switched-off provider is not a choice for a child agent"
        );
        assert_eq!(
            catalog["alpha"].model_name.as_deref(),
            Some("alpha-model"),
            "and the enabled one is untouched"
        );
    }

    #[test]
    fn max_tokens_is_optional_in_toml_and_resolves_to_none() {
        // Without a `max_tokens` key the provider declares no cap: the built
        // ProviderConfig carries None and the request omits the field.
        let cfg: LlmConfig = toml::from_str(
            r#"
base_url = "http://localhost:8081"
context_size = 8192
temperature = 0.2
top_p = 0.95
stop_sequences = []
model_name = "m1"
"#,
        )
        .unwrap();
        assert_eq!(cfg.max_tokens, None);
        assert_eq!(cfg.max_output_tokens_for_active_model(), None);
        assert_eq!(cfg.to_provider_config().max_tokens, None);
    }

    #[test]
    fn agent_config_parses_generation_defaults() {
        let toml = r#"
[llm]
base_url = "http://localhost:8081"
context_size = 16384
temperature = 0.2
max_tokens = 8192
top_p = 0.95
stop_sequences = []

[agent]
max_iterations = 50
tool_timeout_seconds = 30
auto_approve_read_only = true

[agent.generation.defaults]
temperature = 0.9
enable_thinking = true

[agent.generation.per_type.execute]
temperature = 0.5
enable_thinking = false
"#;
        let config: Config = toml::from_str(toml).unwrap();
        assert_eq!(config.agent.generation.defaults.temperature, Some(0.9));
        assert_eq!(config.agent.generation.defaults.enable_thinking, Some(true));
        let exec = config.agent.generation.per_type.get("execute").unwrap();
        assert_eq!(exec.temperature, Some(0.5));
        assert_eq!(exec.enable_thinking, Some(false));
    }

    #[test]
    fn agent_profiles_parse_from_toml() {
        let toml_content = r#"
[llm]
base_url = "http://localhost:8081"
context_size = 16384
temperature = 0.2
max_tokens = 8192
top_p = 0.95
stop_sequences = []

[agent]
max_iterations = 50
tool_timeout_seconds = 30
auto_approve_read_only = true

[agents.fast-explore]
base = "explore"
provider = "deepseek"

[agents.fast-explore.generation]
temperature = 0.9

[agents.local-execute]
base = "execute"
"#;
        let config: Config = toml::from_str(toml_content).unwrap();
        // resolve_env_placeholders merges config.agents into agent.generation.profiles
        let mut config = config;
        config.resolve_env_placeholders();
        let profiles = &config.agent.generation.profiles;
        assert!(
            profiles.contains_key("fast-explore"),
            "fast-explore profile must exist"
        );
        assert_eq!(profiles["fast-explore"].base, "explore");
        assert_eq!(
            profiles["fast-explore"].provider.as_deref(),
            Some("deepseek")
        );
        assert_eq!(profiles["fast-explore"].generation.temperature, Some(0.9));
        assert!(profiles.contains_key("local-execute"));
        assert_eq!(profiles["local-execute"].provider, None);
    }

    #[test]
    fn claude_code_skills_enabled_defaults_true_and_parses_from_toml() {
        let base = r#"
[llm]
base_url = "http://localhost:8081"
context_size = 16384
temperature = 0.2
max_tokens = 8192
top_p = 0.95
stop_sequences = []

[agent]
max_iterations = 50
tool_timeout_seconds = 30
auto_approve_read_only = true
"#;
        // Absent → default true (import Claude skills/memory read-only).
        let config: Config = toml::from_str(base).unwrap();
        assert!(config.agent.claude_code_skills_enabled);

        // Explicit false parses (full isolation from ~/.claude).
        let config: Config =
            toml::from_str(&format!("{base}\nclaude_code_skills_enabled = false\n")).unwrap();
        assert!(!config.agent.claude_code_skills_enabled);
    }

    #[test]
    fn backend_config_model_fields_default_none_and_roundtrip() {
        // Legacy toml with only providers → models default to None (back-compat).
        let legacy: BackendConfig = toml::from_str(r#"vision_provider = "p1""#).unwrap();
        assert_eq!(legacy.vision_provider.as_deref(), Some("p1"));
        assert_eq!(legacy.vision_model, None);

        // New toml carrying a model round-trips.
        let with_model: BackendConfig =
            toml::from_str("vision_provider = \"p1\"\nvision_model = \"glm-4.6v\"").unwrap();
        assert_eq!(with_model.vision_model.as_deref(), Some("glm-4.6v"));
    }

    #[test]
    fn tool_mode_toml_parses_and_resolves_for_active_model() {
        // Provider-level default flows into the resolved ProviderConfig.
        let cfg: LlmConfig = toml::from_str(
            r#"
base_url = "http://localhost:8081"
context_size = 8192
temperature = 0.2
max_tokens = 4096
top_p = 0.95
stop_sequences = []
model_name = "m1"
tool_mode = "native"
"#,
        )
        .unwrap();
        assert_eq!(
            cfg.tool_mode_for_active_model(),
            blazer_common::llm::ToolMode::Native
        );
        assert_eq!(
            cfg.to_provider_config().tool_mode,
            Some(blazer_common::llm::ToolMode::Native)
        );

        // Unknown values degrade to Text (never break the config load).
        let mut bad = LlmConfig::default();
        bad.tool_mode = Some("bogus".into());
        assert_eq!(
            bad.tool_mode_for_active_model(),
            blazer_common::llm::ToolMode::Text
        );

        // No tool_mode anywhere → Text (the default protocol).
        assert_eq!(
            LlmConfig::default().tool_mode_for_active_model(),
            blazer_common::llm::ToolMode::Text
        );
    }

    #[test]
    fn tool_mode_per_model_override_and_auto_flag() {
        use blazer_common::llm::ToolMode;

        // Per-model override beats the provider default, both directions.
        let mut cfg = LlmConfig {
            model_name: Some("m-native".into()),
            tool_mode: Some("text".into()),
            ..LlmConfig::default()
        };
        cfg.model_tool_modes
            .insert("m-native".into(), "native".into());
        assert_eq!(cfg.tool_mode_for_active_model(), ToolMode::Native);

        cfg.model_name = Some("m-text".into());
        cfg.model_tool_modes.insert("m-text".into(), "text".into());
        cfg.tool_mode = Some("native".into());
        assert_eq!(cfg.tool_mode_for_active_model(), ToolMode::Text);

        // Auto resolves through the catalog tool_call flag (gap-filled map) —
        // needs a model WITHOUT a per-model override, which would win instead.
        let mut auto = LlmConfig {
            model_name: Some("m-auto".into()),
            tool_mode: Some("auto".into()),
            ..LlmConfig::default()
        };
        auto.model_tool_call.insert("m-auto".into(), true);
        assert_eq!(auto.tool_mode_for_active_model(), ToolMode::Native);
        auto.model_tool_call.insert("m-auto".into(), false);
        assert_eq!(auto.tool_mode_for_active_model(), ToolMode::Text);
    }

    /// Minimal valid provider table the option-table tests can extend.
    const PROVIDER_TOML: &str = r#"
base_url = "http://localhost:8081"
context_size = 8192
temperature = 0.2
top_p = 0.95
stop_sequences = []
"#;

    #[test]
    fn provider_and_request_options_parse_from_toml() {
        let cfg: LlmConfig = toml::from_str(&format!(
            r#"
{PROVIDER_TOML}
provider = "openai"

[provider_options]
apiKey = "sk-raw"
baseURL = "https://api.openai.com/v1"
organization = "org-1"

[provider_options.headers]
X-Custom = "yes"

[request_options]
reasoningEffort = "high"
maxTokens = 1024

[request_options.metadata]
traceId = "t-1"
"#,
        ))
        .unwrap();

        // Raw tables arrive verbatim — lowering happens later, per dialect.
        assert_eq!(
            cfg.provider_options.get("apiKey"),
            Some(&toml::Value::String("sk-raw".into()))
        );
        assert_eq!(
            cfg.request_options.get("reasoningEffort"),
            Some(&toml::Value::String("high".into()))
        );
        assert_eq!(
            cfg.request_options["metadata"]["traceId"],
            toml::Value::String("t-1".into())
        );

        // And the TOML→JSON bridge keeps the nesting intact.
        let json = toml_options_to_json(&cfg.request_options);
        assert_eq!(json["maxTokens"], serde_json::json!(1024));
        assert_eq!(json["metadata"]["traceId"], serde_json::json!("t-1"));
    }

    #[test]
    fn cascade_merge_joins_keys_nearer_wins_and_never_creates_providers() {
        // Two real files stand in for the nearer/farther cascade layers; the
        // merge itself is filesystem-independent (find_config_files is walked
        // only by Config::load, which tests cannot drive hermetically).
        let dir = tempfile::tempdir().unwrap();
        let near_path = dir.path().join("blazer-server.toml");
        let far_path = dir.path().join("config.toml");

        let near_text = format!(
            r#"
[providers.main]
{PROVIDER_TOML}

[providers.main.provider_options]
apiKey = "near-key"
organization = "near-org"

[providers.main.request_options]
reasoningEffort = "high"
"#
        );
        let far_text = format!(
            r#"
[providers.main]
{PROVIDER_TOML}

[providers.main.provider_options]
apiKey = "far-key"
project = "far-project"

[providers.main.request_options]
reasoningEffort = "low"
maxTokens = 2048

[providers.far-only]
{PROVIDER_TOML}

[providers.far-only.provider_options]
apiKey = "should-never-appear"
"#
        );
        std::fs::write(&near_path, &near_text).unwrap();
        std::fs::write(&far_path, &far_text).unwrap();

        let mut config: Config =
            toml::from_str(&std::fs::read_to_string(&near_path).unwrap()).unwrap();
        let layer: Config = toml::from_str(&std::fs::read_to_string(&far_path).unwrap()).unwrap();
        Config::merge_provider_options_layer(&mut config, &layer);

        let main = &config.providers["main"];
        // Distinct keys from both layers join.
        assert_eq!(
            main.provider_options.get("project"),
            Some(&toml::Value::String("far-project".into()))
        );
        assert_eq!(
            main.request_options.get("maxTokens"),
            Some(&toml::Value::Integer(2048))
        );
        // Same key → the nearer file wins.
        assert_eq!(
            main.provider_options.get("apiKey"),
            Some(&toml::Value::String("near-key".into()))
        );
        assert_eq!(
            main.request_options.get("reasoningEffort"),
            Some(&toml::Value::String("high".into()))
        );
        // A provider present ONLY in the farther file is not created.
        assert!(!config.providers.contains_key("far-only"));
    }

    #[test]
    fn to_provider_config_for_applies_provider_channel_base_url_and_api_key() {
        // OpenAI dialect: baseURL overrides base_url, apiKey fills the key
        // when neither api_key nor api_key_env resolves one.
        let cfg: LlmConfig = toml::from_str(&format!(
            r#"
{PROVIDER_TOML}
provider = "openai"

[provider_options]
apiKey = "sk-from-options"
baseURL = "https://override.example/v1"
"#
        ))
        .unwrap();
        let resolved = cfg.to_provider_config_for("main");
        assert_eq!(resolved.base_url, "https://override.example/v1");
        assert_eq!(resolved.api_key.as_deref(), Some("sk-from-options"));

        // Anthropic dialect: the lowered x-api-key header also fills api_key.
        let cfg: LlmConfig = toml::from_str(&format!(
            r#"
{PROVIDER_TOML}
provider = "anthropic"

[provider_options]
apiKey = "sk-ant-options"
"#
        ))
        .unwrap();
        assert_eq!(
            cfg.to_provider_config_for("main").api_key.as_deref(),
            Some("sk-ant-options")
        );

        // An explicit api_key always beats the lowered header.
        let cfg: LlmConfig = toml::from_str(&format!(
            r#"
{PROVIDER_TOML}
provider = "openai"
api_key = "sk-explicit"

[provider_options]
apiKey = "sk-from-options"
"#
        ))
        .unwrap();
        assert_eq!(
            cfg.to_provider_config_for("main").api_key.as_deref(),
            Some("sk-explicit")
        );

        // Without provider_options nothing changes (legacy behavior).
        let cfg: LlmConfig = toml::from_str(PROVIDER_TOML).unwrap();
        let resolved = cfg.to_provider_config_for("main");
        assert_eq!(resolved.base_url, "http://localhost:8081");
    }

    /// Point the auth store at a scratch file holding one ChatGPT account.
    ///
    /// Takes the crate-wide env lock and an `EnvOverride` that restores the
    /// variable on drop, both from `backend::tests`. Not a local pair: the
    /// backend's own tests redirect the same store through `BLAZER_AUTH_FILE`
    /// — so a second lock would be no lock, and forgetting the restore would
    /// point every later test at this scratch file.
    fn scratch_chatgpt_store(
        name: &str,
        account_id: Option<&str>,
    ) -> (
        crate::backend::tests::EnvOverride,
        std::sync::MutexGuard<'static, ()>,
    ) {
        let guard = crate::backend::tests::env_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = blazer_common::machine_guard::unique_temp_dir("blazer-cfg-auth")
            .join(format!("{name}.json"));
        let override_guard = crate::backend::tests::EnvOverride::set("BLAZER_AUTH_FILE", &path);
        let mut store = blazer_common::auth::AuthStore::default();
        store.set_oauth_token(
            "server",
            "chatgpt",
            blazer_common::chatgpt_oauth::StoredTokens {
                access_token: "at-subscription".into(),
                refresh_token: Some("rt".into()),
                expires_at: Some(9_000_000_000),
                account_id: account_id.map(ToOwned::to_owned),
                signin: None,
                client_id: None,
                host_id: None,
            }
            .to_credential(),
        );
        store.save().unwrap();
        (override_guard, guard)
    }

    #[test]
    fn the_chatgpt_id_overwrites_whatever_the_config_file_holds() {
        // A subscription is an account, not a provider with a base URL. What
        // `providers.json` carries for this id is stale or a guess, and a
        // request on a subscription must not inherit it.
        let (_env, _guard) = scratch_chatgpt_store("cfg-chatgpt", Some("acct-xyz"));
        let cfg: LlmConfig = toml::from_str(&format!(
            r#"
{PROVIDER_TOML}
provider = "openai_compat"
model_name = "gpt-5"
"#
        ))
        .unwrap();

        let resolved = cfg.to_provider_config_for("chatgpt");

        assert_eq!(
            resolved.provider,
            blazer_common::llm::ProviderKind::OpenAiResponses,
            "the subscription only answers on /responses"
        );
        assert_eq!(
            resolved.base_url,
            blazer_common::chatgpt_oauth::SUBSCRIPTION_ENDPOINT,
            "not the localhost:8081 the file says"
        );
        assert_eq!(resolved.api_key.as_deref(), Some("at-subscription"));
        assert!(
            resolved.extra_headers.contains(&(
                blazer_common::chatgpt_oauth::ACCOUNT_HEADER.to_string(),
                "acct-xyz".to_string()
            )),
            "the bearer alone looks valid and gets rejected: {:?}",
            resolved.extra_headers
        );
        // And the server identifies itself as Blazer too, not as Codex.
        assert!(resolved
            .extra_headers
            .contains(&("originator".to_string(), "blazer".to_string())));
    }

    #[test]
    fn another_provider_id_is_untouched_by_the_chatgpt_arm() {
        // The override keys off the id alone, so a linked account must not
        // rewrite every other provider on the box.
        let (_env, _guard) = scratch_chatgpt_store("cfg-other", None);
        let cfg: LlmConfig = toml::from_str(&format!(
            r#"
{PROVIDER_TOML}
provider = "openai_compat"
"#
        ))
        .unwrap();

        let resolved = cfg.to_provider_config_for("main");

        assert_eq!(resolved.base_url, "http://localhost:8081");
        assert_ne!(resolved.api_key.as_deref(), Some("at-subscription"));
    }

    #[test]
    fn to_provider_config_for_wires_extra_headers_and_body() {
        let cfg: LlmConfig = toml::from_str(&format!(
            r#"
{PROVIDER_TOML}
provider = "openai"

[provider_options]
apiKey = "sk-raw"
organization = "org-1"

[provider_options.headers]
X-Custom = "yes"

[provider_options.body.vendorField]
nested = true
"#
        ))
        .unwrap();
        let resolved = cfg.to_provider_config_for("main");

        // The auth header traveled via api_key — it must NOT be re-forwarded.
        assert_eq!(resolved.api_key.as_deref(), Some("sk-raw"));
        assert!(
            !resolved
                .extra_headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("authorization")),
            "extra_headers: {:?}",
            resolved.extra_headers
        );
        // The remaining lowered headers are wired through.
        assert!(resolved
            .extra_headers
            .contains(&("OpenAI-Organization".to_string(), "org-1".to_string())));
        assert!(resolved
            .extra_headers
            .contains(&("X-Custom".to_string(), "yes".to_string())));
        // Provider-channel body becomes the guarded extra_body layer.
        assert_eq!(
            resolved.extra_body,
            Some(serde_json::json!({"vendorField": {"nested": true}}))
        );
    }

    // ---- Zone A: [tools.web] + web_filter workload ----

    #[test]
    fn tools_web_missing_section_yields_legacy_defaults() {
        let config: Config = toml::from_str(
            r#"
[llm]
base_url = "http://localhost:8081"
context_size = 16384
temperature = 0.2
max_tokens = 8192
top_p = 0.95
stop_sequences = []
"#,
        )
        .unwrap();
        assert!(!config.tools.web.search_filter_enabled);
        assert_eq!(config.tools.web.filter_min_results, 8);
        assert_eq!(config.tools.web.filter_keep, 8);
        assert_eq!(config.tools.web.fetch_mode, "context");
    }

    #[test]
    fn tools_web_partial_section_merges_with_defaults() {
        let config: Config = toml::from_str(
            r#"
[tools.web]
filter_keep = 5
"#,
        )
        .unwrap();
        assert!(!config.tools.web.search_filter_enabled);
        assert_eq!(config.tools.web.filter_min_results, 8);
        assert_eq!(config.tools.web.filter_keep, 5);
        assert_eq!(config.tools.web.fetch_mode, "context");
    }

    #[test]
    fn tools_web_full_section_parses_every_key() {
        let config: Config = toml::from_str(
            r#"
[tools.web]
search_filter_enabled = true
filter_min_results = 12
filter_keep = 6
fetch_mode = "file"
"#,
        )
        .unwrap();
        assert!(config.tools.web.search_filter_enabled);
        assert_eq!(config.tools.web.filter_min_results, 12);
        assert_eq!(config.tools.web.filter_keep, 6);
        assert_eq!(config.tools.web.fetch_mode, "file");
    }

    #[test]
    fn backend_web_filter_workload_parses_and_resolves() {
        let config: Config = toml::from_str(
            r#"
[backend]
web_filter_provider = "cheap"
web_filter_model = "qwen3-4b"
decision_provider_id = "cheap"
decision_model = "d1-2B"
decision_threshold = 0.4

[providers.cheap]
provider = "openai_compat"
base_url = "http://localhost:9000"
context_size = 8192
temperature = 0.2
max_tokens = 2048
top_p = 0.95
stop_sequences = []
"#,
        )
        .unwrap();
        assert_eq!(config.web_filter_provider_id().as_deref(), Some("cheap"));
        assert_eq!(config.web_filter_model().as_deref(), Some("qwen3-4b"));
        assert!(config.title_provider_id().is_none());
        assert_eq!(config.decision_provider_id().as_deref(), Some("cheap"));
        assert_eq!(config.decision_model().as_deref(), Some("d1-2B"));
        assert_eq!(config.decision_threshold(), Some(0.4));
    }

    #[test]
    fn backend_web_filter_unconfigured_is_none() {
        let config: Config = toml::from_str(
            r#"
[backend]
active_provider = "main"
"#,
        )
        .unwrap();
        assert!(config.web_filter_provider_id().is_none());
        assert!(config.web_filter_model().is_none());
        assert!(config.decision_provider_id().is_none());
        assert!(config.decision_model().is_none());
        assert!(config.decision_threshold().is_none());
    }
}

/// The shipped `server.example.toml` must actually describe this struct.
///
/// Every field of `Config` is `#[serde(default)]`, so an example that has
/// drifted entirely still deserialises — into silence. Parsing therefore
/// proves nothing on its own, and these assertions read values back out.
/// The file is a promise to anyone cloning the repo: copy it, edit it, it
/// works. Written for the OSS release, and it is kept honest by the
/// assertions below.
#[cfg(test)]
mod shipped_server_example {
    use super::Config;

    fn example() -> Config {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/<name>/ has two ancestors")
            .join("examples/server.example.toml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} is missing: {e}", path.display()));
        // `toml::from_str`, not `Config::load`: load() walks the cascade from
        // the CURRENT directory and reads .env files, which would make this
        // test depend on whatever the developer happens to have lying around.
        // The question here is only whether the file matches the struct.
        toml::from_str(&text).expect("server.example.toml no longer parses")
    }

    #[test]
    fn the_example_still_reaches_every_section_it_documents() {
        let config = example();
        assert_eq!(config.server.port, 8080, "[server] did not land");
        assert!(
            config
                .server
                .web_dir
                .as_deref()
                .is_some_and(|d| !d.is_empty()),
            "[server].web_dir is unset, so the example serves no web build"
        );
        assert!(
            config
                .backend
                .active_provider
                .as_deref()
                .is_some_and(|p| !p.is_empty()),
            "[backend].active_provider is unset — the example would start nothing"
        );
        assert!(
            !config.storage.sessions_dir.is_empty(),
            "[storage] did not land"
        );
        assert!(config.agent.max_iterations > 0, "[agent] did not land");
        assert!(
            !config.agent.assistant_name.is_empty(),
            "[agent].assistant_name is empty"
        );
        assert!(
            config.research.max_tool_calls > 0,
            "[research] did not land — its keys are the ones most likely to \
             have been renamed without the example following"
        );
    }

    #[test]
    fn every_documented_provider_is_usable() {
        let config = example();
        assert!(
            config.providers.len() >= 2,
            "the example shows fewer than two providers, so it stops \
             demonstrating the thing it exists to demonstrate"
        );
        for (id, provider) in &config.providers {
            assert!(
                !provider.base_url.is_empty(),
                "provider `{id}` has no base_url"
            );
        }
    }

    #[test]
    fn the_active_provider_is_one_the_example_defines() {
        // The single mistake that makes a copied config fail on first run.
        let config = example();
        // The example writes it as `${BLAZER_ACTIVE_PROVIDER:-p100-local}`, so
        // what matters is the default after `:-` — that is what a reader who
        // sets no environment actually gets.
        let raw = config.backend.active_provider.unwrap_or_default();
        let active = raw
            .trim_start_matches("${")
            .rsplit(":-")
            .next()
            .unwrap_or_default()
            .trim_end_matches('}')
            .to_string();
        assert!(
            config.providers.contains_key(&active),
            "[backend].active_provider resolves to `{active}`, which is not \
             among the providers the example defines: {:?}",
            config.providers.keys().collect::<Vec<_>>()
        );
    }
}
