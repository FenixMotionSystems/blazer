//! Lote 75 — the models an agent may name, and the search that finds one from
//! what a person said.
//!
//! A coordinator can put a worker on another model by naming `provider` and
//! `model` (no throwaway profile). Naming them is only half of it: the model
//! has to *find* them. `list_models` used to answer a catalogue with no way to
//! ask it a question, so the model either guessed an id or read five megabytes
//! of them — the catalogue `~/.blazer/models.json` carries every provider
//! models.dev knows (314 of them, thousands of ids), and none of that is a
//! list a worker should be chosen from.
//!
//! So: the host builds [`ModelChoice`]s for the models it can actually run (the
//! server's in server mode, this machine's own otherwise), and
//! [`find_models`] answers a spoken request against them — «deepseek v4.1 flash
//! opencode go» finds `deepseek-v4.1-flash` on `opencode-go` — returning the few
//! best, never the catalogue.
//!
//! Search is deliberately mechanical: fold case, treat `-` `_` `/` `:` as word
//! separators, and require every word of the question to appear somewhere in
//! the provider, the id or the human label. A word that matches nothing means
//! nothing matches: no fuzzy spelling that invents a model, the same rule the
//! relay learned (lote 71) — a name that is not there is an error, never a
//! silent fall back to the active model.

use serde::{Deserialize, Serialize};

/// How many hits [`find_models`] returns when the caller does not say.
pub const SEARCH_LIMIT: usize = 8;

/// The most any caller may ask for. A person choosing a worker reads a screen,
/// not a catalogue.
pub const SEARCH_LIMIT_MAX: usize = 25;

/// Where a model lives.
///
/// The distinction matters in server mode: `Server` is a provider the server
/// holds (its keys, its relay), `Tui` is one only this machine has
/// configured — a Mistral configured in the TUI and nowhere else — and a worker
/// on a `Tui` model therefore runs here, with these keys, instead of being
/// relayed. `Local` is direct mode, where there is no server to speak of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelOrigin {
    Server,
    Tui,
    Local,
}

impl ModelOrigin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Tui => "tui",
            Self::Local => "local",
        }
    }
}

/// One model a worker can be put on, as the agent sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    /// What the agent passes in `provider`. It is the catalogue key, which is
    /// not always the provider's own id: when the same id exists on both sides
    /// of a server-mode session, this machine's one carries a `tui:` prefix so
    /// the two are distinguishable. See [`Self::physical_provider`].
    pub provider: String,
    /// The id the provider wants in the request's `model` field.
    pub model: String,
    pub origin: ModelOrigin,
    /// The human label (`k2p7` is "Kimi K2.7 Code"), when the catalogue has one.
    #[serde(default)]
    pub label: Option<String>,
    /// Context window in tokens, when this host knows it.
    #[serde(default)]
    pub context_window: Option<u32>,
    /// True when the model is covered by a plan (a subscription): no
    /// per-token price applies to it.
    #[serde(default)]
    pub subscription: bool,
}

impl ModelChoice {
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        origin: ModelOrigin,
    ) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            origin,
            label: None,
            context_window: None,
            subscription: false,
        }
    }

    pub fn with_label(mut self, label: Option<String>) -> Self {
        self.label = label;
        self
    }

    pub fn with_context(mut self, context_window: Option<u32>) -> Self {
        self.context_window = context_window;
        self
    }

    pub fn with_subscription(mut self, subscription: bool) -> Self {
        self.subscription = subscription;
        self
    }

    /// The provider's own id: `tui:mistral` → `mistral`. Everything that asks a
    /// provider about itself (its effort ladder, its price) wants this one; the
    /// catalogue key is what the agent names.
    pub fn physical_provider(&self) -> &str {
        crate::llm::physical_provider_id(&self.provider)
    }
}

/// The prefix a clash carries: `tui:mistral` is this machine's Mistral while
/// `mistral` is the server's. It lives with the providers
/// (`blazer_common::llm`) because everything that builds one has to strip it.
pub use crate::llm::TUI_PROVIDER_PREFIX;

/// One provider id, as the agent names it, when this machine's provider has to
/// carry its origin because the server has a provider with the same id.
pub fn provider_key(provider: &str, origin: ModelOrigin, clashes_with_server: bool) -> String {
    crate::llm::provider_key_for_origin(
        provider,
        origin == ModelOrigin::Tui,
        clashes_with_server,
    )
}

/// Fold a phrase into the words a person would say: lower case, `-` `_` `/`
/// `:` and `,` become spaces, and runs of whitespace become one.
fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    let mut last_was_space = true;
    for ch in text.chars() {
        let ch = match ch {
            '-' | '_' | '/' | ':' | ',' | '\t' | '\n' => ' ',
            other => other,
        };
        if ch == ' ' {
            if last_was_space {
                continue;
            }
            last_was_space = true;
        } else {
            last_was_space = false;
        }
        folded.extend(ch.to_lowercase());
    }
    folded.trim().to_string()
}

/// The words of a question, folded. Empty when there is nothing to ask.
pub fn query_words(query: &str) -> Vec<String> {
    fold(query)
        .split(' ')
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// Where one question word was found, and how much that is worth.
///
/// The model id outranks the provider and the label: someone who says
/// "flash" is talking about the model, and a provider called `flash` would
/// otherwise hijack the answer. The origin is the weakest evidence — it is a
/// word about *where* the model is, not which model it is.
fn word_weight(fields: &[(&str, u8)], word: &str) -> Option<u8> {
    let mut best: Option<u8> = None;
    for (haystack, weight) in fields {
        if haystack.contains(word) {
            best = Some(best.map_or(*weight, |current| current.max(*weight)));
        }
    }
    best
}

/// The few best models for what a person said, best first.
///
/// Every word of the question has to match somewhere (provider id, model id,
/// label or origin) or the model is not a candidate: a search that returns
/// something for "gpt" when the host has no OpenAI is worse than returning
/// nothing. Ties break by provider and then model, so two runs over the same
/// catalogue answer in the same order.
pub fn find_models<'a>(
    choices: &'a [ModelChoice],
    query: &str,
    limit: usize,
) -> Vec<&'a ModelChoice> {
    let limit = limit.clamp(1, SEARCH_LIMIT_MAX);
    let words = query_words(query);
    if words.is_empty() {
        let mut all: Vec<&ModelChoice> = choices.iter().collect();
        all.sort_by(|left, right| {
            left.provider
                .cmp(&right.provider)
                .then_with(|| left.model.cmp(&right.model))
        });
        all.truncate(limit);
        return all;
    }

    let mut scored: Vec<(f32, &ModelChoice)> = Vec::new();
    for choice in choices {
        let provider = fold(choice.physical_provider());
        let model = fold(&choice.model);
        let label = choice.label.as_deref().map(fold).unwrap_or_default();
        let origin = choice.origin.as_str();
        let fields = [
            (model.as_str(), 3u8),
            (provider.as_str(), 2u8),
            (label.as_str(), 2u8),
            (origin, 1u8),
        ];
        let mut score = 0.0f32;
        let mut all_found = true;
        for word in &words {
            match word_weight(&fields, word) {
                Some(weight) => {
                    // A longer word that matched is stronger evidence than a
                    // two-letter one that appears everywhere.
                    score += weight as f32 * (1.0 + (word.chars().count() as f32 / 8.0).min(1.5));
                }
                None => {
                    all_found = false;
                    break;
                }
            }
        }
        if !all_found {
            continue;
        }
        // An exact id, or an id that starts with the question, is the model the
        // person meant — not one more id that happens to contain the words.
        let folded_query = fold(query);
        if model == folded_query {
            score += 6.0;
        } else if model.starts_with(&folded_query) {
            score += 3.0;
        }
        // Short ids that match everything ("flash" over five ids) lose to the
        // one whose whole name the question spelled out.
        score -= (model.len() as f32 / 100.0).min(0.5);
        scored.push((score, choice));
    }

    scored.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .partial_cmp(left_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.provider.cmp(&right.provider))
            .then_with(|| left.model.cmp(&right.model))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, choice)| choice)
        .collect()
}

/// The choices this machine can build from what it already knows: every model
/// the provider declares (its catalogue entry, `model_names` and
/// `model_context_sizes`) plus the model its config pins.
///
/// A surface that knows better — server mode, where the server's providers and
/// this machine's are both on offer — hands its own list instead. This is the
/// honest fallback for the surfaces that do not: the host without a server, and
/// the tests.
pub fn choices_from_entries(
    entries: &[crate::llm::DirectProviderCatalogEntry],
    origin: ModelOrigin,
) -> Vec<ModelChoice> {
    let mut choices = Vec::new();
    for entry in entries {
        // A variant is a model of the provider a worker may be put on: it is
        // offered here beside the one it points at, and borrows that one's
        // context window (nothing declares the variant's own).
        let mut models: Vec<String> =
            crate::variants::models_with_variants(&entry.models, &entry.model_variants);
        if let Some(default_model) = entry.default_model.as_deref() {
            models.push(default_model.to_string());
        }
        models.extend(entry.model_names.keys().cloned());
        models.retain(|model| !model.trim().is_empty());
        models.sort_by_key(|model| model.to_lowercase());
        models.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        for model in models {
            let label = entry
                .model_names
                .get(&model)
                .cloned()
                .or_else(|| crate::variants::label_for(&entry.model_variants, &model).map(str::to_string));
            let context = entry
                .model_context_sizes
                .get(crate::variants::base_model(&entry.model_variants, &model))
                .copied()
                .or(entry.context_size);
            // A plan is a property of the provider here (the subscription this
            // code talks to), not of one model: on `chatgpt` every model it
            // serves costs nothing extra. The same rule the status bar uses.
            let subscription = crate::usage::is_subscription_provider(&entry.id);
            choices.push(
                ModelChoice::new(entry.id.clone(), model, origin)
                    .with_label(label)
                    .with_context(context)
                    .with_subscription(subscription),
            );
        }
    }
    choices
}

/// [`choices_from_entries`] for a `provider_id` → config catalogue: the models
/// each configured provider declares in the machine's catalogue, plus the model
/// its config names. Used when a surface handed the agent no list of its own.
pub fn choices_from_catalog(
    catalog: &std::collections::HashMap<String, crate::llm::ProviderConfig>,
    origin: ModelOrigin,
) -> Vec<ModelChoice> {
    if catalog.is_empty() {
        return Vec::new();
    }
    let entries = crate::llm::load_direct_provider_catalog_shared(None);
    let mut choices: Vec<ModelChoice> = Vec::new();
    for (provider_id, config) in catalog {
        let declared: Vec<ModelChoice> = entries
            .iter()
            .filter(|entry| entry.id == crate::llm::physical_provider_id(provider_id))
            .flat_map(|entry| choices_from_entries(std::slice::from_ref(entry), origin))
            .collect();
        choices.extend(declared);
        if let Some(model) = config.model_name.as_deref().map(str::trim) {
            if !model.is_empty()
                && !choices
                    .iter()
                    .any(|choice| choice.provider == *provider_id && choice.model == model)
            {
                choices.push(ModelChoice::new(provider_id.clone(), model, origin));
            }
        }
    }
    choices
}

/// The answer `list_models` gives: the few best, one line each, and what to do
/// with them.
///
/// Short on purpose. The coordinator reads this mid-turn; a catalogue is a
/// catalogue, and `total` says how much it is not reading.
pub fn render_models(query: &str, hits: &[&ModelChoice], total: usize) -> String {
    let asked = query_words(query).join(" ");
    let mut lines: Vec<String> = Vec::new();
    if hits.is_empty() {
        if total == 0 {
            return "This host has no models to offer: no provider is configured here. \
                    A worker runs on your own model; do not invent a provider or a model id."
                .to_string();
        }
        return format!(
            "No model matches \"{asked}\" among the {total} this host has. Nothing was \
             guessed or renamed.\n\
             Call list_models with no query to see what there is, or with fewer words."
        );
    }
    lines.push(match asked.is_empty() {
        true => format!(
            "The {shown} model(s) this host has (of {total}), best first:",
            shown = hits.len()
        ),
        false => format!(
            "{shown} of {total} models match \"{asked}\":",
            shown = hits.len()
        ),
    });
    for hit in hits {
        let mut facts = vec![format!("origin={}", hit.origin.as_str())];
        if let Some(context) = hit.context_window {
            facts.push(format!("ctx={context}"));
        }
        if hit.subscription {
            facts.push("plan=yes".to_string());
        }
        if let Some(label) = hit.label.as_deref().filter(|label| !label.is_empty()) {
            facts.push(format!("name=\"{label}\""));
        }
        lines.push(format!(
            "- provider={provider} model={model} ({facts})",
            provider = hit.provider,
            model = hit.model,
            facts = facts.join(" ")
        ));
    }
    lines.push(
        "Name one with `provider` + `model` on sub_agent, or on a swarm_spawn member. \
         A pair this host does not serve is refused with the list of what it does."
            .to_string(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalogue() -> Vec<ModelChoice> {
        vec![
            ModelChoice::new("opencode-go", "deepseek-v4.1-flash", ModelOrigin::Server)
                .with_label(Some("DeepSeek V4.1 Flash".into()))
                .with_context(Some(1_000_000)),
            ModelChoice::new("opencode-go", "deepseek-v4-pro", ModelOrigin::Server)
                .with_label(Some("DeepSeek V4 Pro".into()))
                .with_context(Some(1_000_000)),
            ModelChoice::new("opencode-go", "muse-spark-1.3-contributor-free", ModelOrigin::Server),
            ModelChoice::new("mistral", "mistral-large", ModelOrigin::Server)
                .with_label(Some("Mistral Large".into()))
                .with_context(Some(128_000)),
            ModelChoice::new("tui:mistral", "mistral-small", ModelOrigin::Tui)
                .with_context(Some(32_000)),
            ModelChoice::new("deepseek", "deepseek-v4.1-flash", ModelOrigin::Tui)
                .with_context(Some(64_000))
                .with_subscription(true),
        ]
    }

    /// The sentence from the encargo: a person says «deepseek v4.1 flash in
    /// opencode go» and the agent finds `deepseek-v4.1-flash` on
    /// `opencode-go`. Both providers carry that id, so the words decide.
    #[test]
    fn a_spoken_request_finds_the_model_on_the_provider_it_named() {
        let choices = catalogue();
        let hits = find_models(&choices, "deepseek v4.1 flash opencode go", SEARCH_LIMIT);
        assert!(
            !hits.is_empty(),
            "the model has to be found from what the person said"
        );
        assert_eq!(hits[0].provider, "opencode-go");
        assert_eq!(hits[0].model, "deepseek-v4.1-flash");
        assert_eq!(hits[0].origin, ModelOrigin::Server);
    }

    /// The same model id exists on this machine's own `deepseek`. Naming the
    /// provider is how the person chooses between them.
    #[test]
    fn the_same_model_on_two_origins_is_answered_by_its_origin() {
        let choices = catalogue();
        let hits = find_models(&choices, "deepseek v4.1 flash deepseek tui", SEARCH_LIMIT);
        assert_eq!(
            hits.first().map(|hit| hit.origin),
            Some(ModelOrigin::Tui),
            "saying `tui` picks this machine's copy: {:?}",
            hits.iter().map(|h| (h.provider.as_str(), h.model.as_str())).collect::<Vec<_>>()
        );
    }

    /// A word nothing carries is not a hit. No fuzzy spelling that invents a
    /// model, and no falling back to whatever the host has.
    #[test]
    fn a_word_nothing_carries_finds_nothing_instead_of_something_else() {
        let choices = catalogue();
        assert!(find_models(&choices, "deepseek v4.1 flash opencode go kling", 8).is_empty());
        assert!(find_models(&choices, "gpt-6.2-sol", 8).is_empty());
    }

    /// The answer is a handful of lines, not the catalogue: twenty models and a
    /// question that names one returns one.
    #[test]
    fn the_answer_is_the_best_few_not_the_catalogue() {
        let mut choices = Vec::new();
        for index in 0..30 {
            choices.push(ModelChoice::new(
                "opencode-go",
                format!("muse-spark-1.{index}-free"),
                ModelOrigin::Server,
            ));
        }
        choices.push(
            ModelChoice::new("opencode-go", "deepseek-v4.1-flash", ModelOrigin::Server)
                .with_label(Some("DeepSeek V4.1 Flash".into()))
                .with_context(Some(1_000_000)),
        );
        let hits = find_models(&choices, "deepseek v4.1 flash", SEARCH_LIMIT);
        assert_eq!(hits.len(), 1, "one model matches, and the rest are not shown");
        let rendered = render_models("deepseek v4.1 flash", &hits, choices.len());
        assert!(rendered.contains("deepseek-v4.1-flash"), "{rendered}");
        assert!(rendered.contains("provider=opencode-go"), "{rendered}");
        assert!(
            rendered.contains("1 of 31"),
            "the answer says how much it is not showing: {rendered}"
        );
        assert!(
            rendered.lines().count() <= 4,
            "a short answer, one line per model: {rendered}"
        );
        assert!(
            !rendered.contains("muse-spark"),
            "the catalogue stays out of the answer: {rendered}"
        );
    }

    /// What the agent needs to choose: origin, context window, whether the
    /// model is covered by a plan, and its human name.
    #[test]
    fn each_line_says_origin_context_plan_and_label() {
        let choices = catalogue();
        let hits = find_models(&choices, "deepseek v4.1 flash deepseek tui", 1);
        let rendered = render_models("deepseek v4.1 flash deepseek tui", &hits, choices.len());
        assert!(rendered.contains("origin=tui"), "{rendered}");
        assert!(rendered.contains("ctx=64000"), "{rendered}");
        assert!(rendered.contains("plan=yes"), "{rendered}");
        assert!(
            rendered.contains("sub_agent") && rendered.contains("swarm_spawn"),
            "it says what to do with a hit: {rendered}"
        );
    }

    /// The fallback a surface with no list of its own gets: the models a
    /// provider's catalogue entry declares, with the name and the context the
    /// person would quote, cut down to the two real ids this lot is about.
    #[test]
    fn the_fallback_reads_the_models_a_provider_declares() {
        let mut entry = crate::llm::DirectProviderCatalogEntry {
            id: "opencode-go".into(),
            label: Some("OpenCode Go".into()),
            base_url: "https://opencode.ai/inference/go/openai/v1".into(),
            default_model: Some("deepseek-v4-pro".into()),
            models: vec!["deepseek-v4-pro".into(), "deepseek-v4.1-flash".into()],
            ..Default::default()
        };
        entry.model_names.insert(
            "deepseek-v4.1-flash".into(),
            "DeepSeek V4.1 Flash".into(),
        );
        entry
            .model_context_sizes
            .insert("deepseek-v4.1-flash".into(), 1_000_000);
        let choices = choices_from_entries(std::slice::from_ref(&entry), ModelOrigin::Server);
        assert_eq!(choices.len(), 2, "both declared models: {choices:?}");
        let flash = choices
            .iter()
            .find(|choice| choice.model == "deepseek-v4.1-flash")
            .expect("the flash model is listed");
        assert_eq!(flash.label.as_deref(), Some("DeepSeek V4.1 Flash"));
        assert_eq!(flash.context_window, Some(1_000_000));
        assert!(!flash.subscription, "opencode-go is metered, not a plan");
        let hits = find_models(&choices, "deepseek v4.1 flash opencode go", SEARCH_LIMIT);
        assert_eq!(hits.first().map(|hit| hit.model.as_str()), Some("deepseek-v4.1-flash"));
    }

    /// A variant is a model a worker can be put on, and it answers with the
    /// name it was given and the context of the model it points at.
    #[test]
    fn the_fallback_offers_a_variant_beside_the_model_it_points_at() {
        let entry: crate::llm::DirectProviderCatalogEntry = serde_json::from_value(
            serde_json::json!({
                "id": "local",
                "baseUrl": "http://model-box:8081",
                "models": ["qwen4-35b-a3b"],
                "modelContextSizes": { "qwen4-35b-a3b": 262144 },
                "modelVariants": {
                    "qwen4-35b-a3b+lora": {
                        "model": "qwen4-35b-a3b",
                        "label": "Qwen4 + LoRA Blazer",
                        "body": { "lora": [{ "id": 0, "scale": 1.0 }] }
                    }
                }
            }),
        )
        .unwrap();

        let choices = choices_from_entries(std::slice::from_ref(&entry), ModelOrigin::Local);
        let variant = choices
            .iter()
            .find(|choice| choice.model == "qwen4-35b-a3b+lora")
            .expect("the variant is a model this host can run");
        assert_eq!(variant.label.as_deref(), Some("Qwen4 + LoRA Blazer"));
        assert_eq!(
            variant.context_window,
            Some(262144),
            "the context is the model's, and nothing declares the variant's own"
        );

        let hits = find_models(&choices, "qwen4 lora", SEARCH_LIMIT);
        assert_eq!(
            hits.first().map(|hit| hit.model.as_str()),
            Some("qwen4-35b-a3b+lora")
        );
    }

    /// No provider at all is said plainly; inventing one is what this answer
    /// exists to prevent.
    #[test]
    fn an_empty_host_says_it_has_nothing_instead_of_inventing() {
        let rendered = render_models("anything", &[], 0);
        assert!(rendered.contains("no models"), "{rendered}");
        assert!(rendered.contains("do not invent"), "{rendered}");
    }

    /// A clash is a prefix, and everything physical strips it: the effort
    /// ladder and the price book ask the provider by its own id.
    #[test]
    fn a_clashing_provider_carries_its_origin_and_strips_it_for_the_provider() {
        let clashing = provider_key("mistral", ModelOrigin::Tui, true);
        assert_eq!(clashing, "tui:mistral");
        assert_eq!(provider_key("mistral", ModelOrigin::Server, true), "mistral");
        assert_eq!(provider_key("deepseek", ModelOrigin::Tui, false), "deepseek");
        let choice = ModelChoice::new(clashing, "mistral-small", ModelOrigin::Tui);
        assert_eq!(choice.physical_provider(), "mistral");
    }
}
