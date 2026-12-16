//! Model variants: a model with a name of its own that points at a real model
//! and adds fields to the request body (`modelVariants`).
//!
//! Why: a llama-server can load extra weights beside its model — a LoRA — and
//! keeps them switched off until a request asks for them (`lora` in the body).
//! Without this block the only way to try two weights was two provider entries
//! with two endpoints, which is not what one `llama-server -m … --lora …` is.
//!
//! ```json
//! "modelVariants": {
//!   "qwen4-35b-a3b+lora": {
//!     "model": "qwen4-35b-a3b",
//!     "label": "Qwen4 + LoRA Blazer",
//!     "body": { "lora": [{ "id": 0, "scale": 1.0 }] }
//!   },
//!   "qwen4-35b-a3b+oido": {
//!     "model": "qwen4-35b-a3b",
//!     "label": "Qwen4 + ear",
//!     "prompt": "You receive audio attachments. Transcribe what you hear."
//!   }
//! }
//! ```
//!
//! A variant may also carry `prompt`: one piece of system text, appended to
//! the end of the request's system prompt in every wire format. That is the
//! second case — a model that already hears picked under a name of its own,
//! whose only difference is the sentence that says so. See [`prompt_for`].
//!
//! Three rules live here and nowhere else:
//!
//!   1. [`validate`]: a variant points at a model of its own provider, and its
//!      `body` never names a key Blazer writes itself. A file that breaks
//!      either is an error at load, with the key in the message.
//!   2. [`base_model`]: everything per-model — sampling, context, reasoning,
//!      price — is answered by the model the variant points at.
//!   3. [`binding`] / [`VariantBinding`]: what the request path carries — the
//!      variant's own name and the fields its body adds.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::sampling::ModelSampling;

/// One `modelVariants` entry.
///
/// `model` is the id the request sends; `label` is what the pickers show;
/// `body` is merged into the request body of that model only; `prompt` is
/// appended to the end of the request's system prompt (see [`prompt_for`]).
/// The one per-model thing a variant may answer differently from the model it
/// points at besides its label is its sampling — the numbers that make a
/// weight worth comparing are not the numbers of the weight it was trained
/// from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelVariant {
    /// The real model of this provider: the id that reaches the endpoint.
    pub model: String,
    /// What the selectors call it. Absent means the variant's own id, so a
    /// block that only adds a body needs no second name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Fields this model's requests carry on top of the ones Blazer builds.
    /// Sent verbatim, except for the keys Blazer manages (see [`validate`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    /// System text this variant adds, verbatim, at the END of the request's
    /// system prompt — behind a blank line, or alone when the request carries
    /// none. Applied per request at build time (see [`prompt_for`]): never in
    /// the stored history, never twice. Absent or blank means the request is
    /// exactly as it was without the variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Sampling this variant overrides, knob by knob, over the model's own
    /// block. Empty means "the model's numbers, unchanged".
    #[serde(
        default,
        alias = "model_sampling",
        skip_serializing_if = "ModelSampling::is_empty"
    )]
    pub model_sampling: ModelSampling,
}

/// What the request path needs from a variant that has been picked: the name
/// it was picked by (it keys the llama-server slot, because a different weight
/// is a different KV state), the fields its body adds, and its system text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VariantBinding {
    pub id: String,
    pub body: Option<serde_json::Value>,
    pub prompt: Option<String>,
}

impl VariantBinding {
    pub fn new(id: impl Into<String>, body: Option<serde_json::Value>) -> Self {
        Self {
            id: id.into(),
            body,
            prompt: None,
        }
    }

    /// The binding of a variant picked by `id`, with its body and its text.
    pub fn with_prompt(
        id: impl Into<String>,
        body: Option<serde_json::Value>,
        prompt: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            body,
            prompt,
        }
    }
}

/// The system prompt a request goes out with, when `model` is a variant that
/// carries text: the prompt the request already has, with the variant's text
/// appended at the end, behind a blank line. `None` when nothing changes —
/// the model is no variant, the variant has no text (or only whitespace), so
/// the caller sends exactly what it sent before this field existed, byte for
/// byte, which is what keeps the shared prompt prefix cacheable.
///
/// One function for the three wire formats, so Chat Completions, Anthropic
/// and Responses cannot drift apart on it. Applied while the request is being
/// built, never to the stored history: switching models mid-conversation adds
/// or removes the text on the next request, once, and the same text always
/// lands in the same place.
pub fn prompt_for(
    variants: &BTreeMap<String, ModelVariant>,
    model: &str,
    system: &str,
) -> Option<String> {
    let text = variants
        .get(model)?
        .prompt
        .as_deref()
        .filter(|text| !text.trim().is_empty())?;
    if system.is_empty() {
        Some(text.to_string())
    } else {
        Some(format!("{system}\n\n{text}"))
    }
}

/// The same question, answered from a binding — the request path carries the
/// picked variant, not the provider's whole block, so the clients ask here.
pub fn prompt_for_binding(binding: Option<&VariantBinding>, system: &str) -> Option<String> {
    let text = binding?
        .prompt
        .as_deref()
        .filter(|text| !text.trim().is_empty())?;
    if system.is_empty() {
        Some(text.to_string())
    } else {
        Some(format!("{system}\n\n{text}"))
    }
}

/// The model whose per-model data answers for `model`: the variant's target,
/// or the id itself. This is the ONE indirection inheritance is built on.
pub fn base_model<'a>(variants: &'a BTreeMap<String, ModelVariant>, model: &'a str) -> &'a str {
    variants
        .get(model)
        .map(|variant| variant.model.as_str())
        .unwrap_or(model)
}

/// Whether `model` is a variant of this provider.
pub fn is_variant(variants: &BTreeMap<String, ModelVariant>, model: &str) -> bool {
    variants.contains_key(model)
}

/// Every model id the provider offers: the ones it lists, then the variants it
/// declares, in that order and without repeats. A variant already written into
/// `models` by hand keeps its place there.
pub fn models_with_variants(
    models: &[String],
    variants: &BTreeMap<String, ModelVariant>,
) -> Vec<String> {
    let mut out: Vec<String> = models.to_vec();
    for id in variants.keys() {
        if !out.iter().any(|listed| listed == id) {
            out.push(id.clone());
        }
    }
    out
}

/// The label the selectors show for `model`, when somebody wrote one: the
/// variant's own `label`, else nothing and the id speaks for itself.
pub fn label_for<'a>(variants: &'a BTreeMap<String, ModelVariant>, model: &str) -> Option<&'a str> {
    variants
        .get(model)
        .and_then(|variant| variant.label.as_deref())
        .map(str::trim)
        .filter(|label| !label.is_empty())
}

/// The sampling block a variant overrides, when it overrides anything.
pub fn sampling_for<'a>(
    variants: &'a BTreeMap<String, ModelVariant>,
    model: &str,
) -> Option<&'a ModelSampling> {
    variants
        .get(model)
        .map(|variant| &variant.model_sampling)
        .filter(|block| !block.is_empty())
}

/// The binding a request runs with, when `model` is a variant.
pub fn binding(variants: &BTreeMap<String, ModelVariant>, model: &str) -> Option<VariantBinding> {
    variants.get(model).map(|variant| {
        VariantBinding::with_prompt(model, variant.body.clone(), variant.prompt.clone())
    })
}

/// Why one variant is not usable, if it is not.
///
/// The rules are the ones a person cannot see from the block alone:
///
/// * it points at a model of its own provider, not at another variant and not
///   at itself;
/// * its `body` is a JSON object, and no key of it is one Blazer writes
///   itself — `model` included, because that is what the point is: write the
///   real id in `model`, never in the body. A managed key in a hand-written
///   block was going to be dropped in silence, and silence is the wrong answer
///   to a file that says something Blazer will not do.
pub fn validate(
    provider_id: &str,
    models: &[String],
    variants: &BTreeMap<String, ModelVariant>,
) -> Result<(), String> {
    for (id, variant) in variants {
        check(provider_id, models, variants, id, variant)?;
    }
    Ok(())
}

/// The same rules, one entry at a time: `variants` is the whole block, so a
/// variant pointing at another one can be told apart from one pointing at a
/// real model.
fn check(
    provider_id: &str,
    models: &[String],
    variants: &BTreeMap<String, ModelVariant>,
    id: &str,
    variant: &ModelVariant,
) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() {
        return Err(format!(
            "provider '{provider_id}': a modelVariants entry has an empty name"
        ));
    }
    let target = variant.model.trim();
    if target.is_empty() {
        return Err(format!(
            "provider '{provider_id}': variant '{id}' declares no 'model' to point at"
        ));
    }
    if target == id {
        return Err(format!(
            "provider '{provider_id}': variant '{id}' points at itself; 'model' names the \
             real model it borrows"
        ));
    }
    if variants.keys().any(|other| other.trim() == target) {
        return Err(format!(
            "provider '{provider_id}': variant '{id}' points at '{target}', which is another \
             variant; a variant names a real model"
        ));
    }
    if !models.is_empty() && !models.iter().any(|listed| listed.trim() == target) {
        return Err(format!(
            "provider '{provider_id}': variant '{id}' points at '{target}', which this \
             provider does not list; add it to 'models' or fix the name"
        ));
    }
    if let Some(body) = &variant.body {
        let Some(map) = body.as_object() else {
            return Err(format!(
                "provider '{provider_id}': variant '{id}' has a 'body' that is not a JSON \
                 object"
            ));
        };
        if let Some(key) = map.keys().find(|key| !is_allowed_body_key(key)) {
            return Err(format!(
                "provider '{provider_id}': variant '{id}' body key '{key}' is managed by \
                 Blazer and cannot be set per model"
            ));
        }
    }
    Ok(())
}

/// Drop the variants a file cannot use, saying why, and keep the rest.
///
/// The strict readers ([`crate::providers_store::load_strict_at`], the server's
/// own configuration) refuse the file instead: a block nobody can honour is an
/// error to fix, not something to ignore. This is for the readers that have to
/// keep going — a TUI dialling an endpoint, a picker listing models — where one
/// wrong block must not cost the provider, its models or its other blocks.
pub fn drop_invalid(provider_id: &str, entry: &mut crate::llm::DirectProviderCatalogEntry) {
    if entry.model_variants.is_empty() {
        return;
    }
    let models = entry.models.clone();
    let declared = std::mem::take(&mut entry.model_variants);
    let mut kept = BTreeMap::new();
    for (id, variant) in &declared {
        match check(provider_id, &models, &declared, id, variant) {
            Ok(()) => {
                kept.insert(id.clone(), variant.clone());
            }
            Err(error) => tracing::error!("{error}; this variant is ignored"),
        }
    }
    entry.model_variants = kept;
}

/// May a variant's `body` name this key?
///
/// No when Blazer writes it itself (the passthrough's managed list, plus
/// `model`, which is the id the variant already redirects). Everything else is
/// the person's to send: whether the endpoint understands it is the endpoint's
/// business, not something to guess at here.
pub fn is_allowed_body_key(key: &str) -> bool {
    key != "model" && !crate::llm::is_managed_body_key(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variants(json: &str) -> BTreeMap<String, ModelVariant> {
        serde_json::from_str(json).expect("the block parses")
    }

    fn models(list: &[&str]) -> Vec<String> {
        list.iter().map(|model| model.to_string()).collect()
    }

    fn lora() -> BTreeMap<String, ModelVariant> {
        variants(
            r#"{"qwen4-35b-a3b+lora": {
                 "model": "qwen4-35b-a3b",
                 "label": "Qwen4 + LoRA Blazer",
                 "body": { "lora": [{ "id": 0, "scale": 1.0 }] }
               }}"#,
        )
    }

    // ── the block's shape ───────────────────────────────────────────────────

    #[test]
    fn the_block_is_a_target_a_label_and_a_body() {
        let block = lora();
        let variant = block.get("qwen4-35b-a3b+lora").expect("the variant");
        assert_eq!(variant.model, "qwen4-35b-a3b");
        assert_eq!(variant.label.as_deref(), Some("Qwen4 + LoRA Blazer"));
        assert_eq!(variant.body.as_ref().unwrap()["lora"][0]["scale"], 1.0);
        assert!(variant.model_sampling.is_empty());
    }

    /// A variant may also carry a line of system text — the case a model that
    /// hears is picked under another name: nothing about the weights changes,
    /// only the sentence that tells it it hears. The block reads it in both
    /// spellings and round-trips it, like every other key.
    #[test]
    fn the_block_carries_an_optional_system_text() {
        let block = variants(
            r#"{"con-oido": {"model": "m", "prompt": "You receive audio. Transcribe it and answer. "}}"#,
        );
        let variant = block.get("con-oido").expect("the variant");
        assert_eq!(
            variant.prompt.as_deref(),
            Some("You receive audio. Transcribe it and answer. ")
        );
        let snake = variants(
            r#"{"con-oido": {"model": "m", "prompt": "You receive audio. Transcribe it and answer. "}}"#,
        );
        assert_eq!(block, snake);

        let text = r#"{"con-oido":{"model":"m","prompt":"You receive audio. Transcribe it and answer. "}}"#;
        let block = variants(text);
        let again = serde_json::to_string(&block).expect("serializes");
        assert_eq!(variants(&again), block, "{again}");

        // Absent on an ordinary variant: no text, and nothing to serialize.
        assert_eq!(lora()["qwen4-35b-a3b+lora"].prompt, None);
    }

    /// A block that only adds system text, with no body, is still a variant.
    #[test]
    fn a_text_only_variant_is_a_variant() {
        let block = variants(r#"{"con-oido": {"model": "m", "prompt": "You hear audio."}}"#);
        assert!(validate("local", &models(&["m"]), &block).is_ok());
        assert!(is_variant(&block, "con-oido"));
        assert_eq!(base_model(&block, "con-oido"), "m");
        let picked = binding(&block, "con-oido").expect("a binding");
        assert_eq!(picked.id, "con-oido");
        assert_eq!(picked.body, None);
    }

    /// The one place the variant's text meets the request's system prompt:
    /// appended at the end, behind a blank line, and only here — additive and
    /// idempotent in the sense the wire needs: no variant, no text, or a blank
    /// text leaves the system prompt exactly as it was.
    #[test]
    fn the_text_is_appended_once_to_the_end_of_the_system_prompt() {
        let block = variants(
            r#"{"con-oido": {"model": "m", "prompt": "You receive audio."},
                "vacio": {"model": "m", "prompt": "   "}}"#,
        );

        let with_text = prompt_for(&block, "con-oido", "You are helpful.").expect("text");
        assert_eq!(with_text, "You are helpful.\n\nYou receive audio.");

        // No system prompt yet: the text alone becomes it.
        assert_eq!(
            prompt_for(&block, "con-oido", "").as_deref(),
            Some("You receive audio.")
        );
        // A blank variant text, an ordinary model and an unknown id all leave
        // the prompt untouched.
        assert_eq!(prompt_for(&block, "vacio", "You are helpful."), None);
        assert_eq!(prompt_for(&block, "m", "You are helpful."), None);
        assert_eq!(prompt_for(&block, "nadie", "You are helpful."), None);
        assert_eq!(prompt_for(&block, "m", ""), None);
    }

    /// `providers.json` is camelCase and the TOML is snake_case; the block reads
    /// both spellings, like every other per-model key.
    #[test]
    fn the_sampling_override_is_read_in_both_spellings() {
        let camel = variants(
            r#"{"v": {"model": "m", "modelSampling": {"thinking": {"temperature": 1.1}}}}"#,
        );
        let snake = variants(
            r#"{"v": {"model": "m", "model_sampling": {"thinking": {"temperature": 1.1}}}}"#,
        );
        assert_eq!(camel, snake);
        assert_eq!(
            camel["v"].model_sampling.for_mode(true).temperature,
            Some(1.1)
        );
    }

    /// A block written by hand and read back by the server, the web or the TUI
    /// must survive the round trip: the file is edited both ways.
    #[test]
    fn the_block_survives_a_round_trip() {
        let text = r#"{"qwen4-35b-a3b+lora":{"model":"qwen4-35b-a3b","label":"Qwen4 + LoRA","body":{"lora":[{"id":0,"scale":1.0}]},"modelSampling":{"plain":{"temperature":0.6}}}}"#;
        let block = variants(text);
        let again = serde_json::to_string(&block).expect("serializes");
        assert_eq!(variants(&again), block, "{again}");
    }

    // ── inheritance ─────────────────────────────────────────────────────────

    #[test]
    fn the_real_model_answers_every_per_model_question() {
        let block = lora();
        assert_eq!(base_model(&block, "qwen4-35b-a3b+lora"), "qwen4-35b-a3b");
        assert_eq!(base_model(&block, "qwen4-35b-a3b"), "qwen4-35b-a3b");
        assert_eq!(base_model(&block, "another"), "another");
        assert!(is_variant(&block, "qwen4-35b-a3b+lora"));
        assert!(!is_variant(&block, "qwen4-35b-a3b"));
    }

    #[test]
    fn the_variant_shows_up_in_the_list_and_carries_its_label() {
        let listed = models_with_variants(&models(&["qwen4-35b-a3b"]), &lora());
        assert_eq!(listed, models(&["qwen4-35b-a3b", "qwen4-35b-a3b+lora"]));
        assert_eq!(
            label_for(&lora(), "qwen4-35b-a3b+lora"),
            Some("Qwen4 + LoRA Blazer")
        );
        assert_eq!(label_for(&lora(), "qwen4-35b-a3b"), None);

        // A variant someone wrote into `models` by hand keeps that place.
        let both = models_with_variants(&models(&["qwen4-35b-a3b", "qwen4-35b-a3b+lora"]), &lora());
        assert_eq!(both, models(&["qwen4-35b-a3b", "qwen4-35b-a3b+lora"]));
    }

    #[test]
    fn a_variant_with_nothing_to_say_about_sampling_inherits_all_of_it() {
        assert_eq!(sampling_for(&lora(), "qwen4-35b-a3b+lora"), None);
        let with =
            variants(r#"{"v": {"model": "m", "modelSampling": {"plain": {"temperature": 0.6}}}}"#);
        assert_eq!(
            sampling_for(&with, "v").map(|block| block.for_mode(false).temperature),
            Some(Some(0.6))
        );
    }

    #[test]
    fn the_binding_carries_the_name_it_was_picked_by_and_its_body() {
        let picked = binding(&lora(), "qwen4-35b-a3b+lora").expect("a binding");
        assert_eq!(picked.id, "qwen4-35b-a3b+lora");
        assert_eq!(picked.body.unwrap()["lora"][0]["id"], 0);
        assert!(binding(&lora(), "qwen4-35b-a3b").is_none());
    }

    // ── what a file may not say ─────────────────────────────────────────────

    #[test]
    fn a_body_that_names_a_managed_key_is_an_error_that_names_it() {
        for (key, block) in [
            (
                "model",
                r#"{"v": {"model": "m", "body": {"model": "other"}}}"#,
            ),
            (
                "temperature",
                r#"{"v": {"model": "m", "body": {"temperature": 0.9}}}"#,
            ),
            (
                "reasoning_effort",
                r#"{"v": {"model": "m", "body": {"reasoning_effort": "high"}}}"#,
            ),
        ] {
            let error = validate("local", &models(&["m"]), &variants(block)).unwrap_err();
            assert!(error.contains(&format!("'{key}'")), "{key}: {error}");
            assert!(error.contains("managed"), "{key}: {error}");
        }
    }

    #[test]
    fn anything_else_in_the_body_is_the_authors_business() {
        // Not a managed key and not one Blazer writes: sent as written, whether
        // or not the endpoint understands it.
        let block = variants(
            r#"{"v": {"model": "m", "body": {"lora": [{"id": 0, "scale": 1.0}],
                                              "chat_template_kwargs": {"x": 1}}}}"#,
        );
        // `chat_template_kwargs` IS managed (Blazer reads it per request), so it
        // is refused; `lora` travels untouched.
        assert!(validate("local", &models(&["m"]), &block).is_err());
        let ok = variants(r#"{"v": {"model": "m", "body": {"lora": [{"id": 0}]}}}"#);
        assert!(validate("local", &models(&["m"]), &ok).is_ok());
    }

    #[test]
    fn a_variant_must_point_at_a_model_the_provider_lists() {
        assert!(validate("local", &models(&["qwen4-35b-a3b"]), &lora()).is_ok());
        let error = validate("local", &models(&["another-model"]), &lora()).unwrap_err();
        assert!(error.contains("qwen4-35b-a3b"), "{error}");

        // A provider that lists nothing declares nothing to check against.
        assert!(validate("local", &[], &lora()).is_ok());
    }

    #[test]
    fn a_variant_cannot_point_at_itself_or_at_another_variant() {
        let itself = variants(r#"{"v": {"model": "v"}}"#);
        assert!(validate("local", &[], &itself)
            .unwrap_err()
            .contains("itself"));

        let chain = variants(r#"{"a": {"model": "m"}, "b": {"model": "a"}}"#);
        let error = validate("local", &models(&["m"]), &chain).unwrap_err();
        assert!(error.contains("another variant"), "{error}");

        let empty = variants(r#"{"v": {"model": ""}}"#);
        assert!(validate("local", &[], &empty)
            .unwrap_err()
            .contains("no 'model'"));
    }

    #[test]
    fn a_body_that_is_not_an_object_is_an_error_not_a_surprise_later() {
        let block = variants(r#"{"v": {"model": "m", "body": [1, 2]}}"#);
        let error = validate("local", &models(&["m"]), &block).unwrap_err();
        assert!(error.contains("JSON object"), "{error}");
    }
}
