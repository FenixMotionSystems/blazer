//! Probing a provider: what it says it charges, who serves a model, and how
//! fast a call really is (spec: `design-notes/diseno/2026-10-03-libro-de-gastos-v1.md`
//! and `2026-10-03-enrutado-autonomo-de-endpoints.md`).
//!
//! Specialised inference providers appear faster than anyone can list them, so
//! nothing here knows a provider by name. It reads what the provider or its
//! aggregator publishes, and measures the rest:
//!
//! * **OpenRouter** publishes, without a key, every endpoint of a model with its
//!   prices, uptime, quantisation and (with a key) throughput and latency.
//! * **LiteLLM** proxies (PrimaLabs) publish a price table at `/v1/model/info`.
//! * Any OpenAI-compatible endpoint can be **measured**: first byte, speed and,
//!   where the provider reports it, the cost of the call.
//!
//! Unknown is never zero: a missing figure is `None`.

use crate::cost::ModelCost;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// One place a model can be served from (an OpenRouter upstream).
#[derive(Clone, Debug, PartialEq)]
pub struct EndpointInfo {
    pub provider: String,
    /// USD per million tokens.
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub quantization: Option<String>,
    pub context_length: Option<u64>,
    /// Share of recent time the endpoint was up, 0–100.
    pub uptime: Option<f64>,
    /// Tokens per second, when the aggregator reports it.
    pub throughput: Option<f64>,
    /// Milliseconds to first token, when reported.
    pub latency_ms: Option<f64>,
}

impl EndpointInfo {
    /// Input plus output per million: the same yardstick the recap uses to pick
    /// "the cheapest model".
    pub fn price(&self) -> Option<f64> {
        Some(self.input? + self.output?)
    }
}

fn per_million(value: Option<&Value>) -> Option<f64> {
    let per_token = match value? {
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    // A negative price is OpenRouter's "dynamic"/"varies" marker, not a price.
    (per_token >= 0.0).then_some(per_token * 1_000_000.0)
}

/// A figure that is either a plain number or percentile cutoffs (`{"p50": …}`).
fn plain_or_median(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::Object(map) => map.get("p50").and_then(Value::as_f64),
        _ => None,
    }
}

/// Parse `GET /api/v1/models/{author}/{slug}/endpoints`.
pub fn parse_openrouter_endpoints(body: &Value) -> Vec<EndpointInfo> {
    let data = body.get("data").unwrap_or(body);
    data.get("endpoints")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|e| {
                    let provider = e
                        .get("provider_name")
                        .or_else(|| e.get("name"))
                        .and_then(Value::as_str)?
                        .to_string();
                    let pricing = e.get("pricing");
                    Some(EndpointInfo {
                        provider,
                        input: per_million(pricing.and_then(|p| p.get("prompt"))),
                        output: per_million(pricing.and_then(|p| p.get("completion"))),
                        cache_read: per_million(pricing.and_then(|p| p.get("input_cache_read"))),
                        quantization: e
                            .get("quantization")
                            .and_then(Value::as_str)
                            .filter(|q| !q.is_empty() && *q != "unknown")
                            .map(str::to_string),
                        context_length: e.get("context_length").and_then(Value::as_u64),
                        uptime: e
                            .get("uptime_last_30m")
                            .or_else(|| e.get("uptime_last_1d"))
                            .and_then(Value::as_f64),
                        throughput: plain_or_median(e.get("throughput_last_30m")),
                        latency_ms: plain_or_median(e.get("latency_last_30m")),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What to optimise when choosing among endpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Cheapest,
    Fastest,
}

/// Sort best first. An endpoint with no figure for the criterion goes last,
/// never first: "unknown" must not win by looking like zero.
pub fn rank(endpoints: &mut [EndpointInfo], policy: Policy) {
    // One key per endpoint where LOWER is better, so "unknown" can be sorted
    // last in a single place whichever way the criterion points.
    let key = |e: &EndpointInfo| match policy {
        Policy::Cheapest => e.price(),
        Policy::Fastest => e.throughput.map(|t| -t),
    };
    endpoints.sort_by(|a, b| match (key(a), key(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
}

/// What a LiteLLM `GET /v1/model/info` says about one model, beyond its price.
/// Every field is `None` when the provider did not publish it: absent is not
/// false, and a provider that publishes only some of these is the normal case.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PublishedModel {
    pub cost: Option<ModelCost>,
    /// `max_input_tokens`: the window this provider actually accepts.
    pub context_size: Option<u32>,
    /// `max_output_tokens`, else `max_tokens`.
    pub output_tokens: Option<u32>,
    pub vision: Option<bool>,
    pub tool_call: Option<bool>,
    pub reasoning: Option<bool>,
    pub prompt_caching: Option<bool>,
    pub audio_input: Option<bool>,
}

fn token_count(value: Option<&Value>) -> Option<u32> {
    let n = value?.as_f64()?;
    (n >= 1.0 && n <= f64::from(u32::MAX)).then_some(n as u32)
}

fn flag(info: &Value, key: &str) -> Option<bool> {
    info.get(key).and_then(Value::as_bool)
}

/// Parse a LiteLLM `GET /v1/model/info` into everything it publishes per model.
pub fn parse_litellm_model_details(body: &Value) -> BTreeMap<String, PublishedModel> {
    let mut out = BTreeMap::new();
    let Some(list) = body.get("data").and_then(Value::as_array) else {
        return out;
    };
    for item in list {
        let Some(name) = item.get("model_name").and_then(Value::as_str) else {
            continue;
        };
        let info = item.get("model_info").unwrap_or(item);
        let cost = match (
            per_million(info.get("input_cost_per_token")),
            per_million(info.get("output_cost_per_token")),
        ) {
            (Some(input), Some(output)) => Some(ModelCost {
                input,
                output,
                cache_read: per_million(info.get("cache_read_input_token_cost")),
                cache_write: per_million(info.get("cache_creation_input_token_cost")),
            }),
            _ => None,
        };
        out.insert(
            name.to_string(),
            PublishedModel {
                cost,
                context_size: token_count(info.get("max_input_tokens")),
                output_tokens: token_count(info.get("max_output_tokens"))
                    .or_else(|| token_count(info.get("max_tokens"))),
                vision: flag(info, "supports_vision"),
                tool_call: flag(info, "supports_function_calling"),
                reasoning: flag(info, "supports_reasoning"),
                prompt_caching: flag(info, "supports_prompt_caching"),
                audio_input: flag(info, "supports_audio_input"),
            },
        );
    }
    out
}

/// Parse a LiteLLM `GET /v1/model/info` into prices per model name.
pub fn parse_litellm_model_info(body: &Value) -> BTreeMap<String, ModelCost> {
    parse_litellm_model_details(body)
        .into_iter()
        .filter_map(|(name, model)| model.cost.map(|cost| (name, cost)))
        .collect()
}

/// What one live call showed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measured {
    /// Milliseconds until the first generated token arrived.
    pub first_token_ms: Option<u64>,
    /// Tokens per second once generation started.
    pub tokens_per_second: Option<f64>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    /// The cost the provider put on the call itself (a header, or `usage.cost`).
    pub reported_cost_usd: Option<f64>,
    /// Who served it, when the response says (OpenRouter's `provider`).
    pub served_by: Option<String>,
    /// The same request sent a second time, straight after the first: what a
    /// provider's prompt cache does with it.
    pub warm: Option<WarmCall>,
    pub error: Option<String>,
}

/// The repeat of the probe's request (see [`Measured::warm`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WarmCall {
    pub prompt_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub reported_cost_usd: Option<f64>,
}

/// A prompt of roughly two thousand tokens that no cache has ever seen: the
/// nonce is the first thing in it, so the first call is cold by construction
/// and the second can only be warm if the provider really caches. A one-word
/// prompt measures neither the cache nor a cost worth reading.
pub fn cache_probe_prompt(nonce: u64) -> String {
    let mut prompt =
        format!("Cache probe {nonce}. Read the notes below, then answer with one word.\n");
    for i in 0..120 {
        prompt.push_str(&format!(
            "Note {i}: the quick brown fox jumps over the lazy dog while the sun sets slowly over the quiet harbour.\n"
        ));
    }
    prompt.push_str("Reply with the single word: ok");
    prompt
}

fn chat_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/v1") || base.contains("/v1/") || base.ends_with("/api/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

fn read_cost_header(headers: &reqwest::header::HeaderMap) -> Option<f64> {
    headers
        .get("x-litellm-response-cost")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        // LiteLLM sends 0 on streamed responses (the header leaves before the
        // work is done); a zero there is "not known", not "free".
        .filter(|cost| *cost > 0.0)
}

fn read_usage(usage: Option<&Value>, out: &mut Measured) {
    let Some(usage) = usage else { return };
    out.prompt_tokens = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .or(out.prompt_tokens);
    out.completion_tokens = usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .or(out.completion_tokens);
    out.cached_tokens = usage
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .or(out.cached_tokens);
    if let Some(cost) = usage
        .get("cost")
        .and_then(Value::as_f64)
        .filter(|c| *c > 0.0)
    {
        out.reported_cost_usd = Some(cost);
    }
}

/// Measure an OpenAI-compatible chat endpoint with two small calls: one without
/// streaming (its cost header and `usage` are complete), one streamed (first
/// token and speed). Costs a fraction of a cent. Never panics: failures come
/// back in `error`.
pub async fn measure_chat(
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
    extra_headers: &[(String, String)],
) -> Measured {
    let client = match crate::llm::provider_client_builder()
        .timeout(Duration::from_secs(60))
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            return Measured {
                error: Some(e.to_string()),
                ..Default::default()
            }
        }
    };
    let url = chat_url(base_url);
    let mut out = Measured::default();

    let request = |body: Value| {
        let mut req = client.post(&url).json(&body);
        if let Some(key) = api_key {
            req = req.bearer_auth(key);
        }
        for (name, value) in extra_headers {
            if !matches!(
                name.to_ascii_lowercase().as_str(),
                "authorization" | "content-type"
            ) {
                req = req.header(name, value);
            }
        }
        req
    };

    // 1. Whole responses: cost header, usage, who served it. The same long
    // request twice — the second tells whether the provider caches.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let long_prompt = cache_probe_prompt(nonce);
    for attempt in 0..2 {
        let plain = request(serde_json::json!({
            "model": model,
            "messages": [{"role": "user", "content": long_prompt}],
            "max_tokens": 32,
            "stream": false,
        }))
        .send()
        .await;
        match plain {
            Ok(response) => {
                let status = response.status();
                let cost = read_cost_header(response.headers());
                match response.json::<Value>().await {
                    Ok(body) if status.is_success() => {
                        if attempt == 0 {
                            out.reported_cost_usd = cost;
                            read_usage(body.get("usage"), &mut out);
                            out.served_by = body
                                .get("provider")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                        } else {
                            let mut second = Measured::default();
                            read_usage(body.get("usage"), &mut second);
                            out.warm = Some(WarmCall {
                                prompt_tokens: second.prompt_tokens,
                                cached_tokens: second.cached_tokens,
                                reported_cost_usd: cost.or(second.reported_cost_usd),
                            });
                        }
                    }
                    Ok(body) => {
                        let detail = body
                            .get("error")
                            .and_then(|e| e.get("message").and_then(Value::as_str).or(e.as_str()))
                            .unwrap_or("no detail");
                        if attempt == 0 {
                            out.error = Some(format!("{status}: {detail}"));
                            return out;
                        }
                    }
                    Err(e) => {
                        if attempt == 0 {
                            out.error = Some(format!("{status}: unreadable response ({e})"));
                            return out;
                        }
                    }
                }
            }
            Err(e) => {
                if attempt == 0 {
                    out.error = Some(e.to_string());
                    return out;
                }
            }
        }
    }

    // 2. Streamed: how long to the first token, and how fast after that.
    let started = Instant::now();
    let streamed = request(serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": "Count from 1 to 60, separated by spaces, and nothing else."}],
        "max_tokens": 200,
        "stream": true,
        "stream_options": {"include_usage": true},
    }))
    .send()
    .await;
    let response = match streamed {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            out.error = Some(format!("streamed call: {}", r.status()));
            return out;
        }
        Err(e) => {
            out.error = Some(format!("streamed call: {e}"));
            return out;
        }
    };
    use futures::StreamExt;
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut first: Option<Instant> = None;
    let mut counted_tokens = 0u64;
    let mut reported_completion: Option<u64> = None;
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else { break };
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(end) = buffer.find('\n') {
            let line: String = buffer.drain(..=end).collect();
            let Some(payload) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let payload = payload.trim();
            if payload == "[DONE]" {
                continue;
            }
            let Ok(event) = serde_json::from_str::<Value>(payload) else {
                continue;
            };
            if let Some(usage) = event.get("usage").filter(|u| !u.is_null()) {
                reported_completion = usage.get("completion_tokens").and_then(Value::as_u64);
            }
            let delta = event
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("delta"));
            let has_text = delta
                .map(|d| {
                    ["content", "reasoning_content", "reasoning"]
                        .iter()
                        .any(|k| {
                            d.get(*k)
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                        })
                })
                .unwrap_or(false);
            if has_text {
                first.get_or_insert_with(Instant::now);
                counted_tokens += 1;
            }
        }
    }
    if let Some(first) = first {
        out.first_token_ms = Some(first.duration_since(started).as_millis() as u64);
        // Prefer the provider's own token count; chunks are an approximation.
        let tokens = reported_completion.unwrap_or(counted_tokens);
        let seconds = first.elapsed().as_secs_f64();
        if tokens > 1 && seconds > 0.0 {
            // The first token arrives with the clock at zero, so it is not part
            // of the span being timed.
            out.tokens_per_second = Some((tokens - 1) as f64 / seconds);
        }
    } else {
        out.error = Some("the streamed call produced no text".to_string());
    }
    out
}

async fn get_json(url: &str, api_key: Option<&str>) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let mut request = client.get(url);
    if let Some(key) = api_key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{status} from {url}"));
    }
    response
        .json::<Value>()
        .await
        .map_err(|e| format!("unreadable answer from {url}: {e}"))
}

/// Every endpoint OpenRouter lists for `model` (an `author/slug` id; a variant
/// suffix such as `:free` is dropped). Public: a key only adds the speed and
/// latency figures. `api_base` is for tests and mirrors.
pub async fn fetch_openrouter_endpoints(
    api_base: Option<&str>,
    model: &str,
    api_key: Option<&str>,
) -> Result<Vec<EndpointInfo>, String> {
    let base = api_base
        .map(|b| b.trim_end_matches('/'))
        .filter(|b| !b.is_empty())
        .unwrap_or("https://openrouter.ai/api/v1");
    let id = model.split(':').next().unwrap_or(model).trim_matches('/');
    let body = get_json(&format!("{base}/models/{id}/endpoints"), api_key).await?;
    let endpoints = parse_openrouter_endpoints(&body);
    if endpoints.is_empty() {
        return Err(format!("OpenRouter lists no endpoints for '{id}'"));
    }
    Ok(endpoints)
}

/// A LiteLLM proxy's own `/v1/model/info`, whole: prices, windows and flags.
/// One GET. An empty table is an error so callers can tell "serves nothing
/// useful here" from "served and empty".
pub async fn fetch_litellm_details(
    base_url: &str,
    api_key: Option<&str>,
) -> Result<BTreeMap<String, PublishedModel>, String> {
    let root = base_url.trim_end_matches('/');
    let root = root.strip_suffix("/v1").unwrap_or(root);
    let body = get_json(&format!("{root}/v1/model/info"), api_key).await?;
    let details = parse_litellm_model_details(&body);
    if details.is_empty() {
        return Err("the provider published nothing at /v1/model/info".to_string());
    }
    Ok(details)
}

/// A LiteLLM proxy's own price table. `base_url` is the provider's API base
/// (with or without the trailing `/v1`).
pub async fn fetch_litellm_prices(
    base_url: &str,
    api_key: Option<&str>,
) -> Result<BTreeMap<String, ModelCost>, String> {
    let root = base_url.trim_end_matches('/');
    let root = root.strip_suffix("/v1").unwrap_or(root);
    let body = get_json(&format!("{root}/v1/model/info"), api_key).await?;
    let prices = parse_litellm_model_info(&body);
    if prices.is_empty() {
        return Err("the provider published no prices at /v1/model/info".to_string());
    }
    Ok(prices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn endpoint(
        name: &str,
        input: Option<f64>,
        output: Option<f64>,
        tps: Option<f64>,
    ) -> EndpointInfo {
        EndpointInfo {
            provider: name.into(),
            input,
            output,
            cache_read: None,
            quantization: None,
            context_length: None,
            uptime: None,
            throughput: tps,
            latency_ms: None,
        }
    }

    // Shape copied from a live response, 2026-10-03:
    // GET https://openrouter.ai/api/v1/models/deepseek/deepseek-chat-v3.1/endpoints
    fn live_endpoints() -> Value {
        json!({"data": {"id": "deepseek/deepseek-chat-v3.1", "endpoints": [
            {"provider_name": "DeepInfra", "context_length": 163840, "quantization": "fp4",
             "pricing": {"prompt": "0.00000025", "completion": "0.00000095", "input_cache_read": "0.00000013", "discount": 0},
             "uptime_last_30m": 99.97, "throughput_last_30m": null, "latency_last_30m": null},
            {"provider_name": "SiliconFlow", "context_length": 163840, "quantization": "fp8",
             "pricing": {"prompt": "0.00000027", "completion": "0.000001"},
             "uptime_last_30m": 99.07, "throughput_last_30m": {"p50": 120.0, "p99": 60.0}, "latency_last_30m": {"p50": 900.0}}
        ]}})
    }

    #[test]
    fn the_endpoint_list_is_read_with_prices_per_million() {
        let list = parse_openrouter_endpoints(&live_endpoints());
        assert_eq!(list.len(), 2);
        let deepinfra = &list[0];
        assert_eq!(deepinfra.provider, "DeepInfra");
        assert!((deepinfra.input.unwrap() - 0.25).abs() < 1e-9);
        assert!((deepinfra.output.unwrap() - 0.95).abs() < 1e-9);
        assert!((deepinfra.cache_read.unwrap() - 0.13).abs() < 1e-9);
        assert_eq!(deepinfra.quantization.as_deref(), Some("fp4"));
        assert_eq!(
            deepinfra.throughput, None,
            "null speed is unknown, not zero"
        );
        assert_eq!(
            list[1].throughput,
            Some(120.0),
            "percentile objects use the median"
        );
        assert_eq!(list[1].latency_ms, Some(900.0));
        assert_eq!(list[1].cache_read, None);
    }

    #[test]
    fn a_dynamic_price_marker_is_not_a_price() {
        let body = json!({"data": {"endpoints": [
            {"provider_name": "Auto", "pricing": {"prompt": "-1", "completion": "-1"}}
        ]}});
        let list = parse_openrouter_endpoints(&body);
        assert_eq!(list[0].price(), None);
    }

    #[test]
    fn a_garbled_answer_is_just_no_endpoints() {
        assert!(parse_openrouter_endpoints(&json!({"error": "nope"})).is_empty());
        assert!(parse_openrouter_endpoints(&json!(null)).is_empty());
    }

    #[test]
    fn cheapest_first_with_unknown_prices_last() {
        let mut list = vec![
            endpoint("mystery", None, None, Some(900.0)),
            endpoint("dear", Some(1.0), Some(3.0), None),
            endpoint("cheap", Some(0.14), Some(0.28), None),
        ];
        rank(&mut list, Policy::Cheapest);
        let order: Vec<_> = list.iter().map(|e| e.provider.as_str()).collect();
        assert_eq!(order, vec!["cheap", "dear", "mystery"]);
    }

    #[test]
    fn fastest_first_with_unknown_speeds_last() {
        let mut list = vec![
            endpoint("slow", Some(1.0), Some(1.0), Some(74.0)),
            endpoint("unknown", Some(0.1), Some(0.1), None),
            endpoint("quick", Some(2.0), Some(2.0), Some(720.0)),
        ];
        rank(&mut list, Policy::Fastest);
        let order: Vec<_> = list.iter().map(|e| e.provider.as_str()).collect();
        assert_eq!(order, vec!["quick", "slow", "unknown"]);
    }

    #[test]
    fn a_litellm_price_table_becomes_per_million_costs() {
        // The figures PrimaLabs published on 2026-10-02.
        let body = json!({"data": [
            {"model_name": "MiMo-V2.6-Pro", "model_info": {
                "input_cost_per_token": 4.35e-7, "output_cost_per_token": 8.7e-7,
                "cache_read_input_token_cost": 3.6e-9, "max_input_tokens": 1048576}},
            {"model_name": "no-prices", "model_info": {"max_input_tokens": 8192}}
        ]});
        let prices = parse_litellm_model_info(&body);
        assert_eq!(
            prices.len(),
            1,
            "a model without a price is left out, not zeroed"
        );
        let mimo = prices["MiMo-V2.6-Pro"];
        assert!((mimo.input - 0.435).abs() < 1e-9);
        assert!((mimo.output - 0.87).abs() < 1e-9);
        assert!((mimo.cache_read.unwrap() - 0.0036).abs() < 1e-9);
    }

    // 2026-11-05: PrimaLabs' model/info carries the window and capability
    // flags next to the price; only the price was being read.
    #[test]
    fn a_litellm_table_also_gives_window_output_and_flags_when_present() {
        let body = json!({"data": [
            {"model_name": "GLM-5.3-Flash", "model_info": {
                "max_input_tokens": 262144, "max_tokens": 8192,
                "supports_vision": false, "supports_function_calling": true,
                "supports_reasoning": true, "supports_prompt_caching": true,
                "supports_audio_input": false}},
            {"model_name": "both-outputs", "model_info": {
                "max_input_tokens": 1000, "max_tokens": 5, "max_output_tokens": 77}},
            {"model_name": "bare", "model_info": {}},
            {"model_name": "junk", "model_info": {"max_input_tokens": "lots", "supports_vision": "yes"}}
        ]});
        let d = parse_litellm_model_details(&body);
        let glm = &d["GLM-5.3-Flash"];
        assert_eq!(glm.context_size, Some(262_144));
        assert_eq!(glm.output_tokens, Some(8192));
        assert_eq!(glm.vision, Some(false));
        assert_eq!(glm.tool_call, Some(true));
        assert_eq!(glm.reasoning, Some(true));
        assert_eq!(glm.prompt_caching, Some(true));
        assert_eq!(glm.audio_input, Some(false));
        assert_eq!(glm.cost, None, "no price published is no price");
        assert_eq!(d["both-outputs"].output_tokens, Some(77));
        assert_eq!(d["bare"], PublishedModel::default(), "absent is not false");
        assert_eq!(d["junk"], PublishedModel::default(), "garbage is absent");
    }

    #[test]
    fn chat_urls_are_built_whatever_the_base_looks_like() {
        assert_eq!(
            chat_url("https://api.x.ai/v1"),
            "https://api.x.ai/v1/chat/completions"
        );
        assert_eq!(
            chat_url("https://api.x.ai/v1/"),
            "https://api.x.ai/v1/chat/completions"
        );
        assert_eq!(
            chat_url("http://localhost:8081"),
            "http://localhost:8081/v1/chat/completions"
        );
        assert_eq!(
            chat_url("https://openrouter.ai/api/v1"),
            "https://openrouter.ai/api/v1/chat/completions"
        );
    }

    // ---- the live call, against a throwaway local server ----------------

    async fn fake_provider(cost_header: Option<&'static str>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Whole-response calls seen so far: the first is cold, later ones are
        // served from the (fake) cache.
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let calls = calls.clone();
                tokio::spawn(async move {
                    let mut data = Vec::new();
                    let mut buf = [0u8; 4096];
                    // Read headers, then the body by Content-Length.
                    loop {
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        data.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&data).to_string();
                        if let Some(split) = text.find("\r\n\r\n") {
                            let length = text[..split]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if data.len() >= split + 4 + length {
                                break;
                            }
                        }
                    }
                    let request = String::from_utf8_lossy(&data).to_string();
                    let streaming = request.contains("\"stream\":true");
                    let get_body = if request.starts_with("GET /v1/model/info") {
                        Some("{\"data\":[{\"model_name\":\"MiMo-V2.6-Pro\",\"model_info\":{\"input_cost_per_token\":4.35e-7,\"output_cost_per_token\":8.7e-7}}]}")
                    } else if request
                        .starts_with("GET /api/v1/models/deepseek/deepseek-v4-flash/endpoints")
                    {
                        Some("{\"data\":{\"endpoints\":[{\"provider_name\":\"Fireworks\",\"pricing\":{\"prompt\":\"0.00000014\",\"completion\":\"0.00000066\"}}]}}")
                    } else {
                        None
                    };
                    let response = if let Some(body) = get_body {
                        format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                    } else if streaming {
                        let mut body = String::new();
                        for word in ["1", " 2", " 3", " 4", " 5"] {
                            body.push_str(&format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{word}\"}}}}]}}\n\n"));
                        }
                        body.push_str("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n");
                        format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                    } else {
                        let nth = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let cached = if nth == 0 { 0 } else { 1900 };
                        let body = format!("{{\"provider\":\"Fireworks\",\"choices\":[{{\"message\":{{\"content\":\"ok\"}}}}],\"usage\":{{\"prompt_tokens\":2000,\"completion_tokens\":2,\"prompt_tokens_details\":{{\"cached_tokens\":{cached}}}}}}}");
                        let extra = cost_header
                            .map(|c| format!("x-litellm-response-cost: {c}\r\n"))
                            .unwrap_or_default();
                        format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                    };
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn a_live_call_reports_cost_cache_server_and_speed() {
        let base = fake_provider(Some("0.000937")).await;
        let m = measure_chat(&base, Some("k"), "any", &[]).await;
        assert_eq!(m.error, None);
        assert_eq!(m.reported_cost_usd, Some(0.000937));
        assert_eq!(
            m.cached_tokens,
            Some(0),
            "the first call is cold by construction"
        );
        let warm = m.warm.as_ref().expect("the repeat is measured too");
        assert_eq!(
            (warm.prompt_tokens, warm.cached_tokens),
            (Some(2000), Some(1900))
        );
        assert_eq!(m.served_by.as_deref(), Some("Fireworks"));
        assert!(m.first_token_ms.is_some());
        assert_eq!(m.completion_tokens, Some(2));
        assert_eq!(m.prompt_tokens, Some(2000));
    }

    #[tokio::test]
    async fn a_zero_cost_header_means_not_reported() {
        let base = fake_provider(Some("0.0")).await;
        let m = measure_chat(&base, None, "any", &[]).await;
        assert_eq!(
            m.reported_cost_usd, None,
            "LiteLLM sends 0 on streams; zero is 'unknown'"
        );
    }

    #[tokio::test]
    async fn an_unreachable_provider_is_an_error_not_a_panic() {
        let m = measure_chat("http://127.0.0.1:1", None, "any", &[]).await;
        assert!(m.error.is_some());
        assert_eq!(m.first_token_ms, None);
    }

    #[tokio::test]
    async fn a_price_table_is_fetched_whether_or_not_the_base_ends_in_v1() {
        let base = fake_provider(None).await;
        for variant in [base.clone(), format!("{base}/v1"), format!("{base}/v1/")] {
            let prices = fetch_litellm_prices(&variant, Some("k")).await.unwrap();
            assert!(
                (prices["MiMo-V2.6-Pro"].input - 0.435).abs() < 1e-9,
                "{variant}"
            );
        }
    }

    #[tokio::test]
    async fn endpoints_are_fetched_for_a_model_id_with_a_variant_suffix() {
        let base = fake_provider(None).await;
        let list = fetch_openrouter_endpoints(
            Some(&format!("{base}/api/v1")),
            "deepseek/deepseek-v4-flash:free",
            None,
        )
        .await
        .unwrap();
        assert_eq!(list[0].provider, "Fireworks");
        assert!((list[0].output.unwrap() - 0.66).abs() < 1e-9);
    }

    #[tokio::test]
    async fn a_missing_page_is_an_error_naming_where() {
        let base = fake_provider(None).await;
        let error =
            fetch_openrouter_endpoints(Some(&format!("{base}/api/v1")), "nobody/nothing", None)
                .await
                .unwrap_err();
        assert!(!error.is_empty());
    }

    #[test]
    fn the_probe_prompt_is_long_unique_and_repeatable() {
        let a = cache_probe_prompt(1);
        assert_eq!(
            a,
            cache_probe_prompt(1),
            "the same nonce must give byte-identical text, or nothing could be cached"
        );
        assert_ne!(a, cache_probe_prompt(2), "a new run must start cold");
        assert!(
            a.split_whitespace().count() > 1500,
            "long enough to be cacheable: {} words",
            a.split_whitespace().count()
        );
        assert!(
            a.starts_with("Cache probe 1."),
            "the nonce comes first so no earlier prefix can match"
        );
    }
}
