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
    env: Vec<String>,
    #[serde(default)]
    models: BTreeMap<String, MdModel>,
}

#[derive(Debug, Deserialize)]
struct MdModel {
    #[serde(default)]
    modalities: MdModalities,
    #[serde(default)]
    limit: MdLimit,
}

#[derive(Debug, Default, Deserialize)]
struct MdModalities {
    #[serde(default)]
    input: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MdLimit {
    #[serde(default)]
    context: Option<u32>,
}

/// Parse a models.dev `api.json` string into catalog entries (one per provider).
pub fn map_models_dev(api_json: &str) -> Result<Vec<DirectProviderCatalogEntry>> {
    let providers: BTreeMap<String, MdProvider> =
        serde_json::from_str(api_json).map_err(|e| anyhow!("bad models.dev json: {}", e))?;

    let mut out = Vec::new();
    for (key, p) in providers {
        let id = p.id.clone().unwrap_or(key);
        let base_url = match p.api {
            Some(api) if !api.trim().is_empty() => api,
            _ => continue, // no OpenAI-compatible base URL → skip
        };

        let mut models: Vec<String> = Vec::new();
        let mut model_context_sizes = BTreeMap::new();
        let mut model_vision_support = BTreeMap::new();
        for (mid, m) in &p.models {
            models.push(mid.clone());
            if let Some(ctx) = m.limit.context {
                model_context_sizes.insert(mid.clone(), ctx);
            }
            let vision = m.modalities.input.iter().any(|i| i == "image");
            model_vision_support.insert(mid.clone(), vision);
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
            api_key_env: p.env.first().cloned(),
            api_key: None,
            provider: Some("openai_compat".to_string()),
            source: Some("models.dev".to_string()),
            context_size,
            model_context_sizes,
            temperature: None,
            max_tokens: None,
            top_p: None,
            stop_sequences: Vec::new(),
            reasoning_effort: None,
            vision_supported: None,
            model_vision_support,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> &'static str {
        include_str!("../tests/fixtures/models_dev_sample.json")
    }

    #[test]
    fn maps_provider_and_models() {
        let entries = map_models_dev(sample()).expect("parse");
        let anthropic = entries.iter().find(|e| e.id == "anthropic").expect("anthropic present");

        assert_eq!(anthropic.base_url, "https://api.anthropic.com/v1");
        assert_eq!(anthropic.api_key_env.as_deref(), Some("ANTHROPIC_API_KEY"));
        assert_eq!(anthropic.source.as_deref(), Some("models.dev"));

        // both models present
        assert!(anthropic.models.contains(&"claude-sonnet-4".to_string()));
        assert!(anthropic.models.contains(&"claude-haiku-4".to_string()));

        // context windows captured per model
        assert_eq!(anthropic.model_context_sizes.get("claude-sonnet-4"), Some(&200_000));

        // vision: sonnet yes (image input), haiku no
        assert_eq!(anthropic.model_vision_support.get("claude-sonnet-4"), Some(&true));
        assert_eq!(anthropic.model_vision_support.get("claude-haiku-4"), Some(&false));
    }
}
