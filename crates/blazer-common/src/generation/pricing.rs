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

use serde::{Deserialize, Serialize};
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

/// Forget the rates of these endpoints only: a refreshed model is asked for
/// again, the others keep theirs.
pub fn forget_fal_prices_for<'a>(endpoints: impl IntoIterator<Item = &'a String>) {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cache) = guard.as_mut() {
        for endpoint in endpoints {
            cache.remove(endpoint);
        }
    }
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
    let client = crate::llm::provider_client_builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let url = base.unwrap_or(PRICING_URL);
    let query = wanted
        .iter()
        .map(|e| e.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let prices = match ask_fal_prices(&client, url, key, &query).await {
        // One endpoint fal no longer knows makes it refuse the whole list, and
        // the card then said «unknown» for models whose rate is published
        // (2026-12-17). Asked one by one, the good ones answer.
        Err((Some(404), _)) if wanted.len() > 1 => {
            let each = futures::future::join_all(
                wanted
                    .iter()
                    .map(|endpoint| ask_fal_prices(&client, url, key, endpoint)),
            )
            .await;
            each.into_iter().flatten().flatten().collect()
        }
        Err((_, why)) => return Err(why),
        Ok(prices) => prices,
    };
    remember(&prices);
    Ok(prices)
}

/// One request to fal's price list. The error carries the HTTP status when
/// there was an answer.
async fn ask_fal_prices(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    endpoints: &str,
) -> Result<BTreeMap<String, FalPrice>, (Option<u16>, String)> {
    let lost = |e: reqwest::Error| (None, format!("fal pricing: {e}"));
    let response = client
        .get(url)
        .query(&[("endpoint_id", endpoints)])
        .header("Authorization", format!("Key {key}"))
        .send()
        .await
        .map_err(lost)?;
    let status = response.status();
    if !status.is_success() {
        let status = status.as_u16();
        return Err((Some(status), format!("fal pricing answered {status}")));
    }
    let body: Value = response.json().await.map_err(lost)?;
    Ok(parse_fal_pricing(&body))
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
    let client = crate::llm::provider_client_builder()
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
        detail: None,
        floor: false,
    })
}

/// Where a per-image figure comes from. Serializable so any surface (the TUI,
/// the server, the web card) can phrase it in its own language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceBasis {
    /// The model family's table, as fal's model page publishes it.
    FalPricePage,
}

/// A forecast for one image family at its canonical 1024×1024 size.
///
/// The family brings this table in its JSON (`price_by_quality`): a new model
/// needs no code. A quality the table does not list is not guessed: the
/// estimate says it does not know it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricePageEstimate {
    pub basis: PriceBasis,
    /// The endpoint asked, so a web card can name it.
    pub endpoint: String,
    pub count: u32,
    pub quality: String,
    pub width: u32,
    pub height: u32,
    /// Dollars per image at this quality; `None` when the page has no figure.
    pub usd_per_image: Option<f64>,
}

impl PricePageEstimate {
    /// The total, only when the price is actually known. Never $0 for unknown.
    pub fn cost(&self) -> Option<GenerationCost> {
        let each = self.usd_per_image?;
        Some(GenerationCost {
            usd: each * self.count.max(1) as f64,
            basis: CostBasis::Estimated,
            how: String::new(),
            detail: Some(self.clone()),
            floor: false,
        })
    }

    /// English words for logs and the tool result (what the model reads).
    pub fn english(&self) -> String {
        match self.usd_per_image {
            Some(_) => format!(
                "{} image{} at {} quality, {}×{} per fal's price page — bigger images, longer prompts and higher reasoning cost more",
                self.count,
                if self.count == 1 { "" } else { "s" },
                self.quality,
                self.width,
                self.height
            ),
            None => format!(
                "fal's price page publishes no {} price for a {}×{} image",
                self.quality, self.width, self.height
            ),
        }
    }
}

/// A forecast for a family whose fal rate is the «1 unit = $1» placeholder.
/// `None` when the unit is a real per-image rate or the family brings no table.
///
/// `quality` is what the call asked for; `None` means the model's default,
/// which fal says is «high». The table is for 1024×1024; a larger image or a
/// longer prompt costs more, and `english` says so.
pub fn placeholder_rate_estimate(
    endpoint: &str,
    price: &FalPrice,
    quality: Option<&str>,
    count: u32,
    price_by_quality: &BTreeMap<String, f64>,
) -> Option<PricePageEstimate> {
    if price.unit.trim().to_ascii_lowercase() != "units" || price_by_quality.is_empty() {
        return None;
    }
    let quality = quality.unwrap_or("high").trim().to_ascii_lowercase();
    Some(PricePageEstimate {
        basis: PriceBasis::FalPricePage,
        endpoint: endpoint.to_string(),
        count: count.max(1),
        quality: quality.clone(),
        width: 1024,
        height: 1024,
        usd_per_image: price_by_quality.get(&quality).copied(),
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
        floor: false,
        basis: CostBasis::Estimated,
        how: format!(
            "{seconds} s at {wanted} ≈ {:.0}k tokens × {}/1000",
            tokens / 1000.0,
            money(rate)
        ),
        detail: None,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostBasis {
    /// units billed × the published rate: what the provider charged.
    Billed,
    /// the provider itself reported the cost.
    Reported,
    /// rate × what was asked for: a forecast.
    Estimated,
}

/// A cost figure. Serializable so it can travel through the server to the web
/// card, which writes the sentence in its own language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationCost {
    pub usd: f64,
    pub basis: CostBasis,
    /// Plain words for the figure: "1 image × $0.011". Empty when `detail`
    /// carries the data a surface phrases itself.
    pub how: String,
    /// Structured basis, when the figure came from a family's price table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<PricePageEstimate>,
    /// The figure is a lower bound, not the price: the call asks for something
    /// the known tariff does not cover (a shape that is not the canonical
    /// 1024×1024, a quality on a model whose single listed rate cannot reflect
    /// it), and more can be billed. The card says «from», never an exact price.
    #[serde(default)]
    pub floor: bool,
}

impl GenerationCost {
    /// English words for logs and the tool result (what the model reads). The
    /// TUI and the web use `detail` and their own translations instead.
    pub fn how_english(&self) -> String {
        self.detail
            .as_ref()
            .map(PricePageEstimate::english)
            .unwrap_or_else(|| self.how.clone())
    }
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
        floor: false,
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
        detail: None,
    })
}

/// The real figure after a job: the units fal billed × its rate.
pub fn billed(price: &FalPrice, units: f64) -> GenerationCost {
    // «1 unit = $1» is how fal lists GPT Image 2.6: the billed «units» are the
    // dollars themselves (checked against fal's billing events, 2026-10-03).
    // «0.0043 units × $1.00» only confuses; say what happened.
    let how = if price.unit.trim().eq_ignore_ascii_case("units")
        && (price.unit_price - 1.0).abs() < 1e-9
    {
        "priced per request".to_string()
    } else {
        format!(
            "{units} {} × {}",
            agreed_noun(&price.unit, units),
            money(price.unit_price)
        )
    };
    GenerationCost {
        usd: units * price.unit_price,
        floor: false,
        basis: CostBasis::Billed,
        how,
        detail: None,
    }
}

/// The noun of a billed line, agreeing with its count. fal's price page
/// spells the unit however it likes («images» for a per-image rate), and the
/// receipt read «1 images»: the words follow the number, not the page.
fn agreed_noun(unit: &str, units: f64) -> String {
    let word = unit.trim().to_ascii_lowercase();
    let one = (units - 1.0).abs() < 1e-9;
    if word.is_empty() {
        return if one { "unit" } else { "units" }.to_string();
    }
    if one {
        // Drop one trailing «s», unless that would leave nothing or the word
        // ends in a double «s» («ss» is not a plural marker).
        match word.strip_suffix('s') {
            Some(stem) if !stem.is_empty() && !stem.ends_with('s') => stem.to_string(),
            _ => word,
        }
    } else if word.ends_with('s') {
        word
    } else {
        format!("{word}s")
    }
}

/// The cost a provider reported outright (OpenRouter's `usage.cost`).
pub fn reported(usd: f64) -> GenerationCost {
    GenerationCost {
        usd,
        floor: false,
        basis: CostBasis::Reported,
        how: "reported by the provider".to_string(),
        detail: None,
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
    fn gpt_image_26_uses_the_family_price_and_admits_unknown_qualities() {
        let table = BTreeMap::from([("high".to_string(), 0.053)]);
        let rate = per("units", 1.0);
        let high = placeholder_rate_estimate(
            "openai/gpt-image-2.6/flare/text-to-image",
            &rate,
            None,
            1,
            &table,
        )
        .unwrap();
        assert_eq!(high.quality, "high", "the model's default");
        assert_eq!(high.width, 1024);
        assert_eq!(high.height, 1024);
        assert_eq!(high.usd_per_image, Some(0.053));
        assert_eq!(high.basis, PriceBasis::FalPricePage);
        let cost = high.cost().expect("a known quality becomes a cost");
        assert!((cost.usd - 0.053).abs() < 1e-9);
        assert_eq!(cost.basis, CostBasis::Estimated);
        assert!(
            cost.how.is_empty(),
            "the phrase is not baked into common: a surface writes it"
        );
        assert_eq!(cost.detail.as_ref().unwrap().quality, "high");

        let unknown = placeholder_rate_estimate(
            "openai/gpt-image-2.6/sunburst/edit",
            &rate,
            Some("LOW"),
            2,
            &table,
        )
        .unwrap();
        assert_eq!(unknown.quality, "low");
        assert_eq!(unknown.count, 2);
        assert_eq!(unknown.usd_per_image, None, "fal publishes no low price");
        assert!(
            unknown.cost().is_none(),
            "an unknown quality is not guessed nor shown as $0"
        );
        assert!(
            unknown.english().contains("no low price"),
            "{}",
            unknown.english()
        );

        assert!(
            placeholder_rate_estimate(
                "openai/gpt-image-2.6/flare/edit",
                &rate,
                None,
                1,
                &BTreeMap::new()
            )
            .is_none(),
            "a family without a table knows no price"
        );
        assert!(
            placeholder_rate_estimate(
                "openai/gpt-image-2.6/flare/edit",
                &per("images", 0.05),
                None,
                1,
                &table
            )
            .is_none(),
            "a real per-image rate wins"
        );
    }

    #[test]
    fn a_cost_with_its_detail_survives_serde_for_the_web() {
        let table = BTreeMap::from([("high".to_string(), 0.053)]);
        let cost = placeholder_rate_estimate(
            "openai/gpt-image-2.6/flare/text-to-image",
            &per("units", 1.0),
            None,
            2,
            &table,
        )
        .unwrap()
        .cost()
        .unwrap();
        let text = serde_json::to_string(&cost).unwrap();
        let back: GenerationCost = serde_json::from_str(&text).unwrap();
        assert_eq!(back, cost);
        assert_eq!(back.detail.unwrap().count, 2);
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

    /// The live 18-12 receipt read «1 images × $0.010»: fal's price page
    /// spells the unit however it likes, and the words must follow the count,
    /// not the page's spelling.
    #[test]
    fn a_billed_line_agrees_in_number_with_its_units() {
        assert_eq!(billed(&per("images", 0.01), 1.0).how, "1 image × $0.010");
        assert_eq!(billed(&per("images", 0.01), 3.0).how, "3 images × $0.010");
        assert_eq!(billed(&per("image", 0.011), 1.0).how, "1 image × $0.011");
        assert_eq!(billed(&per("second", 0.05), 8.0).how, "8 seconds × $0.050");
        assert_eq!(billed(&per("seconds", 0.05), 1.0).how, "1 second × $0.050");
        assert_eq!(billed(&per("video", 0.08), 1.0).how, "1 video × $0.080");
        assert_eq!(billed(&per("videos", 0.08), 2.0).how, "2 videos × $0.080");
        // No unit at all still reads as a unit, in either number.
        assert_eq!(billed(&per("", 0.5), 1.0).how, "1 unit × $0.500");
        assert_eq!(billed(&per("", 0.5), 2.0).how, "2 units × $0.500");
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

    /// fal answers 404 to a list with one endpoint it no longer knows.
    #[tokio::test]
    async fn one_unknown_endpoint_does_not_lose_the_price_of_the_others() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_fal_prices();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, body) = if request.contains("gone") {
                    ("404 Not Found", r#"{"error":{"type":"not_found"}}"#)
                } else {
                    ("200 OK", r#"{"prices":[{"endpoint_id":"a/b","unit_price":0.04,"unit":"seconds","currency":"USD"}]}"#)
                };
                let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        let url = format!("http://{addr}/p");
        let asked = ["a/b".to_string(), "old/gone".to_string()];
        let prices = fetch_fal_prices("k", &asked, Some(&url)).await.unwrap();
        assert_eq!(prices.len(), 1);
        assert_eq!(cached_fal_price("a/b").unwrap().unit_price, 0.04);
        forget_fal_prices();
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
