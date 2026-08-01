//! Raw LLM option lowering, ported from opencode's `ConfigProviderOptionsV1`.
//!
//! Users write provider options in friendly camelCase (apiKey, baseURL,
//! reasoningEffort, …) inside two TOML tables per provider
//! (`provider_options` / `request_options`). This module lowers those raw
//! maps into the dialect each vendor actually speaks, on two channels:
//!
//! - `provider`: connection-level options → `{ url, headers, body, settings }`.
//! - `request`: per-request params → a lowered map of request fields.
//!
//! The version lives in the type name (`V1`) so a future dialect revision can
//! coexist instead of silently changing the meaning of existing config files.

use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// JSON object used as both input and output of the lowering. The TOML→JSON
/// conversion happens at the config layer; this module is TOML-agnostic.
pub type JsonMap = Map<String, Value>;

/// Result of lowering the provider channel.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderResult {
    /// Endpoint URL (lowered from `baseURL`) when the dialect supports one.
    pub url: Option<String>,
    /// HTTP headers: user-supplied `headers` plus dialect auth headers.
    pub headers: BTreeMap<String, String>,
    /// Extra request-body fields, passed through untouched.
    pub body: Option<JsonMap>,
    /// Everything else, kept for the client layer to consume later.
    pub settings: JsonMap,
}

/// Wire dialects with a known lowering. `Raw` is the fallback: options pass
/// through untouched so new vendors work before we know their dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    OpenAi,
    Anthropic,
    Azure,
    Google,
    Bedrock,
    OpenAiCompatible,
    Raw,
}

/// Lowers raw options for one provider on the two channels. Obtained via
/// [`ConfigProviderOptionsV1::get`]; cheap to copy around.
#[derive(Debug, Clone, Copy)]
pub struct Lowerer {
    dialect: Dialect,
}

/// Entry point mirroring opencode's `ConfigProviderOptionsV1.get(packageName)`.
pub struct ConfigProviderOptionsV1;

impl ConfigProviderOptionsV1 {
    /// Map a blazer provider id/kind to its lowerer. Aliases cover both the
    /// `ProviderKind` strings (`openai_compat`, `anthropic_compat`) and the
    /// `DIRECT_PROVIDER_PRESETS` ids (openrouter, llamacpp, …). Anything
    /// unrecognized falls back to raw passthrough — never a load error.
    pub fn get(provider: &str) -> Lowerer {
        let normalized = provider.trim().to_lowercase().replace('-', "_");
        let dialect = match normalized.as_str() {
            "openai" | "openai_compat" => Dialect::OpenAi,
            "anthropic" | "anthropic_compat" => Dialect::Anthropic,
            "azure" => Dialect::Azure,
            "google" | "gemini" | "google_vertex" => Dialect::Google,
            "bedrock" | "amazon_bedrock" => Dialect::Bedrock,
            "openai_compatible" | "openrouter" | "groq" | "deepseek" | "xai" | "mistral"
            | "togetherai" | "cerebras" | "deepinfra" | "opencode_go" | "ollama" | "lmstudio"
            | "llamacpp" | "vllm" | "sglang" => Dialect::OpenAiCompatible,
            _ => Dialect::Raw,
        };
        Lowerer { dialect }
    }
}

impl Lowerer {
    /// Lower the provider channel (connection-level options).
    pub fn provider(&self, options: &JsonMap) -> ProviderResult {
        match self.dialect {
            Dialect::OpenAi => known_provider(options, AuthHeader::Bearer, true),
            Dialect::Anthropic => known_provider(options, AuthHeader::XApiKey, false),
            Dialect::Azure => known_provider(options, AuthHeader::ApiKey, true),
            Dialect::Google => known_provider(options, AuthHeader::GoogleApiKey, false),
            // Bedrock has no URL/auth translation: headers and body pass
            // through, everything else (apiKey included) lands in settings.
            Dialect::Bedrock => direct_provider(options, false),
            Dialect::OpenAiCompatible => direct_provider(options, true),
            // Unknown vendor: the whole map becomes the body, untouched
            // (nested camelCase included) — pure passthrough.
            Dialect::Raw => ProviderResult {
                body: Some(options.clone()),
                ..ProviderResult::default()
            },
        }
    }

    /// Lower the request channel (per-request params).
    pub fn request(&self, options: &JsonMap) -> JsonMap {
        match self.dialect {
            Dialect::OpenAi | Dialect::Azure => openai_request(options),
            Dialect::Anthropic => anthropic_request(options),
            Dialect::Google => google_request(options),
            Dialect::Bedrock => {
                let mut out = JsonMap::new();
                out.insert(
                    "additionalModelRequestFields".to_string(),
                    Value::Object(options.clone()),
                );
                out
            }
            Dialect::OpenAiCompatible => {
                let mut out = JsonMap::new();
                for (key, value) in options {
                    if key == "reasoningEffort" {
                        out.insert("reasoning_effort".to_string(), value.clone());
                    } else {
                        out.insert(key.clone(), value.clone());
                    }
                }
                out
            }
            Dialect::Raw => options.clone(),
        }
    }
}

/// How a dialect carries the API key on the wire.
enum AuthHeader {
    /// `Authorization: Bearer <key>` (OpenAI).
    Bearer,
    /// `x-api-key: <key>` (Anthropic).
    XApiKey,
    /// `api-key: <key>` (Azure).
    ApiKey,
    /// `x-goog-api-key: <key>` (Google).
    GoogleApiKey,
}

/// Lowering shared by the fully-known vendors: friendly keys are translated
/// (apiKey → auth header, baseURL → url, organization/project → OpenAI
/// headers), user headers/body are preserved, the rest lands in `settings`.
fn known_provider(options: &JsonMap, auth: AuthHeader, openai_scopes: bool) -> ProviderResult {
    let mut result = ProviderResult::default();

    // User headers first so a derived auth header wins on collision.
    if let Some(headers) = options.get("headers").and_then(Value::as_object) {
        for (name, value) in headers {
            if let Some(value) = value.as_str() {
                result.headers.insert(name.clone(), value.to_string());
            }
        }
    }

    for (key, value) in options {
        match key.as_str() {
            "headers" => {} // already merged above
            "baseURL" | "baseUrl" => {
                result.url = value.as_str().map(str::to_string);
            }
            "body" => {
                result.body = value.as_object().cloned();
            }
            "apiKey" => {
                if let Some(api_key) = value.as_str() {
                    let (name, value) = match auth {
                        AuthHeader::Bearer => ("Authorization", format!("Bearer {api_key}")),
                        AuthHeader::XApiKey => ("x-api-key", api_key.to_string()),
                        AuthHeader::ApiKey => ("api-key", api_key.to_string()),
                        AuthHeader::GoogleApiKey => ("x-goog-api-key", api_key.to_string()),
                    };
                    result.headers.insert(name.to_string(), value);
                }
            }
            "organization" | "project" if openai_scopes => {
                if let Some(scope) = value.as_str() {
                    let name = if key == "organization" {
                        "OpenAI-Organization"
                    } else {
                        "OpenAI-Project"
                    };
                    result.headers.insert(name.to_string(), scope.to_string());
                }
            }
            _ => {
                result.settings.insert(key.clone(), value.clone());
            }
        }
    }
    result
}

/// Lowering for dialects without friendly-key translation: headers and body
/// pass through, `baseURL` becomes the url only where the vendor speaks HTTP
/// directly (openai-compatible), and everything else lands in `settings`.
fn direct_provider(options: &JsonMap, url_from_base: bool) -> ProviderResult {
    let mut result = ProviderResult::default();
    for (key, value) in options {
        match key.as_str() {
            "headers" => {
                if let Some(headers) = value.as_object() {
                    for (name, value) in headers {
                        if let Some(value) = value.as_str() {
                            result.headers.insert(name.clone(), value.to_string());
                        }
                    }
                }
            }
            "body" => {
                result.body = value.as_object().cloned();
            }
            "baseURL" | "baseUrl" if url_from_base => {
                result.url = value.as_str().map(str::to_string);
            }
            _ => {
                result.settings.insert(key.clone(), value.clone());
            }
        }
    }
    result
}

/// OpenAI request channel: recursive snake_case of every key, plus lowering
/// of the friendly reasoning/text keys into their nested wire shapes
/// (`reasoningEffort` → `reasoning.effort`, `textVerbosity` → `text.verbosity`),
/// merged with any pre-existing `reasoning` / `text` objects.
fn openai_request(options: &JsonMap) -> JsonMap {
    let mut out = JsonMap::new();
    // Two passes so the nested merges below always land on top of a
    // user-supplied `reasoning`/`text` object regardless of key order.
    for (key, value) in options {
        match key.as_str() {
            "reasoningEffort" | "reasoningSummary" | "textVerbosity" => {}
            _ => {
                out.insert(to_snake_case(key), snake_value(value));
            }
        }
    }
    for (key, value) in options {
        match key.as_str() {
            "reasoningEffort" => merge_nested(&mut out, "reasoning", "effort", value.clone()),
            "reasoningSummary" => merge_nested(&mut out, "reasoning", "summary", value.clone()),
            "textVerbosity" => merge_nested(&mut out, "text", "verbosity", value.clone()),
            _ => {}
        }
    }
    out
}

/// Anthropic request channel: recursive snake_case (which already turns
/// `metadata.userId` into `metadata.user_id`), plus `effort`/`taskBudget`
/// lowered into `output_config` (`task_budget`), merged with any pre-existing
/// `output_config` object.
fn anthropic_request(options: &JsonMap) -> JsonMap {
    let mut out = JsonMap::new();
    for (key, value) in options {
        match key.as_str() {
            "effort" | "taskBudget" => {}
            _ => {
                out.insert(to_snake_case(key), snake_value(value));
            }
        }
    }
    for (key, value) in options {
        match key.as_str() {
            "effort" => merge_nested(&mut out, "output_config", "effort", value.clone()),
            "taskBudget" => {
                merge_nested(&mut out, "output_config", "task_budget", value.clone())
            }
            _ => {}
        }
    }
    out
}

/// Google request channel: the generation-tuning keys group under
/// `generationConfig` and NOTHING is snake_cased — the Gemini API speaks
/// camelCase end to end.
fn google_request(options: &JsonMap) -> JsonMap {
    const GENERATION_CONFIG_KEYS: [&str; 4] = [
        "thinkingConfig",
        "responseModalities",
        "mediaResolution",
        "imageConfig",
    ];
    let mut out = JsonMap::new();
    for (key, value) in options {
        if !GENERATION_CONFIG_KEYS.contains(&key.as_str()) {
            out.insert(key.clone(), value.clone());
        }
    }
    for key in GENERATION_CONFIG_KEYS {
        if let Some(value) = options.get(key) {
            merge_nested(&mut out, "generationConfig", key, value.clone());
        }
    }
    out
}

/// Insert `sub_key = value` into the object at `map[key]`, creating it when
/// absent. A non-object already sitting at `key` is left untouched — merging
/// into a scalar would silently drop user config.
fn merge_nested(map: &mut JsonMap, key: &str, sub_key: &str, value: Value) {
    let entry = map
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(JsonMap::new()));
    if let Value::Object(object) = entry {
        object.insert(sub_key.to_string(), value);
    }
}

/// Recursive snake_case of object keys (arrays are walked, scalars cloned).
/// Hand-rolled — no regex, no extra dependency.
fn snake_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (to_snake_case(key), snake_value(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(snake_value).collect()),
        other => other.clone(),
    }
}

/// camelCase/PascalCase → snake_case. Only ASCII uppercase transitions insert
/// a `_` ("baseURL" → "base_url", "userId" → "user_id"); anything else
/// (already-snake keys, dashes, digits) passes through unchanged.
fn to_snake_case(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in key.chars() {
        if ch.is_ascii_uppercase() {
            if prev_lower_or_digit {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = false;
        } else {
            out.push(ch);
            prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(value: Value) -> JsonMap {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn unknown_provider_passes_options_through_untouched() {
        let options = map(json!({
            "apiKey": "sk-whatever",
            "baseURL": "https://llm.example.com/v1",
            "customNested": { "innerCamel": true, "list": [{ "deepKey": 1 }] }
        }));
        let lowerer = ConfigProviderOptionsV1::get("some-brand-new-vendor");

        let provider = lowerer.provider(&options);
        assert_eq!(provider.url, None);
        assert!(provider.headers.is_empty());
        assert!(provider.settings.is_empty());
        // The ENTIRE map becomes the body, nested camelCase intact.
        assert_eq!(provider.body, Some(options.clone()));

        // Request channel: byte-for-byte passthrough.
        assert_eq!(lowerer.request(&options), options);
    }

    #[test]
    fn openai_provider_lowers_friendly_keys() {
        let options = map(json!({
            "apiKey": "sk-openai",
            "baseURL": "https://api.openai.com/v1",
            "organization": "org-123",
            "project": "proj-456",
            "headers": { "X-Custom": "yes" },
            "body": { "extraField": 1 },
            "timeout": 30
        }));
        let provider = ConfigProviderOptionsV1::get("openai").provider(&options);

        assert_eq!(provider.url.as_deref(), Some("https://api.openai.com/v1"));
        assert_eq!(
            provider.headers.get("Authorization"),
            Some(&"Bearer sk-openai".to_string())
        );
        assert_eq!(
            provider.headers.get("OpenAI-Organization"),
            Some(&"org-123".to_string())
        );
        assert_eq!(
            provider.headers.get("OpenAI-Project"),
            Some(&"proj-456".to_string())
        );
        assert_eq!(
            provider.headers.get("X-Custom"),
            Some(&"yes".to_string())
        );
        assert_eq!(provider.body, Some(map(json!({ "extraField": 1 }))));
        assert_eq!(provider.settings, map(json!({ "timeout": 30 })));
    }

    #[test]
    fn openai_request_snake_cases_and_lowers_reasoning_keys() {
        let options = map(json!({
            "maxTokens": 1024,
            "reasoning": { "summary": "auto" },
            "reasoningEffort": "high",
            "textVerbosity": "low",
            "nestedObject": { "innerKey": [ { "deepKey": true } ] }
        }));
        let request = ConfigProviderOptionsV1::get("openai").request(&options);

        assert_eq!(
            request,
            map(json!({
                "max_tokens": 1024,
                // Existing reasoning object merged with the lowered effort.
                "reasoning": { "summary": "auto", "effort": "high" },
                "text": { "verbosity": "low" },
                "nested_object": { "inner_key": [ { "deep_key": true } ] }
            }))
        );

        // reasoningSummary lands next to effort.
        let request = ConfigProviderOptionsV1::get("openai").request(&map(json!({
            "reasoningEffort": "low",
            "reasoningSummary": "detailed"
        })));
        assert_eq!(
            request,
            map(json!({ "reasoning": { "effort": "low", "summary": "detailed" } }))
        );
    }

    #[test]
    fn anthropic_provider_uses_x_api_key_and_request_builds_output_config() {
        let provider = ConfigProviderOptionsV1::get("anthropic").provider(&map(json!({
            "apiKey": "sk-ant",
            "baseURL": "https://api.anthropic.com",
            "headers": { "anthropic-beta": "interleaved-thinking-2025-05-14" }
        })));
        assert_eq!(
            provider.headers.get("x-api-key"),
            Some(&"sk-ant".to_string())
        );
        assert_eq!(
            provider.headers.get("anthropic-beta"),
            Some(&"interleaved-thinking-2025-05-14".to_string())
        );
        assert_eq!(provider.url.as_deref(), Some("https://api.anthropic.com"));

        let request = ConfigProviderOptionsV1::get("anthropic").request(&map(json!({
            "maxTokens": 2048,
            "effort": "high",
            "taskBudget": 5000,
            "metadata": { "userId": "user-1" }
        })));
        assert_eq!(
            request,
            map(json!({
                "max_tokens": 2048,
                "output_config": { "effort": "high", "task_budget": 5000 },
                "metadata": { "user_id": "user-1" }
            }))
        );
    }

    #[test]
    fn google_provider_uses_goog_header_and_request_groups_generation_config() {
        let provider = ConfigProviderOptionsV1::get("google").provider(&map(json!({
            "apiKey": "goog-key",
            "baseURL": "https://generativelanguage.googleapis.com"
        })));
        assert_eq!(
            provider.headers.get("x-goog-api-key"),
            Some(&"goog-key".to_string())
        );

        let request = ConfigProviderOptionsV1::get("gemini").request(&map(json!({
            "thinkingConfig": { "thinkingBudget": 1024 },
            "responseModalities": ["TEXT"],
            "mediaResolution": "MEDIA_RESOLUTION_HIGH",
            "imageConfig": { "aspectRatio": "16:9" },
            "temperature": 0.4
        })));
        // Grouped under generationConfig, camelCase preserved everywhere.
        assert_eq!(
            request,
            map(json!({
                "generationConfig": {
                    "thinkingConfig": { "thinkingBudget": 1024 },
                    "responseModalities": ["TEXT"],
                    "mediaResolution": "MEDIA_RESOLUTION_HIGH",
                    "imageConfig": { "aspectRatio": "16:9" }
                },
                "temperature": 0.4
            }))
        );
    }

    #[test]
    fn azure_uses_api_key_header_and_openai_request_dialect() {
        let provider = ConfigProviderOptionsV1::get("azure").provider(&map(json!({
            "apiKey": "azure-key",
            "baseURL": "https://my-resource.openai.azure.com"
        })));
        assert_eq!(
            provider.headers.get("api-key"),
            Some(&"azure-key".to_string())
        );

        let request = ConfigProviderOptionsV1::get("azure").request(&map(json!({
            "reasoningEffort": "medium"
        })));
        assert_eq!(
            request,
            map(json!({ "reasoning": { "effort": "medium" } }))
        );
    }

    #[test]
    fn bedrock_wraps_request_fields_and_keeps_provider_direct() {
        let lowerer = ConfigProviderOptionsV1::get("amazon_bedrock");

        let provider = lowerer.provider(&map(json!({
            "apiKey": "not-translated",
            "headers": { "X-Amz": "1" },
            "region": "us-east-1"
        })));
        // No auth translation, no url: apiKey/region fall into settings.
        assert_eq!(provider.url, None);
        assert_eq!(provider.headers.get("X-Amz"), Some(&"1".to_string()));
        assert_eq!(
            provider.settings,
            map(json!({ "apiKey": "not-translated", "region": "us-east-1" }))
        );

        let options = map(json!({ "maxTokens": 512, "topK": 40 }));
        assert_eq!(
            lowerer.request(&options),
            map(json!({ "additionalModelRequestFields": {
                "maxTokens": 512, "topK": 40
            } }))
        );
    }

    #[test]
    fn openai_compatible_only_lowers_reasoning_effort() {
        let lowerer = ConfigProviderOptionsV1::get("openai_compatible");

        // Provider channel is direct: url from baseURL, apiKey stays in settings.
        let provider = lowerer.provider(&map(json!({
            "apiKey": "or-key",
            "baseURL": "https://openrouter.ai/api/v1",
            "headers": { "HTTP-Referer": "https://blazer.local" }
        })));
        assert_eq!(provider.url.as_deref(), Some("https://openrouter.ai/api/v1"));
        assert_eq!(
            provider.headers.get("HTTP-Referer"),
            Some(&"https://blazer.local".to_string())
        );
        assert_eq!(provider.settings, map(json!({ "apiKey": "or-key" })));

        // Request channel: reasoningEffort → reasoning_effort, rest intact
        // (no snake_casing of anything else).
        let request = lowerer.request(&map(json!({
            "reasoningEffort": "high",
            "topP": 0.9,
            "customParam": { "keepCamel": true }
        })));
        assert_eq!(
            request,
            map(json!({
                "reasoning_effort": "high",
                "topP": 0.9,
                "customParam": { "keepCamel": true }
            }))
        );
    }

    #[test]
    fn blazer_aliases_route_to_the_right_dialect() {
        // Preset ids (DIRECT_PROVIDER_PRESETS) behave as openai-compatible.
        for alias in [
            "openrouter",
            "groq",
            "deepseek",
            "xai",
            "mistral",
            "togetherai",
            "cerebras",
            "deepinfra",
            "opencode-go",
            "ollama",
            "lmstudio",
            "llamacpp",
            "vllm",
            "sglang",
            "openai-compatible",
        ] {
            let request = ConfigProviderOptionsV1::get(alias).request(&map(json!({
                "reasoningEffort": "low",
                "topP": 0.5
            })));
            assert_eq!(
                request,
                map(json!({ "reasoning_effort": "low", "topP": 0.5 })),
                "alias {alias} must use the openai-compatible request dialect"
            );
        }

        // ProviderKind strings map to their full dialects.
        let openai = ConfigProviderOptionsV1::get("openai_compat").request(&map(json!({
            "maxTokens": 8
        })));
        assert_eq!(openai, map(json!({ "max_tokens": 8 })));

        let anthropic =
            ConfigProviderOptionsV1::get("anthropic_compat").provider(&map(json!({
                "apiKey": "k"
            })));
        assert_eq!(
            anthropic.headers.get("x-api-key"),
            Some(&"k".to_string())
        );
    }

    #[test]
    fn to_snake_case_handles_the_edge_shapes() {
        assert_eq!(to_snake_case("temperature"), "temperature");
        assert_eq!(to_snake_case("maxTokens"), "max_tokens");
        assert_eq!(to_snake_case("baseURL"), "base_url");
        assert_eq!(to_snake_case("userId"), "user_id");
        assert_eq!(to_snake_case("already_snake"), "already_snake");
    }
}
