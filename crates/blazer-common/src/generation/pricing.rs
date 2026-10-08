//! What a generation costs: fal's price list, an estimate before the call, and
//! the real figure after it.
//!
//! fal prices by "billing unit" (an image, a video, a second of video, a
//! megapixel …) and publishes the rate at
//! `GET https://api.fal.ai/v1/models/pricing?endpoint_id=a,b` (needs a key).
//! Each finished job reports how many units it billed in the
//! `x-fal-billable-units` header, so the real cost is units × rate. Before the
//! call only the rate is known, so the estimate says how it was made and
//! gives up (rather than guess) when the unit is one it cannot count.
//!
//! Nothing here invents a price: no rate, no number.

use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// One endpoint's published rate.
#[derive(Debug, Clone, PartialEq)]
pub struct FalPrice {
    /// Dollars (or `currency`) per billing unit.
    pub unit_price: f64,
    /// `image`, `video`, `second`, `megapixel` … as fal names it.
    pub unit: String,
    pub currency: String,
}

/// Parse fal's `{"prices":[{endpoint_id, unit_price, unit, currency}], …}`.
pub fn parse_fal_pricing(body: &Value) -> BTreeMap<String, FalPrice> {
    let mut out = BTreeMap::new();
    let Some(list) = body.get("prices").and_then(Value::as_array) else {
        return out;
    };
    for item in list {
        let (Some(endpoint), Some(unit_price)) = (
            item.get("endpoint_id").and_then(Value::as_str),
            item.get("unit_price").and_then(Value::as_f64),
        ) else {
            continue;
        };
        out.insert(
            endpoint.to_string(),
            FalPrice {
                unit_price,
                unit: item
                    .get("unit")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                currency: item
                    .get("currency")
                    .and_then(Value::as_str)
                    .unwrap_or("USD")
                    .to_string(),
            },
        );
    }
    out
}

const PRICING_URL: &str = "https://api.fal.ai/v1/models/pricing";
const TTL: Duration = Duration::from_secs(6 * 3600);

type Cache = HashMap<String, (Instant, FalPrice)>;
static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn remember(prices: &BTreeMap<String, FalPrice>) {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.get_or_insert_with(Default::default);
    for (endpoint, price) in prices {
        cache.insert(endpoint.clone(), (Instant::now(), price.clone()));
    }
}

/// A price already fetched this run (and still fresh). Synchronous, so a
/// screen can use it while it draws.
pub fn cached_fal_price(endpoint: &str) -> Option<FalPrice> {
    let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (at, price) = guard.as_ref()?.get(endpoint)?;
    (at.elapsed() < TTL).then(|| price.clone())
}

/// Tests share the process-wide cache; this keeps them from wiping each
/// other's entries (also used by the client's screen tests).
#[doc(hidden)]
pub static TEST_LOCK: Mutex<()> = Mutex::new(());

#[doc(hidden)]
pub fn seed_fal_prices_for_tests(prices: &BTreeMap<String, FalPrice>) {
    remember(prices);
}

/// Forget everything (tests).
pub fn forget_fal_prices() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Ask fal for the rates of `endpoints` (up to 50 per call) and remember them.
/// `base` is for tests and mirrors.
pub async fn fetch_fal_prices(
    key: &str,
    endpoints: &[String],
    base: Option<&str>,
) -> Result<BTreeMap<String, FalPrice>, String> {
    let wanted: Vec<&String> = endpoints.iter().take(50).collect();
    if wanted.is_empty() {
        return Ok(BTreeMap::new());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let url = base.unwrap_or(PRICING_URL);
    let query = wanted
        .iter()
        .map(|e| e.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let response = client
        .get(url)
        .query(&[("endpoint_id", query.as_str())])
        .header("Authorization", format!("Key {key}"))
        .send()
        .await
        .map_err(|e| format!("fal pricing: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("fal pricing answered {}", status.as_u16()));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|e| format!("fal pricing: {e}"))?;
    let prices = parse_fal_pricing(&body);
    remember(&prices);
    Ok(prices)
}

const ESTIMATE_URL: &str = "https://api.fal.ai/v1/models/pricing/estimate";

/// What one call to `endpoint` usually costs, by fal's own estimate endpoint
/// (`historical_api_price`: the average of past calls on the platform). The
/// fallback for a model whose published rate cannot be turned into a forecast —
/// a per-megapixel rate with no size, a model with no listed rate. An average,
/// so it is shown as one. `base` is for tests and mirrors.
pub async fn fetch_fal_typical_call(
    key: &str,
    endpoint: &str,
    base: Option<&str>,
) -> Result<GenerationCost, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let body = serde_json::json!({
        "estimate_type": "historical_api_price",
        "endpoints": { endpoint: { "call_quantity": 1 } },
    });
    let response = client
        .post(base.unwrap_or(ESTIMATE_URL))
        .header("Authorization", format!("Key {key}"))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("fal estimate: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("fal estimate answered {}", status.as_u16()));
    }
    let answer: Value = response
        .json()
        .await
        .map_err(|e| format!("fal estimate: {e}"))?;
    parse_typical_call(&answer)
}

/// `{"estimate_type":"historical_api_price","total_cost":0.04,"currency":"USD"}`.
pub fn parse_typical_call(answer: &Value) -> Result<GenerationCost, String> {
    let total = answer
        .get("total_cost")
        .and_then(Value::as_f64)
        .ok_or("fal estimate answered without a «total_cost»")?;
    if answer
        .get("currency")
        .and_then(Value::as_str)
        .is_some_and(|c| !c.eq_ignore_ascii_case("USD"))
    {
        return Err("fal estimate is not in dollars".to_string());
    }
    if total <= 0.0 {
        return Err("fal has no past calls to average for this model".to_string());
    }
    Ok(GenerationCost {
        usd: total,
        basis: CostBasis::Estimated,
        how: "average of past calls, per fal".to_string(),
    })
}

/// Dollars for one 1024×1024 image of GPT Image 2.5 (Flare and Sunburst), by
/// quality, as fal's model pages print them (read 2026-10-03). fal's price API
/// lists these endpoints as «1 unit = $1», a placeholder: the real charge
/// depends on quality, size and prompt length, so it cannot come from there.
const GPT_IMAGE_25_1024: [(&str, f64); 5] = [
    ("low", 0.00588),
    ("medium", 0.01317),
    ("high", 0.05268),
    ("xhigh", 0.09366),
    ("max", 0.21072),
];

/// A forecast for the endpoints whose published rate is a placeholder. `None`
/// for any other endpoint, or a quality the table does not have.
///
/// `quality` is what the call asked for; `None` means the model's default,
/// which fal says is «high». A larger image or a longer prompt costs more, so
/// the figure says it is for 1024×1024.
pub fn placeholder_rate_estimate(
    endpoint: &str,
    price: &FalPrice,
    quality: Option<&str>,
    count: u32,
) -> Option<GenerationCost> {
    if !endpoint.starts_with("openai/gpt-image-2.5/")
        || price.unit.trim().to_ascii_lowercase() != "units"
    {
        return None;
    }
    let quality = quality.unwrap_or("high").trim().to_ascii_lowercase();
    let each = GPT_IMAGE_25_1024
        .iter()
        .find(|(name, _)| *name == quality)?
        .1;
    let count = count.max(1);
    Some(GenerationCost {
        usd: each * count as f64,
        basis: CostBasis::Estimated,
        how: format!(
            "{count} image{} at {quality} quality, 1024×1024 per fal's price page — bigger images and longer prompts cost more",
            if count == 1 { "" } else { "s" }
        ),
    })
}

/// Seedance 2.0 bills «1000 tokens», and a video's tokens are
/// `width × height × seconds × 24 / 1024` (fal's model page; its worked
/// example has a slipped decimal, but its per-second figure — about $0.30 for
/// 720p — agrees with this formula). The rate is the same for 480p to 1080p
/// and lower for 4K.
const SEEDANCE_SIZES: [(&str, u32, u32, Option<f64>); 4] = [
    ("480p", 864, 496, None),
    ("720p", 1280, 720, None),
    ("1080p", 1920, 1080, None),
    ("4k", 3840, 2160, Some(0.008)),
];

/// A forecast for token-priced video (Seedance). `None` for any other
/// endpoint or unit, for an unknown resolution, or without a duration.
/// The resolution defaults to 720p, which fal documents as the model's own.
pub fn token_priced_estimate(
    endpoint: &str,
    price: &FalPrice,
    resolution: Option<&str>,
    seconds: Option<u32>,
    count: u32,
) -> Option<GenerationCost> {
    if !endpoint.starts_with("bytedance/seedance")
        || price.unit.trim().to_ascii_lowercase() != "1000 tokens"
    {
        return None;
    }
    let seconds = seconds?;
    let wanted = resolution.unwrap_or("720p").trim().to_ascii_lowercase();
    let (_, width, height, rate_override) =
        SEEDANCE_SIZES.iter().find(|(name, ..)| *name == wanted)?;
    let tokens = (*width as f64) * (*height as f64) * seconds as f64 * 24.0 / 1024.0;
    let count = count.max(1);
    let rate = rate_override.unwrap_or(price.unit_price);
    Some(GenerationCost {
        usd: tokens / 1000.0 * rate * count as f64,
        basis: CostBasis::Estimated,
        how: format!(
            "{seconds} s at {wanted} ≈ {:.0}k tokens × {}/1000",
            tokens / 1000.0,
            money(rate)
        ),
    })
}

/// What is being asked for, in the terms a price needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EstimateInput {
    /// Images (or videos) requested.
    pub count: u32,
    /// Seconds of video, when set.
    pub duration_secs: Option<u32>,
}

/// How sure a figure is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostBasis {
    /// units billed × the published rate: what the provider charged.
    Billed,
    /// the provider itself reported the cost.
    Reported,
    /// rate × what was asked for: a forecast.
    Estimated,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenerationCost {
    pub usd: f64,
    pub basis: CostBasis,
    /// Plain words for the figure: "1 image × $0.011".
    pub how: String,
}

fn money(value: f64) -> String {
    if value >= 1.0 {
        format!("${value:.2}")
    } else if value >= 0.01 {
        format!("${value:.3}")
    } else {
        format!("${value:.4}")
    }
}

/// Forecast before calling. `None` when the unit cannot be counted from what
/// is known (a per-megapixel rate with no size, a per-second rate with no
/// duration) — never a guess.
pub fn estimate(price: &FalPrice, input: &EstimateInput) -> Option<GenerationCost> {
    let unit = price.unit.trim().to_ascii_lowercase();
    let count = input.count.max(1);
    let (units, noun): (f64, &str) = match unit.as_str() {
        "image" | "images" | "generation" | "generations" | "request" | "video" | "videos" => (
            count as f64,
            if unit.starts_with("video") {
                "video"
            } else {
                "image"
            },
        ),
        "second" | "seconds" | "s" | "video_second" | "video-second" => {
            (input.duration_secs? as f64 * count as f64, "second")
        }
        _ => return None,
    };
    let plural = if units == 1.0 { "" } else { "s" };
    Some(GenerationCost {
        usd: units * price.unit_price,
        basis: CostBasis::Estimated,
        how: {
            let base = format!("{units} {noun}{plural} × {}", money(price.unit_price));
            // fal lists one rate per endpoint — the lowest tier. PixVerse v6 is
            // listed at $0.005/s and costs $0.045/s at 720p, so a per-second
            // forecast is a floor, and says so.
            if noun == "second" {
                format!("{base}, fal's listed rate — a higher resolution can cost more")
            } else {
                base
            }
        },
    })
}

/// The real figure after a job: the units fal billed × its rate.
pub fn billed(price: &FalPrice, units: f64) -> GenerationCost {
    // «1 unit = $1» is how fal lists GPT Image 2.5: the billed «units» are the
    // dollars themselves (checked against fal's billing events, 2026-10-03).
    // «0.0043 units × $1.00» only confuses; say what happened.
    let how = if price.unit.trim().eq_ignore_ascii_case("units")
        && (price.unit_price - 1.0).abs() < 1e-9
    {
        "priced per request".to_string()
    } else {
        format!(
            "{units} {} × {}",
            if price.unit.is_empty() {
                "unit"
            } else {
                &price.unit
            },
            money(price.unit_price)
        )
    };
    GenerationCost {
        usd: units * price.unit_price,
        basis: CostBasis::Billed,
        how,
    }
}

/// The cost a provider reported outright (OpenRouter's `usage.cost`).
pub fn reported(usd: f64) -> GenerationCost {
    GenerationCost {
        usd,
        basis: CostBasis::Reported,
        how: "reported by the provider".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn per(unit: &str, price: f64) -> FalPrice {
        FalPrice {
            unit_price: price,
            unit: unit.into(),
            currency: "USD".into(),
        }
    }

    #[test]
    fn fals_average_call_becomes_a_labelled_estimate() {
        let cost = parse_typical_call(
            &json!({"estimate_type":"historical_api_price","total_cost":0.0412,"currency":"USD"}),
        )
        .unwrap();
        assert_eq!(cost.basis, CostBasis::Estimated);
        assert!((cost.usd - 0.0412).abs() < 1e-9);
        assert!(cost.how.contains("average"), "{}", cost.how);
        assert!(
            parse_typical_call(&json!({"total_cost":0.0,"currency":"USD"})).is_err(),
            "no history is not free"
        );
        assert!(
            parse_typical_call(&json!({"total_cost":3.0,"currency":"EUR"})).is_err(),
            "only dollars are shown as dollars"
        );
        assert!(parse_typical_call(&json!({"error":"x"})).is_err());
    }

    #[test]
    fn gpt_image_25_is_forecast_from_its_quality_not_from_the_placeholder_rate() {
        let placeholder = per("units", 1.0);
        let high = placeholder_rate_estimate(
            "openai/gpt-image-2.5/flare/text-to-image",
            &placeholder,
            None,
            1,
        )
        .unwrap();
        assert!(
            (high.usd - 0.05268).abs() < 1e-9,
            "the default is high: {}",
            high.usd
        );
        let low = placeholder_rate_estimate(
            "openai/gpt-image-2.5/sunburst/edit",
            &placeholder,
            Some("LOW"),
            2,
        )
        .unwrap();
        assert!((low.usd - 0.01176).abs() < 1e-9);
        assert_eq!(low.basis, CostBasis::Estimated);
        assert!(
            low.how.contains("1024"),
            "says what size it is for: {}",
            low.how
        );
        assert!(
            placeholder_rate_estimate(
                "openai/gpt-image-2.5/flare/edit",
                &placeholder,
                Some("ultra"),
                1
            )
            .is_none(),
            "an unknown quality is not guessed"
        );
        assert!(
            placeholder_rate_estimate("meta/muse-image/text-to-image", &placeholder, None, 1)
                .is_none(),
            "only the endpoints with a placeholder rate"
        );
        assert!(
            placeholder_rate_estimate(
                "openai/gpt-image-2.5/flare/edit",
                &per("images", 0.05),
                None,
                1
            )
            .is_none(),
            "a real per-image rate wins"
        );
    }

    #[test]
    fn seedance_is_forecast_from_its_token_formula() {
        let rate = per("1000 tokens", 0.014);
        let five = token_priced_estimate(
            "bytedance/seedance-2.0/text-to-video",
            &rate,
            Some("720p"),
            Some(5),
            1,
        )
        .unwrap();
        // 1280 × 720 × 5 × 24 / 1024 = 108,000 tokens → $1.512 (about $0.30 a second)
        assert!((five.usd - 1.512).abs() < 1e-9, "{}", five.usd);
        assert_eq!(five.basis, CostBasis::Estimated);
        let default = token_priced_estimate(
            "bytedance/seedance-2.0/image-to-video",
            &rate,
            None,
            Some(5),
            1,
        )
        .unwrap();
        assert!((default.usd - five.usd).abs() < 1e-9, "720p is the default");
        let uhd = token_priced_estimate(
            "bytedance/seedance-2.0/text-to-video",
            &rate,
            Some("4K"),
            Some(5),
            1,
        )
        .unwrap();
        assert!(
            (uhd.usd - 3840.0 * 2160.0 * 5.0 * 24.0 / 1024.0 / 1000.0 * 0.008).abs() < 1e-9,
            "4K has its own rate"
        );
        assert!(
            token_priced_estimate(
                "bytedance/seedance-2.0/text-to-video",
                &rate,
                Some("720p"),
                None,
                1
            )
            .is_none(),
            "no duration, no guess"
        );
        assert!(token_priced_estimate(
            "bytedance/seedance-2.0/text-to-video",
            &rate,
            Some("8k"),
            Some(5),
            1
        )
        .is_none());
        assert!(token_priced_estimate(
            "alibaba/wan-3.0/text-to-video",
            &rate,
            Some("720p"),
            Some(5),
            1
        )
        .is_none());
    }

    #[test]
    fn a_per_request_rate_is_not_described_as_units_times_a_dollar() {
        let cost = billed(&per("units", 1.0), 0.0043);
        assert!((cost.usd - 0.0043).abs() < 1e-12);
        assert_eq!(cost.how, "priced per request");
        assert_eq!(billed(&per("images", 0.01), 2.0).how, "2 images × $0.010");
    }

    #[test]
    fn fals_price_list_is_read_by_endpoint() {
        let body = json!({"prices": [
            {"endpoint_id": "meta/muse-image/text-to-image", "unit_price": 0.011, "unit": "image", "currency": "USD"},
            {"endpoint_id": "no-price"},
            {"endpoint_id": "minimax/h3-max/image-to-video", "unit_price": 0.08, "unit": "second"}
        ], "next_cursor": null, "has_more": false});
        let prices = parse_fal_pricing(&body);
        assert_eq!(
            prices.len(),
            2,
            "an entry without a rate is left out, not zeroed"
        );
        assert_eq!(prices["meta/muse-image/text-to-image"], per("image", 0.011));
        assert_eq!(
            prices["minimax/h3-max/image-to-video"].currency, "USD",
            "currency defaults to USD"
        );
    }

    #[test]
    fn an_image_rate_multiplies_by_how_many_were_asked_for() {
        let cost = estimate(
            &per("image", 0.011),
            &EstimateInput {
                count: 3,
                duration_secs: None,
            },
        )
        .unwrap();
        assert!((cost.usd - 0.033).abs() < 1e-9);
        assert_eq!(cost.basis, CostBasis::Estimated);
        assert_eq!(cost.how, "3 images × $0.011");
    }

    #[test]
    fn a_per_second_rate_needs_a_duration_and_does_not_guess_one() {
        let rate = per("second", 0.08);
        assert_eq!(
            estimate(
                &rate,
                &EstimateInput {
                    count: 1,
                    duration_secs: None
                }
            ),
            None
        );
        let cost = estimate(
            &rate,
            &EstimateInput {
                count: 1,
                duration_secs: Some(5),
            },
        )
        .unwrap();
        assert!((cost.usd - 0.40).abs() < 1e-9);
        assert!(cost.how.starts_with("5 seconds × $0.080"), "{}", cost.how);
        assert!(
            cost.how.contains("higher resolution"),
            "a per-second forecast says it is a floor: {}",
            cost.how
        );
    }

    #[test]
    fn a_unit_it_cannot_count_gives_no_estimate() {
        assert_eq!(
            estimate(
                &per("megapixel", 0.02),
                &EstimateInput {
                    count: 1,
                    duration_secs: Some(5)
                }
            ),
            None
        );
        assert_eq!(
            estimate(
                &per("gpu-second", 0.001),
                &EstimateInput {
                    count: 1,
                    duration_secs: Some(5)
                }
            ),
            None
        );
    }

    #[test]
    fn what_fal_billed_is_units_times_its_rate() {
        let cost = billed(&per("image", 0.011), 2.0);
        assert!((cost.usd - 0.022).abs() < 1e-9);
        assert_eq!(cost.basis, CostBasis::Billed);
    }

    #[tokio::test]
    async fn prices_are_fetched_remembered_and_sent_with_the_key() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_fal_prices();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(Mutex::new(String::new()));
        let seen_writer = seen.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.unwrap();
            *seen_writer.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r#"{"prices":[{"endpoint_id":"a/b","unit_price":0.5,"unit":"image","currency":"USD"}]}"#;
            let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            socket.write_all(reply.as_bytes()).await.unwrap();
        });
        let url = format!("http://{addr}/v1/models/pricing");
        let prices = fetch_fal_prices("secret-key-1", &["a/b".to_string()], Some(&url))
            .await
            .unwrap();
        assert_eq!(prices["a/b"].unit_price, 0.5);
        let request = seen.lock().unwrap().clone();
        assert!(
            request.contains("endpoint_id=a%2Fb") || request.contains("endpoint_id=a/b"),
            "{request}"
        );
        assert!(
            request
                .to_lowercase()
                .contains("authorization: key secret-key-1"),
            "{request}"
        );
        assert_eq!(
            cached_fal_price("a/b").unwrap().unit_price,
            0.5,
            "later screens read it without a network call"
        );
    }

    #[tokio::test]
    async fn an_unauthorised_answer_is_an_error_not_an_empty_list() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"error":{"type":"authorization_error"}}"#;
            let reply = format!("HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            socket.write_all(reply.as_bytes()).await.unwrap();
        });
        let url = format!("http://{addr}/p");
        let error = fetch_fal_prices("bad", &["x/y".to_string()], Some(&url))
            .await
            .unwrap_err();
        assert!(error.contains("401"), "{error}");
    }
}
