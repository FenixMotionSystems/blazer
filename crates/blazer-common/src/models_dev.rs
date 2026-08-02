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
    let known: &[(&str, &str, &str)] = &[
        (
            "@ai-sdk/anthropic",
            "https://api.anthropic.com/v1",
            "anthropic",
        ),
        ("@ai-sdk/openai", "https://api.openai.com/v1", "openai"),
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
        let mut model_vision_support = BTreeMap::new();
        let mut model_reasoning_support = BTreeMap::new();
        let mut model_tool_call = BTreeMap::new();
        let mut model_names = BTreeMap::new();
        for (mid, m) in &p.models {
            models.push(mid.clone());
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
            model_reasoning_support.insert(mid.clone(), m.reasoning);
            model_tool_call.insert(mid.clone(), m.tool_call);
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
            removed_models: Vec::new(),
            api_key_env: p.env.first().cloned(),
            api_key: None,
            provider: Some(provider_kind),
            source: Some("cloud".to_string()),
            context_size,
            model_names,
            model_context_sizes,
            model_output_tokens,
            temperature: None,
            max_tokens: None,
            top_p: None,
            stop_sequences: Vec::new(),
            model_reasoning_efforts: BTreeMap::new(),
            vision_supported: None,
            model_vision_support,
            model_reasoning_support,
            model_tool_modes: BTreeMap::new(),
            model_tool_call,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

use crate::llm::parse_provider_catalog_bytes;

/// The models.dev snapshot baked into the binary at build time (generated by
/// `examples/gen_models_catalog.rs`, refreshed by CI). Always available offline.
pub fn baked_snapshot() -> Vec<DirectProviderCatalogEntry> {
    const SNAPSHOT: &str = include_str!("../data/models_dev_catalog.json");
    let mut entries = parse_provider_catalog_bytes(SNAPSHOT);
    apply_baked_tool_mode_overrides(&mut entries);
    entries
}

/// Per-model tool-mode overrides applied on top of any models.dev data (baked
/// snapshot or refreshed cache): model ids smoke-tested against the native
/// tool-calling API. Everything else stays on the text protocol. `or_insert`
/// keeps any mode the user already set for that model.
fn apply_baked_tool_mode_overrides(entries: &mut [DirectProviderCatalogEntry]) {
    for entry in entries.iter_mut() {
        if entry.id == "kimi-for-coding" {
            entry
                .model_tool_modes
                .entry("k3".to_string())
                .or_insert(crate::llm::ToolMode::Native);
        }
    }
}

use std::path::PathBuf;

/// Default refresh interval: 24h.
pub const REFRESH_TTL_SECS: u64 = 24 * 60 * 60;
const MODELS_DEV_URL: &str = "https://models.dev/api.json";

fn cache_path() -> Option<PathBuf> {
    crate::llm::home_dir().map(|h| h.join(".blazer").join("models.json"))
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

/// The refreshed cache contents (entries + the unix timestamp we wrote it).
#[derive(serde::Serialize, serde::Deserialize)]
struct CacheFile {
    fetched_at: u64,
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
    let mut entries = serde_json::from_str::<CacheFile>(&text)
        .map(|c| c.providers)
        .unwrap_or_default();
    apply_baked_tool_mode_overrides(&mut entries);
    entries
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
    cached_entries()
        .into_iter()
        .chain(baked_snapshot())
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

/// Fetch models.dev, map it, and write the shared cache. Best-effort; returns the
/// number of providers written. Safe to call from any surface — the shared file +
/// TTL gate (`refresh_cache_if_stale`) keeps it to one fetch across TUI/FenixPad/server.
pub async fn refresh_cache() -> Result<usize> {
    // models.dev returns 403 to requests without a browser-like User-Agent (seen
    // from the aura server's datacenter IP). Without this header the fetch fails,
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
            providers,
        };
        std::fs::write(&path, serde_json::to_vec_pretty(&file)?)?;
    }
    Ok(count)
}

/// Refresh only if the cache is missing or older than `REFRESH_TTL_SECS`.
pub async fn refresh_cache_if_stale() -> Result<()> {
    if cache_is_stale(cached_fetched_at(), now_secs(), REFRESH_TTL_SECS) {
        let _ = refresh_cache().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let entry = baked_snapshot()
            .into_iter()
            .find(|e| e.id == "kimi-for-coding")
            .expect("baked snapshot should contain the kimi-for-coding entry");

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
            .find(|e| e.id == "kimi-for-coding")
            .expect("baked snapshot should contain the kimi-for-coding entry");
        assert_eq!(kfc.model_context_sizes.get("k3"), Some(&1_048_576));
        assert_eq!(kfc.model_context_sizes.get("kimi-for-coding"), Some(&262_144));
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
        // the rest of the catalog stays on the text protocol.
        let entries = baked_snapshot();
        let kfc = entries
            .iter()
            .find(|e| e.id == "kimi-for-coding")
            .expect("baked snapshot should contain the kimi-for-coding entry");
        assert_eq!(
            kfc.model_tool_modes.get("k3"),
            Some(&crate::llm::ToolMode::Native)
        );
        assert!(!kfc.model_tool_modes.contains_key("k2p5"));
        assert!(entries
            .iter()
            .filter(|e| e.id != "kimi-for-coding")
            .all(|e| e.model_tool_modes.is_empty()));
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
}
