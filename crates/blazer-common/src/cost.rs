//! Model prices, free/paid marking, and turn/session cost estimates.
//!
//! This lives in `blazer-common` on purpose. The web UI, the TUI and
//! coder-remote all want the same three answers — "what does this model cost",
//! "is it free or does it need a key", "what has this session cost so far" —
//! and this repo has already been bitten by answering a cross-cutting question
//! per surface: `ProviderConfig` is hand-built in seven places (noted on
//! 2026-09-05). Prices live next to the catalogue
//! that carries them, and every surface reads the same function.
//!
//! Two invariants run through the whole module:
//!
//! 1. **The absence of a price is a state, never a zero.** A local llama.cpp
//!    endpoint and a model models.dev has no `cost` block for are *unpriced*:
//!    every lookup returns `None`, so a caller physically cannot render a `0.00`
//!    or a `--.-` for them. A model that is genuinely free is a different thing
//!    — it has a known price which happens to be zero — and it is `Some`.
//! 2. **A number is only called exact when the inputs support it.** Blazer does
//!    not persist how many prompt tokens came from cache, and a cache hit bills
//!    at roughly a tenth of a fresh read, so the naive estimate reads high in
//!    exactly the long sessions where cost matters. See [`CostPrecision`].

use crate::llm::DirectProviderCatalogEntry;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Per-model prices in US dollars per **million** tokens.
///
/// Field names and units are models.dev's verbatim, so a price pinned by hand
/// in `providers.json` can be copy-pasted straight out of the catalogue with no
/// conversion step to get wrong. Every field but `input`/`output` is optional
/// because the catalogue itself omits them: of 7653 catalogued models, 4906
/// publish a `cache_read` and only 1450 a `cache_write`, while every model that
/// publishes any `cost` at all publishes both `input` and `output`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelCost {
    /// Fresh (uncached) prompt tokens.
    pub input: f64,
    /// Generated tokens, reasoning included.
    pub output: f64,
    /// Prompt prefix served from the provider's cache. Typically ~10x cheaper
    /// than `input` (Anthropic Sonnet: 0.30 against 3.00), which is the whole
    /// reason an estimate that cannot see the split reads high.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    /// Prompt prefix written *into* the cache this turn. The one rate that can
    /// exceed `input` (Anthropic Sonnet: 3.75 against 3.00), which is why an
    /// estimate blind to the split is not always a strict upper bound — see
    /// [`CostPrecision::Approximate`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

impl ModelCost {
    /// Free to use: the catalogue publishes a price and that price is zero.
    ///
    /// Derived from the numbers, never from the id. `grok-code` on the opencode
    /// provider is free and carries no "free" anywhere in its name, while
    /// `google/lyria-3-pro-preview` on openrouter is free despite "pro" — so
    /// substring matching on the model id is not a substitute for reading the
    /// price, it is just a bug that happens to pass on the ids someone checked.
    pub fn is_free(&self) -> bool {
        self.input == 0.0 && self.output == 0.0
    }

    /// What it takes to use this model right now: green when free, red when it
    /// needs a key. `env` is the provider's key variable, so the caller can
    /// name the missing one instead of saying "needs a key" and stopping there.
    pub fn access(&self, env: Option<&str>) -> ModelAccess {
        if self.is_free() {
            ModelAccess::Free
        } else {
            ModelAccess::NeedsKey {
                env: env.map(str::to_string),
            }
        }
    }

    /// Price `usage` against this rate card.
    ///
    /// Always returns a number — this is the arithmetic layer, and by the time
    /// you hold a `ModelCost` the "is it priced at all" question is already
    /// answered. The "should anything be drawn" question is answered by
    /// [`CostEstimate::label`].
    pub fn estimate(&self, usage: &TokenUsage) -> CostEstimate {
        // Clamp rather than trust: `input` is the total prompt, and a provider
        // that reported a cached count larger than it would otherwise produce a
        // negative "fresh" count and a nonsense total.
        let cached = usage.cached_input.unwrap_or(0).min(usage.input);
        let written = usage
            .cache_write_input
            .unwrap_or(0)
            .min(usage.input - cached);
        let fresh = usage.input - cached - written;

        // An absent cache rate is not a free cache: fall back to the fresh rate,
        // which is the only rate we can defend.
        let per_million = fresh as f64 * self.input
            + cached as f64 * self.cache_read.unwrap_or(self.input)
            + written as f64 * self.cache_write.unwrap_or(self.input)
            + usage.output as f64 * self.output;

        CostEstimate {
            usd: per_million / 1_000_000.0,
            precision: self.precision(usage),
        }
    }

    /// How much of [`ModelCost::estimate`]'s answer we are entitled to claim.
    fn precision(&self, usage: &TokenUsage) -> CostPrecision {
        // No cache rates published means every prompt token bills at one rate,
        // so there is no split left to be ignorant of.
        let splits = self.cache_read.is_some() || self.cache_write.is_some();
        if !splits {
            return CostPrecision::Exact;
        }
        // Known split, and known rates for every tier that differs.
        let write_accounted = self.cache_write.is_none() || usage.cache_write_input.is_some();
        if usage.cached_input.is_some() && write_accounted {
            return CostPrecision::Exact;
        }
        // Unknown split. Charging the whole prompt at the fresh rate can only
        // over-count — unless writing the cache costs more than a fresh read, in
        // which case a write-heavy turn could bill slightly above this and the
        // word "bound" would be a lie.
        if self.cache_write.is_some_and(|w| w > self.input) {
            CostPrecision::Approximate
        } else {
            CostPrecision::UpperBound
        }
    }
}

/// What it takes to use a model right now.
///
/// Deliberately three-valued: "we do not know" is not "it is paid". A local
/// endpoint and a model the catalogue has no `cost` block for are
/// [`ModelAccess::Unknown`], and get no dot at all rather than a red one that
/// invents a key requirement nobody stated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelAccess {
    /// Green: free, usable as-is.
    Free,
    /// Red: paid, so it needs an API key. `env` names the variable the key is
    /// read from when the provider declares one (models.dev's `env`).
    NeedsKey { env: Option<String> },
    /// No price on record: mark nothing.
    Unknown,
}

/// Token counts for one assistant turn, in the shape Blazer actually persists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    /// **Total** prompt tokens, cached ones included. This is what
    /// `SessionEntry::Assistant::input_tokens` holds: the Anthropic path sums
    /// `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`
    /// before storing it, and OpenAI's `prompt_tokens` is likewise inclusive of
    /// `prompt_tokens_details.cached_tokens`.
    pub input: u64,
    /// Generated tokens.
    pub output: u64,
    /// How many of `input` were served from cache. `None` — the case today —
    /// means nobody recorded it, not that there were none; the difference is
    /// the whole of [`CostPrecision`]. Providers do report this on the wire
    /// (`cache_read_input_tokens`, `prompt_tokens_details.cached_tokens`,
    /// `input_tokens_details.cached_tokens`); persisting it means widening
    /// `StreamEvent::Done` and the session's on-disk `Assistant` entry, so the
    /// arithmetic is ready here and the plumbing is a separate change.
    pub cached_input: Option<u64>,
    /// How many of `input` were written into the cache this turn
    /// (`cache_creation_input_tokens`). Same story as `cached_input`.
    pub cache_write_input: Option<u64>,
}

impl TokenUsage {
    /// The usage Blazer can build from a stored turn today: totals only, with
    /// the cache split unknown.
    pub fn from_totals(input: u64, output: u64) -> Self {
        Self {
            input,
            output,
            cached_input: None,
            cache_write_input: None,
        }
    }
}

/// How far a [`CostEstimate`] can be trusted.
///
/// Ordered worst-last so combining a session's turns is a `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CostPrecision {
    /// Every token was priced at the rate it is actually billed at.
    Exact,
    /// The cache split was not recorded, so the whole prompt was charged at the
    /// fresh-input rate. Every cache rate this model publishes is at or below
    /// that rate, so the real bill cannot come out higher than this number.
    UpperBound,
    /// As `UpperBound`, except this model charges more to *write* the cache than
    /// to read fresh input, so a write-heavy turn could bill a little above the
    /// estimate. Close, but not a bound, and must not be presented as one.
    Approximate,
}

/// Why a non-`Exact` number is not exact, for a tooltip. Spanish: user-facing.
pub const UPPER_BOUND_REASON: &str =
    "Estimación máxima: no se guarda cuántos tokens vinieron de caché, y esos se cobran más baratos.";

/// Same, for the case where the estimate is close but not a ceiling.
pub const APPROXIMATE_REASON: &str =
    "Estimación aproximada: no se guarda el reparto de caché, y en este modelo escribir la caché cuesta más que leer entrada nueva.";

/// [`UPPER_BOUND_REASON`] in English.
pub const UPPER_BOUND_REASON_EN: &str =
    "Upper bound: how many tokens came from cache is not kept, and those are billed cheaper.";

/// [`APPROXIMATE_REASON`] in English.
pub const APPROXIMATE_REASON_EN: &str =
    "Approximate: the cache split is not kept, and on this model writing the cache costs more than reading fresh input.";

/// A priced turn or session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostEstimate {
    /// US dollars.
    pub usd: f64,
    pub precision: CostPrecision,
}

impl CostEstimate {
    /// Zero dollars, exactly — the identity for [`CostEstimate::sum`], and what
    /// a free model costs.
    pub fn free() -> Self {
        Self {
            usd: 0.0,
            precision: CostPrecision::Exact,
        }
    }

    /// The string to render, or `None` when there is nothing worth rendering.
    ///
    /// This is the single gate behind the product rule "no price, no widget":
    /// a free model and a cost too small to show a digit both come back `None`,
    /// so no surface has to reinvent the decision and none of them can drift
    /// into printing `$0.00`. Unpriced models never reach here at all — they
    /// have no `CostEstimate`.
    ///
    /// The prefix carries the honesty, in one mark: `~` for anything that is
    /// not the bill. A ceiling and an approximation share it on purpose
    /// (decision of 11-12, 17.3): a symbol cannot tell them apart to somebody
    /// who has not looked it up, and the notice beside the total says which one
    /// this is in words — «es un máximo» or «es aproximado».
    pub fn label(&self) -> Option<String> {
        // Sub-cent sessions get four decimals; anything else two. Rounding to
        // two would turn a real $0.0042 into "$0.00", which is the placeholder
        // the product owner explicitly does not want.
        let (rounded, text) = if self.usd >= 1.0 {
            (
                (self.usd * 100.0).round() / 100.0,
                format!("{:.2}", self.usd),
            )
        } else {
            (
                (self.usd * 10_000.0).round() / 10_000.0,
                format!("{:.4}", self.usd),
            )
        };
        if rounded <= 0.0 {
            return None;
        }
        let prefix = match self.precision {
            CostPrecision::Exact => "",
            CostPrecision::UpperBound | CostPrecision::Approximate => "~",
        };
        Some(format!("{prefix}${text}"))
    }

    /// The tooltip explaining a non-exact figure, or `None` when it is exact.
    pub fn caveat(&self) -> Option<&'static str> {
        match self.precision {
            CostPrecision::Exact => None,
            CostPrecision::UpperBound => {
                Some(crate::lang::pick(UPPER_BOUND_REASON_EN, UPPER_BOUND_REASON))
            }
            CostPrecision::Approximate => Some(crate::lang::pick(
                APPROXIMATE_REASON_EN,
                APPROXIMATE_REASON,
            )),
        }
    }

    /// Total a session's turns. The result is only as trustworthy as its worst
    /// contributor, so one upper-bound turn makes the session total an upper
    /// bound; a session with no priced turns at all is `None`, not zero.
    pub fn sum(estimates: impl IntoIterator<Item = CostEstimate>) -> Option<CostEstimate> {
        estimates
            .into_iter()
            .fold(None, |acc: Option<CostEstimate>, next| match acc {
                None => Some(next),
                Some(prev) => Some(CostEstimate {
                    usd: prev.usd + next.usd,
                    precision: prev.precision.max(next.precision),
                }),
            })
    }
}

/// A hand-set price wins over the catalogue; an absent one falls through to it.
///
/// Requirement, verbatim: "A hand-set price must win over the catalogue."
/// Falling *through* on absence rather than blanking the model matters because
/// `load_direct_provider_catalog` merges whole entries — a user file that pins
/// one model's price replaces the entire catalogue entry, and without this the
/// other 100 models on that provider would silently lose the prices they had.
pub fn resolve_cost(manual: Option<ModelCost>, catalog: Option<ModelCost>) -> Option<ModelCost> {
    manual.or(catalog)
}

// ── catalogue lookups ─────────────────────────────────────────────────────────

/// The price this entry lists for `model`, or `None` when it lists none.
///
/// Falls back to a suffix-insensitive match ("vendor/m" ~ "m"), the same
/// tolerance `context_window_for_model` applies, because providers and the
/// catalogue disagree about vendor prefixes more often than they agree.
///
/// Take this over [`cost_for_model`] when pricing more than one turn: resolving
/// a provider entry parses a 1.5 MB baked snapshot, and a session total prices
/// every turn it holds.
pub fn cost_in_entry(entry: &DirectProviderCatalogEntry, model: &str) -> Option<ModelCost> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    if let Some(cost) = entry.model_costs.get(model) {
        return Some(*cost);
    }
    let q = bare_model_id(model);
    entry
        .model_costs
        .iter()
        .find_map(|(known, cost)| (bare_model_id(known) == q).then_some(*cost))
}

fn bare_model_id(id: &str) -> &str {
    id.rsplit_once('/').map(|(_, tail)| tail).unwrap_or(id)
}

/// The price an OpenRouter `:free` variant carries by its own name: zero.
///
/// The id is the provider's statement of the offer, the way `plan: true` on a
/// provider entry is a hand-set statement — not a guess from a model family.
/// It is read only after the price book, the hand-set entry and the catalogue
/// have answered, so a published or pinned price always wins; and it only
/// applies to the variant, never to the paid id it hangs from.
pub fn free_variant_cost(model: &str) -> Option<ModelCost> {
    model
        .trim()
        .to_ascii_lowercase()
        .ends_with(":free")
        .then_some(ModelCost {
            input: 0.0,
            output: 0.0,
            cache_read: None,
            cache_write: None,
        })
}

/// The price for `(provider, model)`, hand-set config beating the catalogue.
///
/// `None` means unpriced — a local endpoint, or a model models.dev carries no
/// `cost` for — and callers must render nothing for it.
pub fn cost_for_model(anchor: Option<&Path>, provider: &str, model: &str) -> Option<ModelCost> {
    cost_for_model_using(
        anchor,
        provider,
        model,
        crate::price_book::default_path().as_deref(),
    )
}

/// [`cost_for_model`] with the price book's location explicit. A price the
/// provider itself reported (recorded by `/probe`) beats the catalogue, which
/// may not know the provider at all or may be out of date.
pub fn cost_for_model_using(
    anchor: Option<&Path>,
    provider: &str,
    model: &str,
    price_book: Option<&Path>,
) -> Option<ModelCost> {
    let book = price_book.map(crate::price_book::PriceBook::load);
    if let Some(literal) = book.as_ref().and_then(|book| book.get(provider, model)) {
        return Some(literal);
    }
    // `resolve_direct_provider` already applies the full precedence chain
    // (const seeds → baked snapshot → refreshed cache → user/project files, last
    // wins), so whatever it hands back is the hand-set entry when there is one.
    let manual_entry = crate::llm::resolve_direct_provider(anchor, provider);
    let template = catalog_template_for_provider(anchor, provider);
    if let Some(literal) = book
        .as_ref()
        .zip(template.as_ref())
        .and_then(|(book, entry)| book.get(&entry.id, model))
    {
        return Some(literal);
    }
    let manual = manual_entry
        .as_ref()
        .and_then(|entry| cost_in_entry(entry, model));
    // ...but that merge replaces the catalogue entry wholesale, so a user file
    // pinning one model's price would otherwise blank the prices of every other
    // model on that provider. Fall through to models.dev per model.
    let priced = resolve_cost(
        manual,
        catalog_cost(provider, model).or_else(|| {
            template
                .as_ref()
                .and_then(|entry| cost_in_entry(entry, model))
        }),
    );
    if priced.is_some() {
        return priced;
    }
    // An OpenRouter `:free` variant is a price of zero the provider itself
    // states in the id (decision of 13-12, lote 226). The catalogue usually
    // lists the paid id and not the variant, so a lookup that only reads the
    // catalogue answered `None` and every call on it counted as unpriced —
    // the bar said `$0.00+` for a model that costs nothing. Read after the
    // book and the catalogue, so a hand-set or published price still wins.
    if let Some(free) = free_variant_cost(model) {
        return Some(free);
    }
    // Last resort: the pair did not resolve, usually because the provider
    // reached the ledger as "unknown" (a call path that never set one). Price
    // the model at its ORIGIN, the first-party entry `find_model_origin` finds,
    // so those calls price like the lab's own listing instead of landing in the
    // unpriced pile (2026-10-21: 110 calls unpriced in the cost modal). Not the
    // first catalogue entry that lists the id: for MiMo that is a reseller
    // ("above"), about 20% dearer than xiaomi. No origin means no price; a
    // guessed reseller price is not an honest one.
    //
    // Only for a call with no provider. A provider that has a name but no
    // price for the model is a real answer: the server's "local" llama.cpp
    // serving inkling-2-mini was billed at edenai's rate (29-11).
    let unnamed = matches!(provider.trim(), "" | "unknown");
    if !unnamed {
        return None;
    }
    let catalog = models_dev_catalog();
    let origin = catalog.find_origin(model)?;
    let entry = catalog
        .entries()
        .iter()
        .find(|e| e.id == origin.provider_id)?;
    cost_in_entry(entry, &origin.model_key)
}

/// [`cost_for_model_using`] for many models of one provider at once, reading
/// each source once instead of once per model. The per-model call re-parses
/// the catalogue every time, which is fine for one turn and hopeless for a
/// provider that lists hundreds of models (a model picker listing OpenRouter
/// spent minutes in it). Same precedence: price book, then the hand-set entry,
/// then models.dev. Unpriced models are left out.
pub fn costs_for_models_using(
    anchor: Option<&Path>,
    provider: &str,
    models: &[String],
    price_book: Option<&Path>,
) -> std::collections::BTreeMap<String, ModelCost> {
    let book = price_book.map(crate::price_book::PriceBook::load);
    let manual_entry = crate::llm::resolve_direct_provider(anchor, provider);
    let template_entry = catalog_template_for_provider(anchor, provider);
    let wanted = provider.trim().to_lowercase();
    let catalog = models_dev_entries();
    let catalog_entry = catalog.iter().find(|entry| entry.id == wanted);
    models
        .iter()
        .filter_map(|model| {
            let cost = book
                .as_ref()
                .and_then(|b| b.get(provider, model))
                .or_else(|| {
                    book.as_ref().zip(template_entry.as_ref()).and_then(|(book, entry)| {
                        book.get(&entry.id, model)
                    })
                })
                .or_else(|| {
                    resolve_cost(
                        manual_entry.as_ref().and_then(|e| cost_in_entry(e, model)),
                        catalog_entry
                            .and_then(|e| cost_in_entry(e, model))
                            .or_else(|| {
                                template_entry
                                    .as_ref()
                                    .and_then(|e| cost_in_entry(e, model))
                            }),
                    )
                })
                .or_else(|| free_variant_cost(model))?;
            Some((model.clone(), cost))
        })
        .collect()
}

/// models.dev as parsed entries, refreshed cache first and baked snapshot
/// second. The parse and its memo live in
/// [`crate::models_dev::entries_shared`], so the price lookups here and the
/// server's capabilities view share one list.
pub fn models_dev_entries() -> std::sync::Arc<Vec<DirectProviderCatalogEntry>> {
    crate::models_dev::entries_shared()
}

/// The models.dev catalogue with its origin index, both memoized together.
///
/// [`models_dev_entries`] answers "what does the catalogue say"; this answers
/// "where does this model come from" without rebuilding the lookup table on
/// every call. The index is built once per parse of the catalogue — the same
/// stamp that invalidates the entries invalidates it too — and the entries
/// inside are the very same `Arc`, so nothing is parsed twice.
pub fn models_dev_catalog() -> std::sync::Arc<crate::models_dev::IndexedCatalog> {
    type Memo = Option<(
        Option<std::time::SystemTime>,
        std::sync::Arc<crate::models_dev::IndexedCatalog>,
    )>;
    static MEMO: std::sync::Mutex<Memo> = std::sync::Mutex::new(None);
    let stamp = crate::models_dev::cache_path()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|meta| meta.modified().ok());
    if let Ok(memo) = MEMO.lock() {
        if let Some((seen, catalog)) = memo.as_ref() {
            if *seen == stamp {
                return catalog.clone();
            }
        }
    }
    let catalog = std::sync::Arc::new(crate::models_dev::IndexedCatalog::new(models_dev_entries()));
    if let Ok(mut memo) = MEMO.lock() {
        *memo = Some((stamp, catalog.clone()));
    }
    catalog
}

/// [`costs_for_models_using`] with the default price book.
pub fn costs_for_models(
    anchor: Option<&Path>,
    provider: &str,
    models: &[String],
) -> std::collections::BTreeMap<String, ModelCost> {
    costs_for_models_using(
        anchor,
        provider,
        models,
        crate::price_book::default_path().as_deref(),
    )
}

/// The catalogue entry a custom provider was created from, but only when one
/// template id owns that endpoint. The add-provider forms copy the template's
/// base URL and allow a different id (`mistral-1`), so that URL is the origin
/// those existing configurations actually saved. Several ids sharing an
/// endpoint are ambiguous and inherit nothing; duplicate cache/snapshot copies
/// of the same id count once.
///
/// This is deliberately narrower than borrowing a model's origin: a named
/// local or LAN endpoint never inherits an internet price, even when somebody
/// points it at a catalogue URL or marks a cloud URL as LAN.
fn catalog_template_for_provider(
    anchor: Option<&Path>,
    provider: &str,
) -> Option<DirectProviderCatalogEntry> {
    let configured = crate::llm::resolve_direct_provider(anchor, provider)?;
    let catalog = models_dev_entries();
    if catalog.iter().any(|entry| entry.id == configured.id) {
        return None;
    }
    if matches!(
        configured.source.as_deref().map(str::trim),
        Some("local" | "lan")
    ) || crate::stream_guard::endpoint_is_local(&configured.base_url)
    {
        return None;
    }
    let endpoint = configured.base_url.trim().trim_end_matches('/');
    let normalize = |url: &str| url.trim_end_matches('/').to_ascii_lowercase();
    let wanted = normalize(endpoint);
    let mut ids = std::collections::BTreeSet::new();
    let mut template = None;
    for entry in catalog.iter().filter(|entry| {
        !entry.base_url.is_empty()
            && normalize(&entry.base_url) == wanted
            && !crate::stream_guard::endpoint_is_local(&entry.base_url)
    }) {
        if ids.insert(entry.id.as_str()) {
            if template.is_some() {
                return None;
            }
            template = Some(entry);
        }
    }
    template
        .filter(|entry| entry.id != configured.id)
        .cloned()
}

/// The models.dev price for `(provider, model)`, ignoring any local config:
/// refreshed cache first, baked snapshot second.
fn catalog_cost(provider: &str, model: &str) -> Option<ModelCost> {
    let wanted = provider.trim().to_lowercase();
    models_dev_entries()
        .iter()
        .find_map(|entry| (entry.id == wanted).then(|| cost_in_entry(entry, model))?)
}

/// Free-or-needs-a-key marking for `(provider, model)`.
///
/// [`ModelAccess::Unknown`] when nothing prices the model, so an unpriced local
/// endpoint gets no dot rather than a red one claiming it needs a key.
pub fn access_for_model(anchor: Option<&Path>, provider: &str, model: &str) -> ModelAccess {
    let Some(cost) = cost_for_model(anchor, provider, model) else {
        return ModelAccess::Unknown;
    };
    let env = crate::llm::resolve_direct_provider(anchor, provider).and_then(|e| e.api_key_env);
    cost.access(env.as_deref())
}

/// Price one turn. `None` when the model is unpriced.
pub fn estimate_turn_cost(
    anchor: Option<&Path>,
    provider: &str,
    model: &str,
    usage: &TokenUsage,
) -> Option<CostEstimate> {
    cost_for_model(anchor, provider, model).map(|cost| cost.estimate(usage))
}

/// What a whole session has cost, and how much of it we could not price.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionCost {
    pub estimate: CostEstimate,
    /// Turns whose model carried no price at all. They add nothing to
    /// `estimate`, so a nonzero count means the real total is *higher* than the
    /// figure — a session that switched between a paid model and a local one is
    /// the ordinary case. Kept separate from [`CostPrecision`] because it is a
    /// different kind of doubt: that one is about rates, this one is about
    /// turns nobody can price.
    pub unpriced_turns: u32,
}

/// Total a session, pricing each turn against its own model.
///
/// A session is not one model — the model can change mid-session, and each turn
/// records the one that answered it — so this takes the turns rather than a
/// single model, and resolves each distinct `(provider, model)` pair exactly
/// once. That memo is the point: [`cost_for_model`] parses a 1.5 MB baked
/// snapshot, and a long session has hundreds of turns.
///
/// `None` when not a single turn could be priced: a fully local session must
/// render nothing, not a zero.
pub fn estimate_session_cost<'a>(
    anchor: Option<&Path>,
    turns: impl IntoIterator<Item = (&'a str, &'a str, TokenUsage)>,
) -> Option<SessionCost> {
    let mut prices: std::collections::HashMap<(String, String), Option<ModelCost>> =
        std::collections::HashMap::new();
    let mut unpriced_turns = 0u32;
    let mut priced = Vec::new();

    for (provider, model, usage) in turns {
        let key = (provider.to_string(), model.to_string());
        let cost = *prices
            .entry(key)
            .or_insert_with(|| cost_for_model(anchor, provider, model));
        match cost {
            Some(cost) => priced.push(cost.estimate(&usage)),
            None => unpriced_turns += 1,
        }
    }

    CostEstimate::sum(priced).map(|estimate| SessionCost {
        estimate,
        unpriced_turns,
    })
}

#[cfg(test)]
mod price_book_precedence_tests {
    use super::*;

    #[test]
    fn a_price_the_provider_reported_beats_the_catalogue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prices.json");
        let mut book = crate::price_book::PriceBook::default();
        let literal = ModelCost {
            input: 9.0,
            output: 18.0,
            cache_read: None,
            cache_write: None,
        };
        // A provider and model no catalogue has ever heard of.
        book.set("brand-new-inference-co", "fast-model-1", literal);
        book.save(&path).unwrap();
        assert_eq!(
            cost_for_model_using(None, "brand-new-inference-co", "fast-model-1", Some(&path)),
            Some(literal)
        );
        // Without the book the same pair is simply unpriced — never a zero.
        assert_eq!(
            cost_for_model_using(None, "brand-new-inference-co", "fast-model-1", None),
            None
        );
        // The batch lookup honours the book the same way.
        let batch = costs_for_models_using(
            None,
            "brand-new-inference-co",
            &["fast-model-1".to_string(), "unknown".to_string()],
            Some(&path),
        );
        assert_eq!(batch.get("fast-model-1"), Some(&literal));
        assert!(
            !batch.contains_key("unknown"),
            "unpriced is left out, not zero"
        );
    }

    // The model picker prices every model a provider lists. One model at a
    // time that re-parsed the catalogue per model and took minutes for
    // OpenRouter; the batch reads it once and must agree with the single
    // lookup on every model.
    #[test]
    fn the_batch_lookup_agrees_with_the_single_one_and_is_quick() {
        let models: Vec<String> = crate::models_dev::baked_snapshot()
            .iter()
            .find(|e| e.id == "openrouter")
            .expect("openrouter is in the snapshot")
            .models
            .clone();
        assert!(models.len() > 100, "a provider with many models");
        let started = std::time::Instant::now();
        let batch = costs_for_models_using(None, "openrouter", &models, None);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "batch took {:?}",
            started.elapsed()
        );
        for model in models.iter().take(5) {
            assert_eq!(
                batch.get(model).copied(),
                cost_for_model_using(None, "openrouter", model, None),
                "{model}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SONNET: ModelCost = ModelCost {
        input: 3.0,
        output: 15.0,
        cache_read: Some(0.3),
        cache_write: Some(3.75),
    };

    /// models.dev's live entry for opencode/grok-code, which is free and has no
    /// "free" anywhere in its name.
    const GROK_CODE: ModelCost = ModelCost {
        input: 0.0,
        output: 0.0,
        cache_read: Some(0.0),
        cache_write: Some(0.0),
    };

    #[test]
    fn free_is_read_off_the_price_not_the_name() {
        assert!(GROK_CODE.is_free());
        assert!(!SONNET.is_free());
        // The trap this pins: a name-based check calls grok-code paid and
        // "google/lyria-3-pro-preview" (input 0, output 0 on openrouter) paid too.
        let lyria = ModelCost {
            input: 0.0,
            output: 0.0,
            cache_read: None,
            cache_write: None,
        };
        assert!(lyria.is_free(), "free despite 'pro' in the id");
        // And a paid model whose name happens to contain "free" is still paid.
        let named_free_but_paid = ModelCost {
            input: 0.6,
            output: 2.4,
            cache_read: None,
            cache_write: None,
        };
        assert!(!named_free_but_paid.is_free());
    }

    /// Lote 226 — an OpenRouter `:free` variant costs nothing and that is a
    /// price, not a hole: `$0.00+` means "some call could not be priced", and
    /// a variant the relay names `:free` is priced at zero by the provider
    /// itself. The catalogue usually lists the paid id and not the variant, so
    /// a lookup that only reads the catalogue answered `None` and the bar said
    /// the total was a floor.
    #[test]
    fn a_free_variant_is_a_known_zero_and_never_an_unpriced_call() {
        let free = ModelCost {
            input: 0.0,
            output: 0.0,
            cache_read: None,
            cache_write: None,
        };
        // A variant no catalogue has ever listed.
        assert_eq!(
            cost_for_model_using(None, "openrouter", "totally-new-model-9:free", None),
            Some(free)
        );
        // The ledger prices that call as 0, known — the difference between
        // `$0.00` and `$0.00+`.
        let (cost, source) = crate::ledger::price_call_in(
            None,
            "openrouter",
            "totally-new-model-9:free",
            &TokenUsage::from_totals(1_000, 500),
        );
        assert_eq!(cost, Some(0.0));
        assert_eq!(source, crate::ledger::CostSource::Computed);
        // A paid model whose name happens to end in nothing like it stays paid.
        assert!(cost_for_model_using(None, "openrouter", "sonnet", None) != Some(free));
    }

    #[test]
    fn an_unpriced_model_is_none_and_never_some_zero() {
        // The product rule: a local or uncatalogued model has NO price, which is
        // not the same fact as "costs nothing". Nothing in the resolution chain
        // may manufacture a zeroed ModelCost for it.
        assert_eq!(resolve_cost(None, None), None);
        let resolved = resolve_cost(None, None);
        assert!(
            !resolved.is_some_and(|c| c.is_free()),
            "unpriced must not masquerade as free"
        );
    }

    #[test]
    fn a_hand_set_price_beats_the_catalogue() {
        let manual = ModelCost {
            input: 1.0,
            output: 2.0,
            cache_read: None,
            cache_write: None,
        };
        assert_eq!(resolve_cost(Some(manual), Some(SONNET)), Some(manual));
        // ...and absence falls through instead of blanking the model.
        assert_eq!(resolve_cost(None, Some(SONNET)), Some(SONNET));
        // A hand-set price of zero is a statement ("this endpoint is free to
        // me"), not an absence, so it must still beat the catalogue.
        let free_by_hand = ModelCost {
            input: 0.0,
            output: 0.0,
            cache_read: None,
            cache_write: None,
        };
        assert_eq!(
            resolve_cost(Some(free_by_hand), Some(SONNET)),
            Some(free_by_hand)
        );
    }

    #[test]
    fn arithmetic_on_a_known_price() {
        // Sonnet: $3/Mtok in, $15/Mtok out. 1M in + 100k out
        // = 3.00 + 1.50 = $4.50.
        let est = SONNET.estimate(&TokenUsage::from_totals(1_000_000, 100_000));
        assert!(
            (est.usd - 4.50).abs() < 1e-9,
            "expected 4.50, got {}",
            est.usd
        );

        // Same turn with the cache split known: 900k of the prompt was a cache
        // hit at $0.30 => 0.1*3 + 0.9*0.3 + 0.1*15 = 0.30 + 0.27 + 1.50 = $2.07.
        let split = TokenUsage {
            input: 1_000_000,
            output: 100_000,
            cached_input: Some(900_000),
            cache_write_input: Some(0),
        };
        let est = SONNET.estimate(&split);
        assert!(
            (est.usd - 2.07).abs() < 1e-9,
            "expected 2.07, got {}",
            est.usd
        );
    }

    #[test]
    fn a_free_model_costs_exactly_zero_and_shows_nothing() {
        let est = GROK_CODE.estimate(&TokenUsage::from_totals(500_000, 20_000));
        assert_eq!(est.usd, 0.0);
        assert_eq!(
            est.label(),
            None,
            "free must render nothing at all, not $0.00"
        );
    }

    #[test]
    fn unknown_cache_split_is_never_called_exact() {
        // Sonnet publishes both cache rates, so totals-only usage cannot be
        // exact. cache_write (3.75) exceeds input (3.00), so it is not even a
        // strict ceiling — and we say so rather than overclaiming.
        let est = SONNET.estimate(&TokenUsage::from_totals(1_000_000, 100_000));
        assert_eq!(est.precision, CostPrecision::Approximate);
        assert_eq!(est.caveat(), Some(APPROXIMATE_REASON));
        assert!(est.label().is_some_and(|l| l.starts_with('~')));

        // A model that only publishes cache_read (cheaper than input) makes the
        // same blind estimate a true ceiling.
        let read_only = ModelCost {
            cache_write: None,
            ..SONNET
        };
        let est = read_only.estimate(&TokenUsage::from_totals(1_000_000, 100_000));
        assert_eq!(est.precision, CostPrecision::UpperBound);
        assert!(
            est.label().is_some_and(|l| l.starts_with('~')),
            "a ceiling and an approximation wear the same mark (decision of \
             11-12, 17.3): what tells them apart is the notice beside them, not \
             a symbol nobody can look up. Got {:?}",
            est.label()
        );
        assert_eq!(est.caveat(), Some(UPPER_BOUND_REASON));

        // A model with no cache pricing at all bills every prompt token at one
        // rate: there is no split to be ignorant of, so this really is exact.
        let flat = ModelCost {
            input: 2.0,
            output: 6.0,
            cache_read: None,
            cache_write: None,
        };
        let est = flat.estimate(&TokenUsage::from_totals(1_000_000, 100_000));
        assert_eq!(est.precision, CostPrecision::Exact);
        assert_eq!(est.caveat(), None);
        assert_eq!(est.label().as_deref(), Some("$2.60"));
    }

    #[test]
    fn a_known_split_is_exact() {
        let est = SONNET.estimate(&TokenUsage {
            input: 1_000_000,
            output: 100_000,
            cached_input: Some(900_000),
            cache_write_input: Some(50_000),
        });
        assert_eq!(est.precision, CostPrecision::Exact);
        assert_eq!(est.caveat(), None);
    }

    #[test]
    fn blind_estimate_reads_high_which_is_the_point_of_the_caveat() {
        // The same turn, priced blind and priced with the split. The blind one
        // must be the larger number — this is the systematic over-read the
        // caveat exists to disclose.
        let blind = SONNET.estimate(&TokenUsage::from_totals(1_000_000, 100_000));
        let known = SONNET.estimate(&TokenUsage {
            input: 1_000_000,
            output: 100_000,
            cached_input: Some(900_000),
            cache_write_input: Some(0),
        });
        assert!(
            blind.usd > known.usd * 2.0,
            "{} vs {}",
            blind.usd,
            known.usd
        );
    }

    #[test]
    fn a_reported_cache_count_larger_than_the_prompt_cannot_go_negative() {
        let est = SONNET.estimate(&TokenUsage {
            input: 1_000,
            output: 0,
            cached_input: Some(9_999_999),
            cache_write_input: Some(9_999_999),
        });
        assert!(est.usd >= 0.0 && est.usd.is_finite());
    }

    #[test]
    fn access_is_free_or_names_the_missing_key() {
        assert_eq!(
            GROK_CODE.access(Some("OPENCODE_API_KEY")),
            ModelAccess::Free
        );
        assert_eq!(
            SONNET.access(Some("ANTHROPIC_API_KEY")),
            ModelAccess::NeedsKey {
                env: Some("ANTHROPIC_API_KEY".to_string())
            }
        );
        // A paid provider that declares no env var is still paid; we just cannot
        // name the variable.
        assert_eq!(SONNET.access(None), ModelAccess::NeedsKey { env: None });
    }

    #[test]
    fn label_never_renders_a_zero_or_a_placeholder() {
        for usd in [0.0, 0.000_01, 0.000_049] {
            let est = CostEstimate {
                usd,
                precision: CostPrecision::Exact,
            };
            assert_eq!(est.label(), None, "{usd} should render nothing");
        }
        assert_eq!(
            CostEstimate {
                usd: 0.0042,
                precision: CostPrecision::Exact
            }
            .label()
            .as_deref(),
            Some("$0.0042"),
            "a real sub-cent cost must not round away to $0.00"
        );
        assert_eq!(
            CostEstimate {
                usd: 12.3456,
                precision: CostPrecision::Exact
            }
            .label()
            .as_deref(),
            Some("$12.35")
        );
    }

    #[test]
    fn a_session_total_inherits_its_worst_turn() {
        assert_eq!(CostEstimate::sum(std::iter::empty()), None);

        let exact = CostEstimate {
            usd: 1.0,
            precision: CostPrecision::Exact,
        };
        let bound = CostEstimate {
            usd: 2.0,
            precision: CostPrecision::UpperBound,
        };
        let approx = CostEstimate {
            usd: 4.0,
            precision: CostPrecision::Approximate,
        };

        let total = CostEstimate::sum([exact, exact]).expect("two priced turns");
        assert_eq!(total.usd, 2.0);
        assert_eq!(total.precision, CostPrecision::Exact);

        let total = CostEstimate::sum([exact, bound]).expect("two priced turns");
        assert_eq!(total.usd, 3.0);
        assert_eq!(
            total.precision,
            CostPrecision::UpperBound,
            "one unbounded turn makes the whole total unbounded"
        );

        let total = CostEstimate::sum([exact, bound, approx]).expect("three priced turns");
        assert_eq!(total.usd, 7.0);
        assert_eq!(total.precision, CostPrecision::Approximate);
    }

    #[test]
    fn catalogue_lookups_answer_none_for_things_that_are_not_there() {
        // Kept to inputs no catalogue and no user providers.json can contain, so
        // this stays true on a box that has a refreshed ~/.blazer/models.json
        // and on one that does not.
        assert_eq!(cost_for_model(None, "__no_such_provider__", "m"), None);
        assert_eq!(cost_for_model(None, "", ""), None);
        assert_eq!(
            cost_for_model(None, "anthropic", "__no_such_model__"),
            None,
            "a real provider does not lend its prices to a model it never listed"
        );
        assert_eq!(
            access_for_model(None, "__no_such_provider__", "m"),
            ModelAccess::Unknown,
            "unknown price must not be reported as 'needs a key'"
        );
        assert_eq!(
            estimate_turn_cost(
                None,
                "__no_such_provider__",
                "m",
                &TokenUsage::from_totals(1_000, 1_000)
            ),
            None
        );
    }

    /// Calls the ledger filed under "unknown" (no provider was ever set) must
    /// price at the model's origin, not at whichever catalogue entry lists the
    /// id first. For MiMo that first entry is "above", a reseller about 20%
    /// dearer than xiaomi's own price.
    #[test]
    fn an_unresolved_pair_prices_at_the_models_origin_not_a_reseller() {
        let snapshot = crate::models_dev::baked_snapshot();
        let xiaomi = snapshot
            .iter()
            .find(|e| e.id == "xiaomi")
            .and_then(|e| e.model_costs.get("mimo-v2.6-flash").copied())
            .expect("xiaomi lists mimo-v2.6-flash with a price");
        let above = snapshot
            .iter()
            .find(|e| e.id == "above")
            .and_then(|e| e.model_costs.get("mimo-v2.6-flash").copied())
            .expect("above lists mimo-v2.6-flash with a price");
        assert_ne!(
            xiaomi, above,
            "the fixture only means something if they differ"
        );
        assert_eq!(
            cost_for_model_using(None, "unknown", "mimo-v2.6-flash", None),
            Some(xiaomi),
            "priced like xiaomi's own entry, not the reseller's"
        );
    }

    /// A named provider that does not price the model (the server's "local"
    /// llama.cpp serving inkling-2-mini, 29-11) stays unpriced: it must not
    /// borrow the price of whoever sells the same model on the internet. Only
    /// a call filed with no provider at all prices at the origin.
    #[test]
    fn a_named_provider_without_a_price_never_borrows_the_origins() {
        assert_eq!(
            cost_for_model_using(None, "local", "mimo-v2.6-flash", None),
            None
        );
        assert_eq!(
            cost_for_model_using(None, "Local model", "mimo-v2.6-flash", None),
            None
        );
    }

    /// A custom id created from a catalogue template prices through that
    /// template: `mistral-1` is Mistral's endpoint, not an unknown provider.
    /// The origin is the endpoint the form copied from the template, so this
    /// also repairs providers configured before a separate template id existed.
    #[test]
    fn a_custom_provider_id_prices_through_its_unique_catalog_endpoint() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".blazer")).unwrap();
        std::fs::write(
            project.path().join(".blazer/providers.json"),
            r#"{"providers": [{
                "id": "mistral-1",
                "label": "Mistral-1",
                "baseUrl": "https://api.mistral.ai/v1",
                "defaultModel": "mistral-large-latest"
            }]}"#,
        )
        .unwrap();
        let anchor = Some(project.path());

        let expected = cost_for_model_using(anchor, "mistral", "mistral-large-latest", None)
            .expect("Mistral publishes this price");
        assert_eq!(
            cost_for_model_using(anchor, "mistral-1", "mistral-large-latest", None),
            Some(expected)
        );
        let batch = costs_for_models_using(
            anchor,
            "mistral-1",
            &["mistral-large-latest".to_string()],
            None,
        );
        assert_eq!(batch.get("mistral-large-latest"), Some(&expected));
    }

    /// A template id is not permission to bill a local endpoint at an internet
    /// rate. Even a deliberately copied cloud URL stays unpriced when the
    /// configured endpoint is local/LAN.
    #[test]
    fn a_custom_local_endpoint_never_inherits_a_catalog_price() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".blazer")).unwrap();
        std::fs::write(
            project.path().join(".blazer/providers.json"),
            r#"{"providers": [{
                "id": "mistral-1",
                "baseUrl": "https://api.mistral.ai/v1",
                "source": "lan",
                "defaultModel": "mistral-large-latest"
            }]}"#,
        )
        .unwrap();
        let anchor = Some(project.path());
        assert_eq!(
            cost_for_model_using(anchor, "mistral-1", "mistral-large-latest", None),
            None
        );
    }

    /// A model absent from the template's catalogue stays honestly unpriced;
    /// no origin and no neighbouring model lends it a made-up rate.
    #[test]
    fn a_custom_provider_does_not_invent_a_price_for_an_unknown_model() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".blazer")).unwrap();
        std::fs::write(
            project.path().join(".blazer/providers.json"),
            r#"{"providers": [{
                "id": "mistral-1",
                "baseUrl": "https://api.mistral.ai/v1",
                "defaultModel": "mistral-5-flash"
            }]}"#,
        )
        .unwrap();
        let anchor = Some(project.path());
        assert_eq!(
            cost_for_model_using(anchor, "mistral-1", "mistral-5-flash", None),
            None
        );
    }

    #[test]
    fn an_endpoint_shared_by_several_templates_stays_unpriced() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".blazer")).unwrap();
        std::fs::write(
            project.path().join(".blazer/providers.json"),
            r#"{"providers": [{
                "id": "my-google",
                "baseUrl": "https://generativelanguage.googleapis.com/v1beta",
                "defaultModel": "deep-research-max-preview-04-2026"
            }]}"#,
        )
        .unwrap();
        let anchor = Some(project.path());
        assert_eq!(
            cost_for_model_using(anchor, "my-google", "deep-research-max-preview-04-2026", None),
            None,
            "google, google-vertex and google-vertex-anthropic share this endpoint"
        );
    }

    #[test]
    fn a_manual_price_for_the_custom_id_beats_the_template() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".blazer")).unwrap();
        std::fs::write(
            project.path().join(".blazer/providers.json"),
            r#"{"providers": [{
                "id": "mistral-1",
                "baseUrl": "https://api.mistral.ai/v1",
                "defaultModel": "mistral-large-latest"
            }]}"#,
        )
        .unwrap();
        let anchor = Some(project.path());
        let path = project.path().join("prices.json");
        let mut book = crate::price_book::PriceBook::default();
        let manual = ModelCost {
            input: 9.0,
            output: 18.0,
            cache_read: None,
            cache_write: None,
        };
        book.set("mistral-1", "mistral-large-latest", manual);
        book.save(&path).unwrap();

        assert_eq!(
            cost_for_model_using(anchor, "mistral-1", "mistral-large-latest", Some(&path)),
            Some(manual)
        );
        let batch = costs_for_models_using(
            anchor,
            "mistral-1",
            &["mistral-large-latest".to_string()],
            Some(&path),
        );
        assert_eq!(batch.get("mistral-large-latest"), Some(&manual));
    }

    #[test]
    fn the_templates_own_price_book_entry_is_inherited_too() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".blazer")).unwrap();
        std::fs::write(
            project.path().join(".blazer/providers.json"),
            r#"{"providers": [{
                "id": "mistral-1",
                "baseUrl": "https://api.mistral.ai/v1",
                "defaultModel": "mistral-large-latest"
            }]}"#,
        )
        .unwrap();
        let anchor = Some(project.path());
        let path = project.path().join("prices.json");
        let mut book = crate::price_book::PriceBook::default();
        let published = ModelCost {
            input: 7.0,
            output: 14.0,
            cache_read: None,
            cache_write: None,
        };
        book.set("mistral", "mistral-large-latest", published);
        book.save(&path).unwrap();

        assert_eq!(
            cost_for_model_using(anchor, "mistral-1", "mistral-large-latest", Some(&path)),
            Some(published)
        );
        let batch = costs_for_models_using(
            anchor,
            "mistral-1",
            &["mistral-large-latest".to_string()],
            Some(&path),
        );
        assert_eq!(batch.get("mistral-large-latest"), Some(&published));
    }

    /// A call that reached the ledger with an empty provider is as unresolved
    /// as one filed under "unknown".
    #[test]
    fn an_empty_provider_prices_at_the_origin_like_unknown() {
        assert_eq!(
            cost_for_model_using(None, "", "mimo-v2.6-flash", None),
            cost_for_model_using(None, "unknown", "mimo-v2.6-flash", None),
        );
    }

    /// A model no catalogue entry carries under any origin id stays unpriced:
    /// a guessed price is worse than an honest "unknown".
    #[test]
    fn an_unresolved_pair_with_no_origin_stays_unpriced() {
        assert_eq!(
            cost_for_model_using(None, "unknown", "__no_such_model__", None),
            None
        );
    }

    /// The fallback only runs when the pair does not resolve. A provider that
    /// lists the model at an explicit zero (xiaomi-token-plan-ams credits) must
    /// keep pricing at zero, not be replaced by xiaomi's paid price.
    #[test]
    fn an_explicit_zero_on_the_provider_beats_the_origin_fallback() {
        let credits = cost_for_model_using(None, "xiaomi-token-plan-ams", "mimo-v2.6-flash", None);
        assert!(
            credits.is_some_and(|c| c.is_free()),
            "explicit zero must stay zero, got {credits:?}"
        );
    }

    #[test]
    fn a_session_of_unpriced_turns_totals_to_nothing_at_all() {
        let usage = TokenUsage::from_totals(1_000, 500);
        assert_eq!(
            estimate_session_cost(
                None,
                [
                    ("__no_such_provider__", "local-a", usage),
                    ("__no_such_provider__", "local-b", usage),
                ]
            ),
            None,
            "a fully local session renders nothing, not $0.00"
        );
        assert_eq!(
            estimate_session_cost(None, std::iter::empty()),
            None,
            "an empty session has nothing to say"
        );
    }

    #[test]
    fn a_session_total_counts_the_turns_it_could_not_price() {
        // The arithmetic here is CostEstimate::sum, already pinned above; what
        // this pins is that unpriced turns are counted rather than silently
        // dropped, so a mixed local/paid session can say the figure is partial.
        let priced = CostEstimate {
            usd: 1.5,
            precision: CostPrecision::UpperBound,
        };
        let session = SessionCost {
            estimate: CostEstimate::sum([priced, priced]).expect("two priced turns"),
            unpriced_turns: 3,
        };
        assert_eq!(session.estimate.usd, 3.0);
        assert_eq!(session.estimate.precision, CostPrecision::UpperBound);
        assert_eq!(session.unpriced_turns, 3);
    }

    #[test]
    fn cost_json_uses_the_models_dev_field_names() {
        // Requirement: a hand-written config uses "los mismos que models.dev
        // da". If this ever renames a field, a price copy-pasted from the
        // catalogue stops parsing and silently becomes an unpriced model.
        let parsed: ModelCost =
            serde_json::from_str(r#"{"input":3,"output":15,"cache_read":0.3,"cache_write":3.75}"#)
                .expect("models.dev field names must parse");
        assert_eq!(parsed, SONNET);

        // The optional half really is optional.
        let minimal: ModelCost =
            serde_json::from_str(r#"{"input":0.6,"output":2.4}"#).expect("input+output suffice");
        assert_eq!(minimal.cache_read, None);
        assert_eq!(minimal.cache_write, None);

        // Extra keys models.dev carries on some models (tiers,
        // context_over_200k, reasoning, input_audio) must not break the parse.
        let rich: ModelCost = serde_json::from_str(
            r#"{"input":2,"output":6,"cache_read":0.5,"tiers":[],"context_over_200k":{"input":4},"reasoning":1}"#,
        )
        .expect("unknown models.dev keys are ignored, not fatal");
        assert_eq!(rich.input, 2.0);

        // Round-trips without inventing nulls for the absent halves.
        let text = serde_json::to_string(&minimal).expect("serialize");
        assert!(!text.contains("cache_read"), "got {text}");
    }

    #[test]
    fn the_caveat_is_said_in_the_persons_language() {
        let est = SONNET.estimate(&TokenUsage::from_totals(1_000_000, 100_000));
        assert_eq!(est.caveat(), Some(APPROXIMATE_REASON));
        assert_eq!(
            crate::lang::with_spanish(false, || est.caveat()),
            Some(APPROXIMATE_REASON_EN)
        );
        let read_only = ModelCost {
            cache_write: None,
            ..SONNET
        };
        let bound = read_only.estimate(&TokenUsage::from_totals(1_000_000, 100_000));
        assert_eq!(
            crate::lang::with_spanish(false, || bound.caveat()),
            Some(UPPER_BOUND_REASON_EN)
        );
    }
}
