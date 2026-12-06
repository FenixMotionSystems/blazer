//! Per-model sampling: the `modelSampling` block of a provider entry, what each
//! provider will actually take on the wire, and the ONE precedence order the
//! request body is built from.
//!
//! Why this module exists: the values used to come from four unrelated places —
//! the request, a hard-coded card per family (`reasoning.rs`), a provider-wide
//! `temperature`/`top_p`, and a family table in `llm.rs` — and every one of them
//! was decided inside the body builder. A local model whose numbers differ from
//! the card's had no way to say so short of a rebuild.
//!
//! Two rules live here and nowhere else:
//!
//!   1. [`resolve_turn_sampling`]: which layer answers, field by field.
//!   2. [`sampling_support`]: which of those fields the endpoint accepts. A
//!      value the endpoint would refuse is dropped before it reaches the body,
//!      once, with a line in the log.

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashSet;
use std::sync::Mutex;
use tracing::warn;

/// The sampling knobs Blazer can put on the wire, every one optional.
///
/// `None` means «this layer says nothing», which is not the same as a value:
/// the next layer answers, and when no layer does the key is left out of the
/// request and the endpoint applies its own default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SamplingParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "topP")]
    pub top_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "topK")]
    pub top_k: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "minP")]
    pub min_p: Option<f32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "presencePenalty"
    )]
    pub presence_penalty: Option<f32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "frequencyPenalty"
    )]
    pub frequency_penalty: Option<f32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "repeatPenalty"
    )]
    pub repeat_penalty: Option<f32>,
}

impl SamplingParams {
    /// Nothing declared: every knob falls through to the next layer.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Take every value `higher` declares, keeping this layer's own where it
    /// says nothing. Used to build the chain from its lowest layer up.
    fn overlay(&mut self, higher: &SamplingParams) {
        self.temperature = higher.temperature.or(self.temperature);
        self.top_p = higher.top_p.or(self.top_p);
        self.top_k = higher.top_k.or(self.top_k);
        self.min_p = higher.min_p.or(self.min_p);
        self.presence_penalty = higher.presence_penalty.or(self.presence_penalty);
        self.frequency_penalty = higher.frequency_penalty.or(self.frequency_penalty);
        self.repeat_penalty = higher.repeat_penalty.or(self.repeat_penalty);
    }

    /// The value of one field, for the filter and its log line.
    pub fn value_of(&self, field: SamplingField) -> Option<f64> {
        match field {
            SamplingField::Temperature => self.temperature.map(f64::from),
            SamplingField::TopP => self.top_p.map(f64::from),
            SamplingField::TopK => self.top_k.map(f64::from),
            SamplingField::MinP => self.min_p.map(f64::from),
            SamplingField::PresencePenalty => self.presence_penalty.map(f64::from),
            SamplingField::FrequencyPenalty => self.frequency_penalty.map(f64::from),
            SamplingField::RepeatPenalty => self.repeat_penalty.map(f64::from),
        }
    }

    /// Drop one field, for a value the endpoint will not take.
    fn clear(&mut self, field: SamplingField) {
        match field {
            SamplingField::Temperature => self.temperature = None,
            SamplingField::TopP => self.top_p = None,
            SamplingField::TopK => self.top_k = None,
            SamplingField::MinP => self.min_p = None,
            SamplingField::PresencePenalty => self.presence_penalty = None,
            SamplingField::FrequencyPenalty => self.frequency_penalty = None,
            SamplingField::RepeatPenalty => self.repeat_penalty = None,
        }
    }
}

/// One model's sampling block: values shared by both modes, and what each mode
/// overrides. A model that samples one way whether or not it thinks writes only
/// the shared part; one that differs writes `thinking` and `plain`.
///
/// ```json
/// "modelSampling": {
///   "qwen4-35b-a3b": {
///     "thinking": { "temperature": 1.0, "top_p": 0.95, "top_k": 20, "min_p": 0.05 },
///     "plain":    { "temperature": 0.7, "top_p": 0.8, "top_k": 20, "min_p": 0.05, "presence_penalty": 1.5 }
///   }
/// }
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelSampling {
    pub common: SamplingParams,
    pub thinking: SamplingParams,
    pub plain: SamplingParams,
}

impl ModelSampling {
    pub fn is_empty(&self) -> bool {
        self.common.is_empty() && self.thinking.is_empty() && self.plain.is_empty()
    }

    /// What this model samples with in one mode: the shared block, overlaid by
    /// the mode's own.
    pub fn for_mode(&self, thinking: bool) -> SamplingParams {
        let mut out = self.common;
        out.overlay(if thinking {
            &self.thinking
        } else {
            &self.plain
        });
        out
    }

    /// Fold the older per-model maps (`modelTemperatures`/`modelTopP`) into the
    /// shared block. They are the same layer this block is — one model's own
    /// numbers — and they keep being read so a file written before this existed
    /// does not lose its values. An explicit `modelSampling` value wins.
    pub fn with_legacy_values(mut self, temperature: Option<f32>, top_p: Option<f32>) -> Self {
        self.common.temperature = self.common.temperature.or(temperature);
        self.common.top_p = self.common.top_p.or(top_p);
        self
    }

    /// `self` with every value `higher` declares laid on top, knob by knob.
    ///
    /// This is how a `modelVariants` block overrides the model it points at
    /// without restating it: a variant that only changes `plain.temperature`
    /// keeps the shared `top_p`, the `thinking` numbers and everything else.
    pub fn overlaid_by(&self, higher: &ModelSampling) -> ModelSampling {
        let mut out = self.clone();
        out.common.overlay(&higher.common);
        out.thinking.overlay(&higher.thinking);
        out.plain.overlay(&higher.plain);
        out
    }
}

impl Serialize for ModelSampling {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Written flat (`temperature` beside `thinking`), so the file keeps the
        // shape a person typed: the shared knobs first, then the two modes.
        fn entry<'a, M: SerializeMap>(
            map: &mut M,
            key: &str,
            value: Option<f32>,
        ) -> Result<(), M::Error> {
            match value {
                Some(value) => map.serialize_entry(key, &value),
                None => Ok(()),
            }
        }

        let mut map = serializer.serialize_map(None)?;
        entry(&mut map, "temperature", self.common.temperature)?;
        entry(&mut map, "top_p", self.common.top_p)?;
        entry(&mut map, "min_p", self.common.min_p)?;
        entry(&mut map, "presence_penalty", self.common.presence_penalty)?;
        entry(&mut map, "frequency_penalty", self.common.frequency_penalty)?;
        entry(&mut map, "repeat_penalty", self.common.repeat_penalty)?;
        if let Some(top_k) = self.common.top_k {
            map.serialize_entry("top_k", &top_k)?;
        }
        if !self.thinking.is_empty() {
            map.serialize_entry("thinking", &self.thinking)?;
        }
        if !self.plain.is_empty() {
            map.serialize_entry("plain", &self.plain)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for ModelSampling {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, MapAccess, Visitor};
        use std::fmt;

        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ModelSampling;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sampling block: the knobs, and optionally `thinking` and `plain`")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ModelSampling, A::Error> {
                let mut out = ModelSampling::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "thinking" => out.thinking = map.next_value()?,
                        "plain" => out.plain = map.next_value()?,
                        "temperature" => out.common.temperature = map.next_value()?,
                        "top_p" | "topP" => out.common.top_p = map.next_value()?,
                        "top_k" | "topK" => out.common.top_k = map.next_value()?,
                        "min_p" | "minP" => out.common.min_p = map.next_value()?,
                        "presence_penalty" | "presencePenalty" => {
                            out.common.presence_penalty = map.next_value()?
                        }
                        "frequency_penalty" | "frequencyPenalty" => {
                            out.common.frequency_penalty = map.next_value()?
                        }
                        "repeat_penalty" | "repeatPenalty" => {
                            out.common.repeat_penalty = map.next_value()?
                        }
                        // A typo must not cost the whole file: the rest of the
                        // block still applies, and the line says which key was
                        // not understood.
                        other => {
                            map.next_value::<IgnoredAny>()?;
                            warn!(
                                "modelSampling: '{other}' is not a sampling knob; ignored \
                                 (accepted: temperature, top_p, top_k, min_p, \
                                 presence_penalty, frequency_penalty, repeat_penalty, \
                                 thinking, plain)"
                            );
                        }
                    }
                }
                Ok(out)
            }
        }

        deserializer.deserialize_map(V)
    }
}

/// One knob, as a name the filter and its log line can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SamplingField {
    Temperature,
    TopP,
    TopK,
    MinP,
    PresencePenalty,
    FrequencyPenalty,
    RepeatPenalty,
}

impl SamplingField {
    pub const ALL: [SamplingField; 7] = [
        SamplingField::Temperature,
        SamplingField::TopP,
        SamplingField::TopK,
        SamplingField::MinP,
        SamplingField::PresencePenalty,
        SamplingField::FrequencyPenalty,
        SamplingField::RepeatPenalty,
    ];

    /// The wire name, which is also the name in the configuration file.
    pub fn key(self) -> &'static str {
        match self {
            SamplingField::Temperature => "temperature",
            SamplingField::TopP => "top_p",
            SamplingField::TopK => "top_k",
            SamplingField::MinP => "min_p",
            SamplingField::PresencePenalty => "presence_penalty",
            SamplingField::FrequencyPenalty => "frequency_penalty",
            SamplingField::RepeatPenalty => "repeat_penalty",
        }
    }
}

/// Which of the knobs one endpoint accepts.
///
/// Sending a field a provider does not know is not harmless everywhere: Mistral
/// answers a body it did not declare with a 422, and OpenAI's current chat
/// models refuse `top_k` and `min_p` inside their 400 list. So the filter is a
/// table and not a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SamplingSupport {
    temperature: bool,
    top_p: bool,
    top_k: bool,
    min_p: bool,
    presence_penalty: bool,
    frequency_penalty: bool,
    repeat_penalty: bool,
}

impl SamplingSupport {
    /// Every knob: what a local runtime (llama.cpp, vLLM, SGLang, LM Studio,
    /// Ollama) takes, and the case this whole block exists for.
    pub const ALL: SamplingSupport = SamplingSupport {
        temperature: true,
        top_p: true,
        top_k: true,
        min_p: true,
        presence_penalty: true,
        frequency_penalty: true,
        repeat_penalty: true,
    };

    /// Nothing at all: for a model that refuses the whole family of fields.
    pub const NONE: SamplingSupport = SamplingSupport {
        temperature: false,
        top_p: false,
        top_k: false,
        min_p: false,
        presence_penalty: false,
        frequency_penalty: false,
        repeat_penalty: false,
    };

    pub fn allows(self, field: SamplingField) -> bool {
        match field {
            SamplingField::Temperature => self.temperature,
            SamplingField::TopP => self.top_p,
            SamplingField::TopK => self.top_k,
            SamplingField::MinP => self.min_p,
            SamplingField::PresencePenalty => self.presence_penalty,
            SamplingField::FrequencyPenalty => self.frequency_penalty,
            SamplingField::RepeatPenalty => self.repeat_penalty,
        }
    }

    /// The same table with the named fields allowed and everything else out.
    fn only(fields: &[SamplingField]) -> Self {
        let mut out = SamplingSupport::NONE;
        for field in fields {
            match field {
                SamplingField::Temperature => out.temperature = true,
                SamplingField::TopP => out.top_p = true,
                SamplingField::TopK => out.top_k = true,
                SamplingField::MinP => out.min_p = true,
                SamplingField::PresencePenalty => out.presence_penalty = true,
                SamplingField::FrequencyPenalty => out.frequency_penalty = true,
                SamplingField::RepeatPenalty => out.repeat_penalty = true,
            }
        }
        out
    }
}

/// What `provider` accepts, for this model.
///
/// A local endpoint accepts everything and is answered first: it is the case
/// the block exists for, and no cloud rule has any business restricting what a
/// runtime on this machine takes. Everything below is a table of things their
/// own documentation declares, and a host nobody wrote down keeps exactly the
/// fields Blazer sent it before this table existed — a filter that started
/// dropping `top_k` from every relay would be a regression dressed as a rule.
pub fn sampling_support(provider: &crate::llm::ProviderConfig, model: &str) -> SamplingSupport {
    use SamplingField::*;

    if crate::stream_guard::endpoint_is_local(&provider.base_url) {
        return SamplingSupport::ALL;
    }
    let id = model.trim().to_ascii_lowercase();
    match provider.provider {
        // The Messages API takes temperature, top_p and top_k, and none of the
        // penalty knobs: `min_p` and `repeat_penalty` are llama.cpp's, and
        // `presence_penalty`/`frequency_penalty` are OpenAI's.
        crate::llm::ProviderKind::AnthropicCompat => {
            SamplingSupport::only(&[Temperature, TopP, TopK])
        }
        // The Responses API takes `temperature` and `top_p` for a model that
        // does not reason. The plan's restricted variant refuses both outright,
        // and every model it serves reasons: there is nothing to express.
        crate::llm::ProviderKind::OpenAiResponses => {
            if provider.chatgpt_plan || crate::reasoning::is_openai_reasoning_family(&id) {
                SamplingSupport::NONE
            } else {
                SamplingSupport::only(&[Temperature, TopP])
            }
        }
        crate::llm::ProviderKind::OpenAiCompat => {
            let host = host_of(&provider.base_url);
            if host.contains("api.openai.com") || host.contains(".openai.azure.com") {
                // A reasoning model refuses the whole set, penalties included,
                // and says so in the 400 that names them.
                if crate::reasoning::is_openai_reasoning_family(&id) {
                    return SamplingSupport::NONE;
                }
                return SamplingSupport::only(&[
                    Temperature,
                    TopP,
                    PresencePenalty,
                    FrequencyPenalty,
                ]);
            }
            // DeepSeek and Mistral document `temperature`, `top_p` and the two
            // penalties, and neither has `top_k` or `min_p`. Mistral is also
            // the host that answers an undeclared field with a 422.
            if host.contains("deepseek") || host.contains("mistral.ai") {
                return SamplingSupport::only(&[
                    Temperature,
                    TopP,
                    PresencePenalty,
                    FrequencyPenalty,
                ]);
            }
            // OpenRouter forwards the llama.cpp-shaped knobs to the upstream
            // provider; its name for the repetition knob is a different field
            // (`repetition_penalty`), which Blazer does not send.
            if host.contains("openrouter.ai") {
                return SamplingSupport::only(&[
                    Temperature,
                    TopP,
                    TopK,
                    MinP,
                    PresencePenalty,
                    FrequencyPenalty,
                ]);
            }
            // Nobody described this host: the same set it was sent yesterday.
            SamplingSupport::only(&[
                Temperature,
                TopP,
                TopK,
                MinP,
                PresencePenalty,
                FrequencyPenalty,
            ])
        }
    }
}

fn host_of(base_url: &str) -> String {
    reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_else(|| base_url.trim().to_ascii_lowercase())
}

/// Drop the values this endpoint will not take, saying so ONCE per endpoint and
/// field: a loop that samples every turn would otherwise repeat the line every
/// turn.
pub fn enforce_support(
    mut values: SamplingParams,
    support: SamplingSupport,
    endpoint: &str,
) -> SamplingParams {
    for field in SamplingField::ALL {
        if support.allows(field) {
            continue;
        }
        let Some(value) = values.value_of(field) else {
            continue;
        };
        values.clear(field);
        warn_once(endpoint, field, value);
    }
    values
}

/// One line per (endpoint, field) per process. The configuration screen is the
/// place to see the whole picture; this is what says why a configured value
/// never reached the model.
fn warn_once(endpoint: &str, field: SamplingField, value: f64) {
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let key = format!("{endpoint}|{}", field.key());
    let first = {
        let mut seen = SEEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        seen.get_or_insert_with(HashSet::new).insert(key)
    };
    if first {
        warn!(
            "{endpoint} does not accept {}, so {value} is not sent; the endpoint's own \
             default applies",
            field.key()
        );
    }
}

/// The sampling one turn runs with, field by field, highest layer first:
///
///   1. the request — which is also where the agent profile and the TUI's
///      generation settings land, because the loop folds them into `ChatInput`
///      before the call (`GenerationConfig` → `ChatInput`);
///   2. the provider entry's `modelSampling` for this model and mode;
///   3. the family card in `reasoning.rs`, for this mode;
///   4. the provider-wide `temperature`/`top_p`/`top_k`;
///   5. the family table (`llm::family_sampling_defaults`);
///   6. nothing — the key is left out and the endpoint decides.
///
/// This is the only place that order is written. A layer that says nothing
/// about a field does not vote on it: each of the seven is resolved on its own.
pub fn resolve_turn_sampling(
    request: &SamplingParams,
    model_layer: &SamplingParams,
    card: Option<&crate::reasoning::ModeSampling>,
    provider: &SamplingParams,
    family: &crate::llm::FamilySamplingDefaults,
) -> SamplingParams {
    // Built from the bottom up, so the code reads in the opposite order to the
    // list above: what a layer says wins over everything laid down before it.
    let mut out = SamplingParams::from(*family);
    out.overlay(provider);
    if let Some(card) = card {
        out.overlay(&SamplingParams::from(*card));
    }
    out.overlay(model_layer);
    out.overlay(request);
    out
}

impl From<crate::llm::FamilySamplingDefaults> for SamplingParams {
    fn from(family: crate::llm::FamilySamplingDefaults) -> Self {
        SamplingParams {
            temperature: family.temperature,
            top_p: family.top_p,
            top_k: family.top_k,
            ..Default::default()
        }
    }
}

impl From<crate::reasoning::ModeSampling> for SamplingParams {
    fn from(card: crate::reasoning::ModeSampling) -> Self {
        SamplingParams {
            temperature: card.temperature,
            top_p: card.top_p,
            top_k: card.top_k,
            min_p: card.min_p,
            presence_penalty: card.presence_penalty,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{FamilySamplingDefaults, ProviderConfig, ProviderKind};
    use crate::reasoning::ModeSampling;

    fn params(temperature: Option<f32>, top_p: Option<f32>, top_k: Option<u32>) -> SamplingParams {
        SamplingParams {
            temperature,
            top_p,
            top_k,
            ..Default::default()
        }
    }

    fn parse(json: &str) -> ModelSampling {
        serde_json::from_str(json).expect("the block parses")
    }

    // ── the block's shape ───────────────────────────────────────────────────

    #[test]
    fn a_block_can_speak_for_both_modes_or_for_one_of_them() {
        let both = parse(r#"{"temperature": 0.6, "top_p": 0.9}"#);
        assert_eq!(both.for_mode(true).temperature, Some(0.6));
        assert_eq!(both.for_mode(false).temperature, Some(0.6));
        assert_eq!(both.for_mode(false).top_p, Some(0.9));

        let split = parse(
            r#"{"thinking": {"temperature": 1.0, "top_k": 20},
                "plain": {"temperature": 0.7, "presence_penalty": 1.5}}"#,
        );
        assert_eq!(split.for_mode(true).temperature, Some(1.0));
        assert_eq!(split.for_mode(true).top_k, Some(20));
        assert_eq!(split.for_mode(true).presence_penalty, None);
        assert_eq!(split.for_mode(false).temperature, Some(0.7));
        assert_eq!(split.for_mode(false).presence_penalty, Some(1.5));
        assert_eq!(split.for_mode(false).top_k, None);
    }

    /// The shared block is the floor under both modes, so a model that only
    /// differs in one number does not have to repeat the rest twice.
    #[test]
    fn a_shared_value_survives_the_mode_that_does_not_override_it() {
        let block = parse(
            r#"{"top_p": 0.95, "top_k": 20, "min_p": 0.05,
                "thinking": {"temperature": 1.0},
                "plain": {"temperature": 0.7}}"#,
        );
        for (thinking, temperature) in [(true, 1.0_f32), (false, 0.7_f32)] {
            let mode = block.for_mode(thinking);
            assert_eq!(mode.temperature, Some(temperature));
            assert_eq!(mode.top_p, Some(0.95));
            assert_eq!(mode.top_k, Some(20));
            assert_eq!(mode.min_p, Some(0.05));
        }
    }

    /// camelCase is what the rest of `providers.json` uses, and snake_case is
    /// what the wire and the TOML use. Both are read, so a file is right
    /// whichever one a person copied from the docs.
    #[test]
    fn the_knobs_are_read_in_both_spellings() {
        let camel = parse(r#"{"topP": 0.9, "topK": 12, "minP": 0.02, "presencePenalty": 1.1}"#);
        let snake = parse(r#"{"top_p": 0.9, "top_k": 12, "min_p": 0.02, "presence_penalty": 1.1}"#);
        assert_eq!(camel, snake);
        assert_eq!(snake.common.top_k, Some(12));
        assert_eq!(snake.common.min_p, Some(0.02));
    }

    #[test]
    fn a_typo_does_not_take_the_rest_of_the_block_with_it() {
        let block = parse(r#"{"top_k": 20, "temperatur": 0.3}"#);
        assert_eq!(block.common.top_k, Some(20));
        assert_eq!(block.common.temperature, None);
    }

    /// Every field is optional, and `{}` is a real, empty block: a model whose
    /// sampling must come from the layers below.
    #[test]
    fn an_empty_block_says_nothing_about_anything() {
        let block = parse("{}");
        assert!(block.is_empty());
        assert_eq!(block.for_mode(true), SamplingParams::default());
    }

    /// The block is written back when the web or the TUI edits another field of
    /// the same provider, so what one writes must be what one reads.
    #[test]
    fn the_block_survives_a_round_trip() {
        let text = r#"{"top_p":0.95,"top_k":20,"min_p":0.05,"thinking":{"temperature":1.0},"plain":{"temperature":0.7,"presence_penalty":1.5}}"#;
        let block = parse(text);
        let again = serde_json::to_string(&block).expect("serializes");
        assert_eq!(parse(&again), block, "{again}");
    }

    /// The older per-model maps are the same layer. A file written before this
    /// block existed keeps meaning what it meant.
    #[test]
    fn the_legacy_maps_fill_the_shared_block_and_lose_to_an_explicit_one() {
        let bare = ModelSampling::default().with_legacy_values(Some(0.4), Some(0.8));
        assert_eq!(bare.for_mode(true).temperature, Some(0.4));
        assert_eq!(bare.for_mode(false).top_p, Some(0.8));

        let explicit = parse(r#"{"temperature": 1.0}"#).with_legacy_values(Some(0.4), None);
        assert_eq!(explicit.for_mode(true).temperature, Some(1.0));
        assert_eq!(explicit.for_mode(false).temperature, Some(1.0));
    }

    // ── the precedence ──────────────────────────────────────────────────────

    #[test]
    fn each_layer_is_asked_in_turn_and_a_silent_one_does_not_vote() {
        let request = SamplingParams {
            temperature: Some(0.3),
            ..Default::default()
        };
        let model_layer = params(Some(0.4), Some(0.85), Some(40));
        let card = ModeSampling {
            temperature: Some(1.0),
            top_p: Some(0.95),
            top_k: Some(20),
            min_p: Some(0.05),
            presence_penalty: Some(1.5),
        };
        let provider = params(Some(0.2), Some(0.9), None);
        let family = FamilySamplingDefaults {
            temperature: Some(0.6),
            top_p: Some(0.8),
            top_k: Some(10),
        };

        let got = resolve_turn_sampling(&request, &model_layer, Some(&card), &provider, &family);
        // 1. the request wins for the one field it names.
        assert_eq!(got.temperature, Some(0.3));
        // 2. the model's own block comes next.
        assert_eq!(got.top_p, Some(0.85));
        assert_eq!(got.top_k, Some(40));
        // 3. nothing above the card names min_p, so the card answers.
        assert_eq!(got.min_p, Some(0.05));
        // 5. only the card speaks for presence penalty here.
        assert_eq!(got.presence_penalty, Some(1.5));
    }

    #[test]
    fn the_card_beats_the_provider_which_beats_the_family_table() {
        let card = ModeSampling {
            temperature: Some(1.0),
            ..Default::default()
        };
        let got = resolve_turn_sampling(
            &SamplingParams::default(),
            &SamplingParams::default(),
            Some(&card),
            &params(Some(0.2), Some(0.5), None),
            &FamilySamplingDefaults {
                temperature: Some(0.6),
                top_p: Some(0.8),
                top_k: Some(10),
            },
        );
        assert_eq!(got.temperature, Some(1.0), "the card answers first");
        assert_eq!(got.top_p, Some(0.5), "then the provider");
        assert_eq!(got.top_k, Some(10), "then the family table");

        let no_card = resolve_turn_sampling(
            &SamplingParams::default(),
            &SamplingParams::default(),
            None,
            &params(Some(0.2), None, None),
            &FamilySamplingDefaults {
                temperature: Some(0.6),
                top_p: Some(0.8),
                top_k: Some(10),
            },
        );
        assert_eq!(no_card.temperature, Some(0.2));
        assert_eq!(no_card.top_p, Some(0.8));
    }

    /// Nothing declared anywhere: every key stays out of the body, which is
    /// what lets the endpoint apply its own default.
    #[test]
    fn six_silent_layers_resolve_to_nothing() {
        let got = resolve_turn_sampling(
            &SamplingParams::default(),
            &SamplingParams::default(),
            None,
            &SamplingParams::default(),
            &FamilySamplingDefaults::default(),
        );
        assert!(got.is_empty(), "{got:?}");
    }

    /// The two knobs Blazer only learned about with this block have no card,
    /// provider or family source: whatever the model declares is what is sent.
    #[test]
    fn the_new_knobs_come_from_the_layers_that_can_name_them() {
        let model_layer = SamplingParams {
            frequency_penalty: Some(0.3),
            repeat_penalty: Some(1.1),
            ..Default::default()
        };
        let got = resolve_turn_sampling(
            &SamplingParams::default(),
            &model_layer,
            None,
            &SamplingParams::default(),
            &FamilySamplingDefaults::default(),
        );
        assert_eq!(got.frequency_penalty, Some(0.3));
        assert_eq!(got.repeat_penalty, Some(1.1));
    }

    // ── what each endpoint accepts ──────────────────────────────────────────

    fn provider_at(base_url: &str, kind: ProviderKind) -> ProviderConfig {
        ProviderConfig {
            base_url: base_url.to_string(),
            provider: kind,
            ..Default::default()
        }
    }

    #[test]
    fn a_local_endpoint_takes_every_knob() {
        let local = provider_at("http://127.0.0.1:8081", ProviderKind::OpenAiCompat);
        assert_eq!(
            sampling_support(&local, "qwen4-35b-a3b"),
            SamplingSupport::ALL
        );
        let lan = provider_at("http://192.168.1.20:8081", ProviderKind::OpenAiCompat);
        assert_eq!(
            sampling_support(&lan, "qwen4-35b-a3b"),
            SamplingSupport::ALL
        );
    }

    /// Anthropic's Messages API takes all three of its own, and none of the
    /// penalty knobs: `min_p` and `repeat_penalty` are llama.cpp's, and
    /// `presence_penalty`/`frequency_penalty` are OpenAI's.
    #[test]
    fn anthropic_takes_temperature_top_p_and_top_k() {
        let anthropic = provider_at("https://api.anthropic.com", ProviderKind::AnthropicCompat);
        let support = sampling_support(&anthropic, "claude-opus-4-8");
        assert!(support.allows(SamplingField::Temperature));
        assert!(support.allows(SamplingField::TopP));
        assert!(support.allows(SamplingField::TopK));
        assert!(!support.allows(SamplingField::MinP));
        assert!(!support.allows(SamplingField::PresencePenalty));
        assert!(!support.allows(SamplingField::FrequencyPenalty));
        assert!(!support.allows(SamplingField::RepeatPenalty));
    }

    /// OpenAI's chat models refuse `top_k` and `min_p` in the 400 that names
    /// them, and a reasoning model refuses the sampling knobs altogether.
    #[test]
    fn openai_chat_takes_the_penalties_and_nothing_llama_cpp_shaped() {
        let openai = provider_at("https://api.openai.com/v1", ProviderKind::OpenAiCompat);
        let plain = sampling_support(&openai, "gpt-4.1-mini");
        assert!(plain.allows(SamplingField::Temperature));
        assert!(plain.allows(SamplingField::TopP));
        assert!(!plain.allows(SamplingField::TopK));
        assert!(!plain.allows(SamplingField::MinP));
        assert!(plain.allows(SamplingField::PresencePenalty));
        assert!(plain.allows(SamplingField::FrequencyPenalty));
        assert!(!plain.allows(SamplingField::RepeatPenalty));

        let reasoning = sampling_support(&openai, "gpt-5.2");
        assert!(!reasoning.allows(SamplingField::Temperature));
        assert!(!reasoning.allows(SamplingField::TopP));
        assert!(!reasoning.allows(SamplingField::PresencePenalty));
        assert!(!reasoning.allows(SamplingField::FrequencyPenalty));
    }

    /// The ChatGPT plan's Responses endpoint refuses `temperature` outright,
    /// plan or plain API: its models are all reasoning ones.
    #[test]
    fn the_responses_endpoint_takes_no_sampling() {
        let mut plan = provider_at(
            "https://chatgpt.com/backend-api/codex",
            ProviderKind::OpenAiResponses,
        );
        plan.chatgpt_plan = true;
        assert_eq!(
            sampling_support(&plan, "gpt-6.2-sol"),
            SamplingSupport::NONE
        );

        let responses = provider_at(
            "https://api.openai.com/v1/responses",
            ProviderKind::OpenAiResponses,
        );
        assert_eq!(
            sampling_support(&responses, "gpt-6.2-sol"),
            SamplingSupport::NONE
        );
    }

    /// Another hosted API is a table entry of its own: DeepSeek and Mistral take
    /// temperature/top_p and the two penalties, and neither takes `top_k`.
    #[test]
    fn the_other_apis_take_what_their_schema_declares() {
        for (url, kind, model) in [
            (
                "https://api.deepseek.com/v1",
                ProviderKind::OpenAiCompat,
                "deepseek-v4.1",
            ),
            (
                "https://api.mistral.ai/v1",
                ProviderKind::OpenAiCompat,
                "mistral-large-3",
            ),
        ] {
            let support = sampling_support(&provider_at(url, kind), model);
            assert!(support.allows(SamplingField::Temperature), "{url}");
            assert!(support.allows(SamplingField::TopP), "{url}");
            assert!(!support.allows(SamplingField::TopK), "{url}");
            assert!(!support.allows(SamplingField::MinP), "{url}");
            assert!(!support.allows(SamplingField::RepeatPenalty), "{url}");
            assert!(support.allows(SamplingField::FrequencyPenalty), "{url}");
        }
    }

    /// A host nobody described keeps exactly the fields Blazer sent it before
    /// this table existed: a filter that silently started dropping `top_k` from
    /// every relay would be a regression dressed as a rule.
    #[test]
    fn an_undescribed_host_keeps_the_fields_it_always_got() {
        let unknown = provider_at("https://llm.example.com/v1", ProviderKind::OpenAiCompat);
        let support = sampling_support(&unknown, "some-model");
        for field in [
            SamplingField::Temperature,
            SamplingField::TopP,
            SamplingField::TopK,
            SamplingField::MinP,
            SamplingField::PresencePenalty,
            SamplingField::FrequencyPenalty,
        ] {
            assert!(support.allows(field), "{} lost", field.key());
        }
        assert!(!support.allows(SamplingField::RepeatPenalty));
    }

    // ── the filter ──────────────────────────────────────────────────────────

    #[test]
    fn a_value_the_endpoint_refuses_is_dropped_and_the_rest_stays() {
        let values = SamplingParams {
            temperature: Some(0.7),
            top_p: Some(0.9),
            top_k: Some(20),
            min_p: Some(0.05),
            presence_penalty: Some(0.0),
            frequency_penalty: None,
            repeat_penalty: Some(1.05),
        };
        let openai = SamplingSupport::only(&[
            SamplingField::Temperature,
            SamplingField::TopP,
            SamplingField::PresencePenalty,
            SamplingField::FrequencyPenalty,
        ]);
        let got = enforce_support(values, openai, "api.openai.com");
        assert_eq!(got.temperature, Some(0.7));
        assert_eq!(got.top_p, Some(0.9));
        // A configured 0.0 is a value, and a supported one: it must survive.
        assert_eq!(got.presence_penalty, Some(0.0));
        assert_eq!(got.top_k, None);
        assert_eq!(got.min_p, None);
        assert_eq!(got.repeat_penalty, None);
    }

    #[test]
    fn the_filter_says_nothing_about_a_value_nobody_declared() {
        let got = enforce_support(
            SamplingParams::default(),
            SamplingSupport::NONE,
            "api.example.com",
        );
        assert!(got.is_empty());
    }
}
