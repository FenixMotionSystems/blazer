//! Searching the generation catalogs of fal and OpenRouter, read-only.
//!
//! The three tiers (Ember, Bolt, Blaze) and the named families are the
//! shortcut; this is what the agent reaches for when they do not cover what
//! the person asked, or when she asks what is out there. It only READS
//! catalogs: fal's public model list (`GET https://api.fal.ai/v1/models`, no
//! key needed, `q`/`category`/`limit`/`expand=openapi-3.0`), fal's price list
//! (through `pricing::fetch_fal_prices`, which does need a key), and
//! OpenRouter's public lists (`/api/v1/models` for image models,
//! `/api/v1/videos/models` for video models). Nothing here runs a model, and
//! no price is ever invented: unpublished stays «unknown», said in words.
//!
//! A short cache (ten minutes, like the price cache but shorter) keeps a
//! second identical search from asking the catalogs again.

use super::types::{GenerationKind, GenerationOperation, GenerationProvider};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What the agent is looking for.
#[derive(Debug, Clone, PartialEq)]
pub struct FindRequest {
    pub kind: GenerationKind,
    /// Free text; empty browses the kind's categories.
    pub query: String,
    pub operation: Option<GenerationOperation>,
    /// Dollars per image (image kind) or per second (video kind). Models
    /// over the ceiling, or with no published price to check against it,
    /// are dropped and the drop is counted in the notes.
    pub max_price: Option<f64>,
}

/// A published price, in the provider's own unit.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundPrice {
    pub usd: f64,
    /// «image», «second», «megapixel»… as the provider names it.
    pub unit: String,
}

/// One model the catalogs know, in the terms `generate_image`/`generate_video`
/// take.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundModel {
    /// The provider's own id: a fal endpoint id or an OpenRouter model id.
    pub id: String,
    /// What to pass as `model`: the fal endpoint id, or `openrouter:<id>`.
    pub model_arg: String,
    pub provider: GenerationProvider,
    pub display_name: String,
    pub operations: Vec<GenerationOperation>,
    /// The inputs that matter, required ones first (at most six).
    pub key_inputs: Vec<String>,
    /// Video only: the lengths the model offers.
    pub durations: Vec<String>,
    pub resolutions: Vec<String>,
    pub aspect_ratios: Vec<String>,
    /// `None` when the provider publishes no price: never a guess.
    pub price: Option<FoundPrice>,
    pub description: Option<String>,
}

/// What a search brought back, plus anything that went wrong in words.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FindOutcome {
    pub models: Vec<FoundModel>,
    /// Network trouble, missing keys, dropped models: said in words, never
    /// silent and never fatal to the rest of the answer.
    pub notes: Vec<String>,
}

/// Where the catalogs live. `from_env` reads the same overrides the
/// generation client uses, so a test or a mirror needs no code change.
#[derive(Debug, Clone)]
pub struct FindBases {
    /// fal's model list endpoint.
    pub fal_models_url: String,
    /// fal's price list endpoint (`pricing::fetch_fal_prices`' `base`).
    pub fal_pricing_url: Option<String>,
    /// OpenRouter's API root (`…/api/v1`).
    pub openrouter_base: String,
    /// fal's key, when one is configured: the price list needs it, the model
    /// list does not.
    pub fal_key: Option<String>,
}

pub const DEFAULT_FAL_MODELS_URL: &str = "https://api.fal.ai/v1/models";
pub const DEFAULT_OPENROUTER_BASE: &str = "https://openrouter.ai/api/v1";
/// Ten minutes: catalogs move slowly, and a second identical search inside
/// the window costs nothing.
const TTL: Duration = Duration::from_secs(10 * 60);
/// Few results, as the tool promises: each source gives at most this many,
/// and the merged answer never exceeds eight.
const PER_SOURCE_CAP: usize = 6;
const TOTAL_CAP: usize = 8;

impl FindBases {
    /// The bases the environment names, with fal's key when one is
    /// configured. A missing key is not an error here: the search runs and
    /// the prices say «unknown».
    pub fn from_env() -> Self {
        let var = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_string())
                .filter(|v| !v.is_empty())
        };
        FindBases {
            fal_models_url: var("BLAZER_FAL_MODELS_URL")
                .unwrap_or_else(|| DEFAULT_FAL_MODELS_URL.to_string()),
            fal_pricing_url: var("BLAZER_FAL_PRICING_URL"),
            openrouter_base: var("BLAZER_OPENROUTER_BASE")
                .unwrap_or_else(|| DEFAULT_OPENROUTER_BASE.to_string()),
            fal_key: super::keys::provider_key(&GenerationProvider::Fal).ok(),
        }
    }
}

type Cache = HashMap<String, (Instant, FindOutcome)>;
static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// Tests share the process-wide cache; this keeps them from wiping each
/// other's entries.
#[doc(hidden)]
pub static FIND_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Forget everything (tests).
pub fn forget_find_cache() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn cache_key(req: &FindRequest, bases: &FindBases) -> String {
    format!(
        "{:?}|{:?}|{}|{:?}|{}|{}|{}",
        req.kind,
        req.operation,
        req.query.trim().to_lowercase(),
        req.max_price,
        bases.fal_models_url,
        bases.openrouter_base,
        bases.fal_key.is_some()
    )
}

/// The fal category an operation lives in.
pub fn category_of(operation: GenerationOperation) -> &'static str {
    match operation {
        GenerationOperation::CreateImage => "text-to-image",
        GenerationOperation::EditImage => "image-to-image",
        GenerationOperation::TextToVideo => "text-to-video",
        GenerationOperation::ImageToVideo | GenerationOperation::ReferenceToVideo => {
            "image-to-video"
        }
        GenerationOperation::EditVideo | GenerationOperation::ContinueVideo => "video-to-video",
    }
}

/// The categories a kind spans when no operation narrows the search.
pub fn categories_for(kind: GenerationKind) -> &'static [&'static str] {
    match kind {
        GenerationKind::Image => &["text-to-image", "image-to-image"],
        GenerationKind::Video => &["text-to-video", "image-to-video", "video-to-video"],
    }
}

/// Which operation a fal listing entry is, from its category and its
/// endpoint id. fal files reference-to-video under «image-to-video» and
/// continue-video under «video-to-video»; the endpoint's last segment is
/// what tells them apart.
pub fn operation_of_listing(category: &str, endpoint_id: &str) -> Option<GenerationOperation> {
    let last = endpoint_id.rsplit('/').next().unwrap_or(endpoint_id);
    match category {
        "text-to-image" => Some(GenerationOperation::CreateImage),
        "image-to-image" => Some(GenerationOperation::EditImage),
        "text-to-video" => Some(GenerationOperation::TextToVideo),
        "image-to-video" => Some(if last == "reference-to-video" {
            GenerationOperation::ReferenceToVideo
        } else {
            GenerationOperation::ImageToVideo
        }),
        "video-to-video" => Some(if last == "continue-video" || last == "extend-video" {
            GenerationOperation::ContinueVideo
        } else {
            GenerationOperation::EditVideo
        }),
        _ => None,
    }
}

/// Search both catalogs. Never fails: trouble becomes a note in the outcome.
pub async fn find_generation_models(req: &FindRequest, bases: &FindBases) -> FindOutcome {
    let key = cache_key(req, bases);
    {
        let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, outcome)) = guard.as_ref().and_then(|cache| cache.get(&key)) {
            if at.elapsed() < TTL {
                return outcome.clone();
            }
        }
    }
    let outcome = search(req, bases).await;
    // A catalog that could not be read is not cached: a transient outage must
    // not hide the recovery for the whole TTL.
    let cacheable = !outcome
        .notes
        .iter()
        .any(|note| note.contains("catalog could not be read"));
    if cacheable {
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get_or_insert_with(Default::default)
            .insert(key, (Instant::now(), outcome.clone()));
    }
    outcome
}

async fn search(req: &FindRequest, bases: &FindBases) -> FindOutcome {
    let mut outcome = FindOutcome::default();
    // A contradictory request (a video operation against the image kind)
    // answers in words instead of asking the catalogs for nothing.
    if let Some(operation) = req.operation {
        if operation.kind() != req.kind {
            outcome.notes.push(format!(
                "«{}» is a {} operation, not {}",
                operation_word(operation),
                operation.kind().as_str(),
                req.kind.as_str()
            ));
            return outcome;
        }
    }
    let client = http_client();
    let query = req.query.trim();

    // --- fal -----------------------------------------------------------
    let categories: Vec<&str> = match req.operation {
        Some(operation) => vec![category_of(operation)],
        None => categories_for(req.kind).to_vec(),
    };
    let mut fal_models: Vec<FoundModel> = Vec::new();
    let mut fal_error: Option<String> = None;
    for category in &categories {
        match fetch_fal_category(&client, bases, category, query).await {
            Ok(entries) => {
                for entry in entries {
                    let Some(operation) = operation_of_listing(&entry.category, &entry.endpoint_id)
                    else {
                        continue;
                    };
                    if operation.kind() != req.kind {
                        continue;
                    }
                    if req.operation.is_some_and(|wanted| wanted != operation) {
                        continue;
                    }
                    fal_models.push(fal_model(entry, operation, &mut outcome.notes));
                }
            }
            Err(error) => {
                fal_error = Some(error);
                break;
            }
        }
    }
    if let Some(error) = fal_error {
        outcome
            .notes
            .push(format!("the fal catalog could not be read: {error}"));
    }
    // One endpoint answers under one category, but a mirror or a stale cursor
    // can list it twice; the answer names each model once.
    let mut seen = std::collections::HashSet::new();
    fal_models.retain(|model| seen.insert(model.id.clone()));
    fal_models.truncate(PER_SOURCE_CAP);
    attach_fal_prices(&mut fal_models, bases, &mut outcome.notes).await;

    // --- OpenRouter ----------------------------------------------------
    let mut or_models: Vec<FoundModel> = Vec::new();
    match req.kind {
        GenerationKind::Image => match fetch_openrouter_images(&client, bases, req).await {
            Ok(models) => or_models = models,
            Err(error) => outcome
                .notes
                .push(format!("the OpenRouter catalog could not be read: {error}")),
        },
        GenerationKind::Video => match req.operation {
            Some(GenerationOperation::EditVideo) | Some(GenerationOperation::ContinueVideo) => {
                outcome.notes.push(
                    "OpenRouter offers no edit-video or continue-video models; fal does".into(),
                );
            }
            _ => match fetch_openrouter_videos(&client, bases, req).await {
                Ok(models) => or_models = models,
                Err(error) => outcome
                    .notes
                    .push(format!("the OpenRouter catalog could not be read: {error}")),
            },
        },
    }
    or_models.truncate(PER_SOURCE_CAP);

    // --- merge, ceiling, cap -------------------------------------------
    let mut models = fal_models;
    models.extend(or_models);
    if let Some(max) = req.max_price {
        let before = models.len();
        models.retain(|model| match &model.price {
            Some(price) if is_canonical_unit(req.kind, &price.unit) => price.usd <= max,
            _ => false,
        });
        let dropped = before - models.len();
        if dropped > 0 {
            outcome.notes.push(format!(
                "{dropped} model{} dropped by the ${max} ceiling (over it, or with no published price to check against it)",
                if dropped == 1 { "" } else { "s" }
            ));
        }
    }
    models.truncate(TOTAL_CAP);
    outcome.models = models;
    outcome
}

fn http_client() -> reqwest::Client {
    crate::llm::provider_client_builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_default()
}

/// One GET that answers JSON. The error carries the status when there was an
/// answer, so a note can say what happened.
async fn get_json(
    client: &reqwest::Client,
    url: &str,
    query: &[(&str, &str)],
) -> Result<serde_json::Value, String> {
    let response = client
        .get(url)
        .query(query)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("answered {}", status.as_u16()));
    }
    response.json().await.map_err(|e| e.to_string())
}

/// One fal listing entry, as `GET /v1/models` sends it.
struct FalEntry {
    endpoint_id: String,
    display_name: String,
    category: String,
    description: Option<String>,
    openapi: Option<serde_json::Value>,
}

/// The models of one fal category. `expand=openapi-3.0` carries each
/// endpoint's schema inline, so one request brings the listing and the
/// sheets the durations and sizes are read from.
async fn fetch_fal_category(
    client: &reqwest::Client,
    bases: &FindBases,
    category: &str,
    query: &str,
) -> Result<Vec<FalEntry>, String> {
    let mut params: Vec<(&str, &str)> = vec![
        ("category", category),
        ("limit", "6"),
        ("expand", "openapi-3.0"),
    ];
    if !query.is_empty() {
        params.push(("q", query));
    }
    let body = get_json(client, &bases.fal_models_url, &params).await?;
    let mut entries = Vec::new();
    for item in body
        .get("models")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(endpoint_id) = item.get("endpoint_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let metadata = item.get("metadata").cloned().unwrap_or(serde_json::Value::Null);
        entries.push(FalEntry {
            endpoint_id: endpoint_id.to_string(),
            display_name: metadata
                .get("display_name")
                .and_then(|v| v.as_str())
                .unwrap_or(endpoint_id)
                .to_string(),
            category: metadata
                .get("category")
                .and_then(|v| v.as_str())
                .unwrap_or(category)
                .to_string(),
            description: metadata
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            openapi: item.get("openapi").cloned(),
        });
    }
    Ok(entries)
}

/// The inputs that matter, required ones first, at most six.
fn key_inputs_of(schema: &super::schema::ExtractedFalSchema) -> Vec<String> {
    let mut required: Vec<String> = Vec::new();
    let mut optional: Vec<String> = Vec::new();
    for (name, info) in &schema.properties {
        if info.required {
            required.push(name.clone());
        } else {
            optional.push(name.clone());
        }
    }
    required
        .into_iter()
        .chain(optional)
        .take(6)
        .collect()
}

fn fal_model(
    entry: FalEntry,
    operation: GenerationOperation,
    notes: &mut Vec<String>,
) -> FoundModel {
    let mut model = FoundModel {
        id: entry.endpoint_id.clone(),
        model_arg: entry.endpoint_id.clone(),
        provider: GenerationProvider::Fal,
        display_name: entry.display_name,
        operations: vec![operation],
        key_inputs: Vec::new(),
        durations: Vec::new(),
        resolutions: Vec::new(),
        aspect_ratios: Vec::new(),
        price: None,
        description: entry.description,
    };
    if let Some(openapi) = entry.openapi {
        match super::schema::FalSchemaReader::parse_schema_str(&openapi.to_string()) {
            Ok(schema) => {
                model.key_inputs = key_inputs_of(&schema);
                model.durations = schema.durations;
                model.resolutions = schema.resolutions;
                model.aspect_ratios = schema.aspect_ratios;
            }
            Err(error) => notes.push(format!(
                "the sheet of {} could not be read: {error}",
                entry.endpoint_id
            )),
        }
    }
    model
}

/// fal's rates for the endpoints found, when a key is configured. Without a
/// key the price list cannot be asked: the cache still answers, and the rest
/// stays «unknown» — said in words, never guessed.
async fn attach_fal_prices(
    models: &mut [FoundModel],
    bases: &FindBases,
    notes: &mut Vec<String>,
) {
    if models.is_empty() {
        return;
    }
    let mut prices = std::collections::BTreeMap::new();
    let had_key = bases.fal_key.is_some();
    match &bases.fal_key {
        Some(key) => {
            let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
            match super::pricing::fetch_fal_prices(key, &ids, bases.fal_pricing_url.as_deref()).await
            {
                Ok(fetched) => prices = fetched,
                Err(error) => notes.push(format!("fal prices could not be read: {error}")),
            }
        }
        None => {}
    }
    for model in models.iter_mut() {
        let price = prices
            .get(&model.id)
            .cloned()
            .or_else(|| super::pricing::cached_fal_price(&model.id));
        if let Some(price) = price {
            model.price = Some(FoundPrice {
                usd: price.unit_price,
                unit: price.unit,
            });
        }
    }
    // Without a key the price list cannot be asked; say so only for the models
    // that are still priceless (the cache may still know some rates).
    if !had_key && models.iter().any(|m| m.price.is_none()) {
        notes.push(
            "fal prices are unknown (no fal key is configured; the price list needs one)".into(),
        );
    }
}

/// Every whitespace-separated word of the query, in the haystack. Dashes and
/// underscores read as spaces, so «nano banana» finds «nano-banana».
fn query_matches(query: &str, haystack: &[&str]) -> bool {
    let normalize = |text: &str| {
        text.to_lowercase()
            .replace(['-', '_'], " ")
            .split_whitespace()
            .map(str::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let query = normalize(query);
    if query.is_empty() {
        return true;
    }
    let haystack = normalize(&haystack.join(" "));
    query
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

/// A JSON number that OpenRouter sends as a string.
fn lenient_f64(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// OpenRouter's `/api/v1/models`, read with the same response types the LLM
/// listing uses (`llm::OpenAiCompatModelsResponse`): the models whose
/// `architecture.output_modalities` produce images, with `pricing.image_output`
/// as the per-image price.
async fn fetch_openrouter_images(
    client: &reqwest::Client,
    bases: &FindBases,
    req: &FindRequest,
) -> Result<Vec<FoundModel>, String> {
    let url = format!("{}/models", bases.openrouter_base.trim_end_matches('/'));
    let body = get_json(client, &url, &[]).await?;
    let parsed: crate::llm::OpenAiCompatModelsResponse =
        serde_json::from_value(body).map_err(|e| format!("unreadable listing: {e}"))?;
    let mut models = Vec::new();
    for entry in parsed.data {
        let architecture = entry.architecture.unwrap_or_default();
        let outputs = architecture.output_modalities.unwrap_or_default();
        if !outputs.iter().any(|name| name == "image") {
            continue;
        }
        let inputs = architecture.input_modalities.unwrap_or_default();
        let mut operations = vec![GenerationOperation::CreateImage];
        if inputs.iter().any(|name| name == "image") {
            operations.push(GenerationOperation::EditImage);
        }
        if req.operation.is_some_and(|wanted| !operations.contains(&wanted)) {
            continue;
        }
        let name = entry.name.unwrap_or_default();
        let description = entry.description.unwrap_or_default();
        if !query_matches(
            &req.query,
            &[entry.id.as_str(), name.as_str(), description.as_str()],
        ) {
            continue;
        }
        let price = entry
            .pricing
            .as_ref()
            .and_then(|pricing| pricing.get("image_output"))
            .and_then(lenient_f64)
            .map(|usd| FoundPrice {
                usd,
                unit: "image".to_string(),
            });
        models.push(FoundModel {
            id: entry.id.clone(),
            model_arg: format!("openrouter:{}", entry.id),
            provider: GenerationProvider::OpenRouter,
            display_name: if name.is_empty() { entry.id.clone() } else { name },
            operations,
            key_inputs: inputs,
            durations: Vec::new(),
            resolutions: Vec::new(),
            aspect_ratios: Vec::new(),
            price,
            description: (!description.is_empty()).then_some(description),
        });
    }
    Ok(models)
}

/// OpenRouter's `/api/v1/videos/models`: durations, resolutions, aspect
/// ratios and the per-second SKUs, read into the same `OpenRouterVideoModel`
/// the video request builder fits its calls to.
async fn fetch_openrouter_videos(
    client: &reqwest::Client,
    bases: &FindBases,
    req: &FindRequest,
) -> Result<Vec<FoundModel>, String> {
    let url = format!(
        "{}/videos/models",
        bases.openrouter_base.trim_end_matches('/')
    );
    let body = get_json(client, &url, &[]).await?;
    let items = body.get("data").cloned().unwrap_or(body);
    let listing: Vec<super::openrouter_input::OpenRouterVideoModel> =
        serde_json::from_value(items).map_err(|e| format!("unreadable listing: {e}"))?;
    let mut models = Vec::new();
    for entry in listing {
        let outputs: Vec<String> = entry
            .output_modalities
            .iter()
            .map(|m| m.kind.clone())
            .collect();
        if !outputs.iter().any(|name| name == "video") {
            continue;
        }
        let inputs: Vec<String> = entry
            .input_modalities
            .iter()
            .map(|m| m.kind.clone())
            .collect();
        // The operations follow from what the model takes; a listing that
        // declares nothing falls back to the endpoint's baseline, a prompt.
        let mut operations: Vec<GenerationOperation> = Vec::new();
        if inputs.iter().any(|name| name == "text") || inputs.is_empty() {
            operations.push(GenerationOperation::TextToVideo);
        }
        if inputs.iter().any(|name| name == "image") {
            operations.push(GenerationOperation::ImageToVideo);
            operations.push(GenerationOperation::ReferenceToVideo);
        }
        if req.operation.is_some_and(|wanted| !operations.contains(&wanted)) {
            continue;
        }
        let name = entry.name.clone().unwrap_or_default();
        let description = entry.description.clone().unwrap_or_default();
        if !query_matches(
            &req.query,
            &[entry.id.as_str(), name.as_str(), description.as_str()],
        ) {
            continue;
        }
        // The per-second SKU, preferring the 720p one when several
        // resolutions are priced.
        let sku = entry
            .pricing_skus
            .iter()
            .find(|(key, _)| key.contains("video_output_seconds") && key.contains("720p"))
            .or_else(|| {
                entry
                    .pricing_skus
                    .iter()
                    .find(|(key, _)| key.contains("video_output_seconds"))
            });
        let price = sku.and_then(|(key, value)| {
            value
                .trim()
                .parse::<f64>()
                .ok()
                .map(|usd| FoundPrice {
                    usd,
                    unit: if key.contains("720p") {
                        "second (720p)".to_string()
                    } else {
                        "second".to_string()
                    },
                })
        });
        let key_inputs = inputs
            .iter()
            .map(|name| match name.as_str() {
                "text" => "prompt".to_string(),
                other => other.to_string(),
            })
            .collect();
        models.push(FoundModel {
            id: entry.id.clone(),
            model_arg: format!("openrouter:{}", entry.id),
            provider: GenerationProvider::OpenRouter,
            display_name: if name.is_empty() { entry.id.clone() } else { name },
            operations,
            key_inputs,
            durations: entry.supported_durations.iter().map(u32::to_string).collect(),
            resolutions: entry.supported_resolutions.clone(),
            aspect_ratios: entry.supported_aspect_ratios.clone(),
            price,
            description: (!description.is_empty()).then_some(description),
        });
    }
    Ok(models)
}

/// The units a ceiling can be checked against: per image for the image kind,
/// per second for video. Any other unit (megapixel, tokens) cannot be
/// compared to a per-image or per-second ceiling.
fn is_canonical_unit(kind: GenerationKind, unit: &str) -> bool {
    let unit = unit.trim().to_lowercase();
    match kind {
        GenerationKind::Image => {
            matches!(unit.as_str(), "image" | "images" | "generation" | "generations" | "request")
        }
        GenerationKind::Video => {
            matches!(unit.as_str(), "second" | "seconds" | "s" | "video_second" | "video-second")
                || unit.starts_with("second")
        }
    }
}

fn operation_word(operation: GenerationOperation) -> &'static str {
    match operation {
        GenerationOperation::CreateImage => "create image",
        GenerationOperation::EditImage => "edit image",
        GenerationOperation::TextToVideo => "text to video",
        GenerationOperation::ImageToVideo => "image to video",
        GenerationOperation::ReferenceToVideo => "references to video",
        GenerationOperation::EditVideo => "edit video",
        GenerationOperation::ContinueVideo => "continue video",
    }
}

/// `$0.08`, `$0.011`: four decimals with the trailing zeros trimmed.
fn money(value: f64) -> String {
    let mut text = format!("{value:.4}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.push('0');
    }
    format!("${text}")
}

/// The answer the model reads: few models, each with the `model` argument to
/// pass, its operations, key inputs, durations and sizes, and its price or
/// «unknown» in words.
pub fn render_find_outcome(req: &FindRequest, outcome: &FindOutcome) -> String {
    let mut what = req.kind.as_str().to_string();
    if let Some(operation) = req.operation {
        what.push_str(&format!(" ({})", operation_word(operation)));
    }
    let query = req.query.trim();
    let mut out = String::new();
    if outcome.models.is_empty() {
        out.push_str(&format!("No models found for {what}"));
        if !query.is_empty() {
            out.push_str(&format!(" matching «{query}»"));
        }
        out.push_str(".\n");
    } else {
        let count = outcome.models.len();
        out.push_str(&format!(
            "{count} model{} for {what}",
            if count == 1 { "" } else { "s" }
        ));
        if !query.is_empty() {
            out.push_str(&format!(" matching «{query}»"));
        }
        out.push_str(":\n\n");
        for (index, model) in outcome.models.iter().enumerate() {
            out.push_str(&format!(
                "{}. {} — {}\n",
                index + 1,
                model.display_name,
                model.provider.as_str()
            ));
            out.push_str(&format!("   model: {}\n", model.model_arg));
            if !model.operations.is_empty() {
                out.push_str(&format!(
                    "   operations: {}\n",
                    model
                        .operations
                        .iter()
                        .map(|op| operation_word(*op))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !model.key_inputs.is_empty() {
                out.push_str(&format!("   inputs: {}\n", model.key_inputs.join(", ")));
            }
            if !model.durations.is_empty() {
                out.push_str(&format!("   durations: {}\n", model.durations.join(", ")));
            }
            if !model.resolutions.is_empty() {
                out.push_str(&format!(
                    "   resolutions: {}\n",
                    model.resolutions.join(", ")
                ));
            }
            if !model.aspect_ratios.is_empty() {
                out.push_str(&format!(
                    "   shapes: {}\n",
                    model.aspect_ratios.join(", ")
                ));
            }
            match &model.price {
                Some(price) => {
                    out.push_str(&format!("   price: {} per {}\n", money(price.usd), price.unit))
                }
                None => out.push_str("   price: unknown (not published)\n"),
            }
        }
    }
    if !outcome.notes.is_empty() {
        out.push_str("\nNotes:\n");
        for note in &outcome.notes {
            out.push_str(&format!("- {note}\n"));
        }
    }
    out.push_str(
        "\nPass one of these as `model` to generate_image/generate_video; generating still asks the person's approval and spends money, this search only read the catalogs.\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A throwaway HTTP server: the handler sees the request target (path +
    /// query) and answers (status, body). Counts its hits so a test can
    /// prove the cache saved a call.
    async fn fake_server(
        handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> (String, Arc<Mutex<usize>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(Mutex::new(0usize));
        let hits2 = hits.clone();
        let handler = std::sync::Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let hits3 = hits2.clone();
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let target = request
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_string();
                    *hits3.lock().unwrap() += 1;
                    let (status, body) = handler(&target);
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), hits)
    }

    /// A minimal fal OpenAPI schema: one required prompt, a duration list, a
    /// resolution list and an aspect ratio list.
    fn fal_schema(endpoint: &str, category: &str, durations: &[&str], resolutions: &[&str]) -> String {
        let duration_enum = durations
            .iter()
            .map(|d| format!("\"{d}\""))
            .collect::<Vec<_>>()
            .join(",");
        let resolution_enum = resolutions
            .iter()
            .map(|r| format!("\"{r}\""))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"openapi":"3.0.0","info":{{"title":"T","x-fal-metadata":{{"endpointId":"{endpoint}","category":"{category}"}}}},"components":{{"schemas":{{"Input":{{"required":["prompt"],"properties":{{"prompt":{{"type":"string"}},"image_url":{{"type":"string"}},"duration":{{"type":"string","enum":[{duration_enum}]}},"resolution":{{"type":"string","enum":[{resolution_enum}]}},"aspect_ratio":{{"type":"string","enum":["16:9","9:16"]}}}}}}}}}}}}"#
        )
    }

    /// A fal listing answer with the given (endpoint, category, schema) rows.
    fn fal_listing(rows: &[(&str, &str, String)]) -> String {
        let models = rows
            .iter()
            .map(|(endpoint, category, schema)| {
                format!(
                    r#"{{"endpoint_id":"{endpoint}","metadata":{{"display_name":"{endpoint}","category":"{category}","description":"d"}},"openapi":{schema}}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(r#"{{"models":[{models}],"next_cursor":null,"has_more":false}}"#)
    }

    fn bases(fal: &str, or: &str) -> FindBases {
        FindBases {
            fal_models_url: format!("{fal}/v1/models"),
            fal_pricing_url: Some(format!("{fal}/v1/models/pricing")),
            openrouter_base: format!("{or}/api/v1"),
            fal_key: None,
        }
    }

    fn request(kind: GenerationKind, query: &str, operation: Option<GenerationOperation>) -> FindRequest {
        FindRequest {
            kind,
            query: query.to_string(),
            operation,
            max_price: None,
        }
    }

    #[test]
    fn fal_categories_map_to_operations_and_the_suffix_tells_the_twins_apart() {
        use GenerationOperation::*;
        assert_eq!(category_of(CreateImage), "text-to-image");
        assert_eq!(category_of(EditImage), "image-to-image");
        assert_eq!(category_of(TextToVideo), "text-to-video");
        assert_eq!(category_of(ImageToVideo), "image-to-video");
        assert_eq!(category_of(ReferenceToVideo), "image-to-video");
        assert_eq!(category_of(EditVideo), "video-to-video");
        assert_eq!(category_of(ContinueVideo), "video-to-video");
        assert_eq!(categories_for(GenerationKind::Image).len(), 2);
        assert_eq!(categories_for(GenerationKind::Video).len(), 3);

        assert_eq!(
            operation_of_listing("text-to-image", "a/b"),
            Some(CreateImage)
        );
        assert_eq!(
            operation_of_listing("image-to-image", "a/b/edit"),
            Some(EditImage)
        );
        assert_eq!(
            operation_of_listing("image-to-video", "a/b/image-to-video"),
            Some(ImageToVideo)
        );
        assert_eq!(
            operation_of_listing("image-to-video", "a/b/reference-to-video"),
            Some(ReferenceToVideo),
            "fal files references under image-to-video"
        );
        assert_eq!(
            operation_of_listing("video-to-video", "a/b/video-to-video"),
            Some(EditVideo)
        );
        assert_eq!(
            operation_of_listing("video-to-video", "a/b/continue-video"),
            Some(ContinueVideo)
        );
        assert_eq!(
            operation_of_listing("video-to-video", "a/b/extend-video"),
            Some(ContinueVideo),
            "veo's extend is a continue"
        );
        assert_eq!(operation_of_listing("text-to-audio", "a/b"), None);
        assert_eq!(operation_of_listing("llm", "a/b"), None);
    }

    #[tokio::test]
    async fn a_fal_search_by_kind_and_operation_returns_only_that() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        let i2v = fal_schema("acme/clip/image-to-video", "image-to-video", &["5", "10"], &["720p"]);
        let ref2v = fal_schema(
            "acme/clip/reference-to-video",
            "image-to-video",
            &["5"],
            &["720p"],
        );
        let v2v = fal_schema("acme/clip/video-to-video", "video-to-video", &["5"], &["720p"]);
        let listing = fal_listing(&[
            ("acme/clip/image-to-video", "image-to-video", i2v),
            ("acme/clip/reference-to-video", "image-to-video", ref2v),
            ("acme/clip/video-to-video", "video-to-video", v2v),
        ]);
        let (fal, _) = fake_server(move |target| {
            if target.starts_with("/v1/models") {
                (200, listing.clone())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let (or, _) = fake_server(|_| (500, "{}".to_string())).await;

        let outcome = find_generation_models(
            &request(
                GenerationKind::Video,
                "clip",
                Some(GenerationOperation::ImageToVideo),
            ),
            &bases(&fal, &or),
        )
        .await;

        assert_eq!(outcome.models.len(), 1, "{:?}", outcome.models);
        let found = &outcome.models[0];
        assert_eq!(found.id, "acme/clip/image-to-video");
        assert_eq!(found.model_arg, "acme/clip/image-to-video");
        assert_eq!(found.provider, GenerationProvider::Fal);
        assert_eq!(found.operations, vec![GenerationOperation::ImageToVideo]);
        assert_eq!(found.durations, vec!["5".to_string(), "10".to_string()]);
        assert_eq!(found.resolutions, vec!["720p".to_string()]);
        assert!(
            found.key_inputs.contains(&"prompt".to_string()),
            "the required input is named: {:?}",
            found.key_inputs
        );
        forget_find_cache();
    }

    #[tokio::test]
    async fn a_fal_image_search_without_operation_spans_create_and_edit() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        let t2i = fal_schema("acme/paint", "text-to-image", &[], &[]);
        let edit = fal_schema("acme/paint/edit", "image-to-image", &[], &[]);
        let listing = fal_listing(&[
            ("acme/paint", "text-to-image", t2i),
            ("acme/paint/edit", "image-to-image", edit),
        ]);
        let (fal, hits) = fake_server(move |target| {
            if target.starts_with("/v1/models") {
                (200, listing.clone())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let (or, _) = fake_server(|_| (500, "{}".to_string())).await;

        let outcome = find_generation_models(
            &request(GenerationKind::Image, "paint", None),
            &bases(&fal, &or),
        )
        .await;

        let ids: Vec<&str> = outcome.models.iter().map(|m| m.id.as_str()).collect();
        assert!(ids.contains(&"acme/paint"), "{ids:?}");
        assert!(ids.contains(&"acme/paint/edit"), "{ids:?}");
        assert_eq!(
            outcome.models[0].operations,
            vec![GenerationOperation::CreateImage]
        );
        assert!(
            *hits.lock().unwrap() >= 2,
            "one request per category of the kind: {hits:?}"
        );
        forget_find_cache();
    }

    #[tokio::test]
    async fn a_published_fal_price_is_shown_per_its_unit() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _prices = super::super::pricing::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        super::super::pricing::forget_fal_prices();
        let t2i = fal_schema("acme/priced", "text-to-image", &[], &[]);
        let listing = fal_listing(&[("acme/priced", "text-to-image", t2i)]);
        let (fal, _) = fake_server(move |target| {
            if target.starts_with("/v1/models/pricing") {
                (
                    200,
                    r#"{"prices":[{"endpoint_id":"acme/priced","unit_price":0.011,"unit":"image","currency":"USD"}]}"#
                        .to_string(),
                )
            } else if target.starts_with("/v1/models") {
                (200, listing.clone())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let (or, _) = fake_server(|_| (500, "{}".to_string())).await;
        let mut bases = bases(&fal, &or);
        bases.fal_key = Some("test-key".to_string());

        let outcome = find_generation_models(
            &request(GenerationKind::Image, "priced", None),
            &bases,
        )
        .await;
        assert_eq!(outcome.models.len(), 1, "{:?}", outcome);
        let price = outcome.models[0].price.as_ref().expect("a published price");
        assert!((price.usd - 0.011).abs() < 1e-9);
        assert_eq!(price.unit, "image");
        let text = render_find_outcome(&request(GenerationKind::Image, "priced", None), &outcome);
        assert!(text.contains("$0.011 per image"), "{text}");
        forget_find_cache();
        super::super::pricing::forget_fal_prices();
    }

    #[tokio::test]
    async fn an_unpublished_price_is_said_as_unknown_never_invented() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        let t2i = fal_schema("acme/noprice", "text-to-image", &[], &[]);
        let listing = fal_listing(&[("acme/noprice", "text-to-image", t2i)]);
        let (fal, _) = fake_server(move |target| {
            if target.starts_with("/v1/models") {
                (200, listing.clone())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let (or, _) = fake_server(|_| (500, "{}".to_string())).await;
        // No fal key: the price list cannot be asked, and nothing is guessed.
        let outcome = find_generation_models(
            &request(GenerationKind::Image, "noprice", None),
            &bases(&fal, &or),
        )
        .await;
        assert_eq!(outcome.models.len(), 1);
        assert_eq!(outcome.models[0].price, None);
        let text = render_find_outcome(&request(GenerationKind::Image, "noprice", None), &outcome);
        assert!(text.contains("unknown"), "{text}");
        assert!(!text.contains("$0."), "no price is invented: {text}");
        forget_find_cache();
    }

    /// A dead port: nothing listens there, so the connection is refused.
    async fn dead_base() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn a_network_failure_is_said_in_words_and_breaks_nothing() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        // OpenRouter up, fal dead: the answer still brings the OpenRouter models.
        let or_listing = r#"{"data":[{"id":"acme/or-image","name":"Acme OR","architecture":{"input_modalities":["text"],"output_modalities":["image","text"]},"pricing":{"image_output":"0.02"}}]}"#;
        let (or, _) = fake_server(move |target| {
            if target.starts_with("/api/v1/models") {
                (200, or_listing.to_string())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let fal = dead_base().await;
        let outcome = find_generation_models(
            &request(GenerationKind::Image, "acme", None),
            &bases(&fal, &or),
        )
        .await;
        assert!(
            outcome.models.iter().any(|m| m.id == "acme/or-image"),
            "the dead catalog does not take the living one down: {:?}",
            outcome
        );
        assert!(
            outcome.notes.iter().any(|n| n.contains("fal")),
            "the failure is said in words: {:?}",
            outcome.notes
        );
        let text = render_find_outcome(&request(GenerationKind::Image, "acme", None), &outcome);
        assert!(text.contains("acme/or-image"), "{text}");

        // And the other way round: OpenRouter dead, fal up.
        forget_find_cache();
        let t2i = fal_schema("acme/onlyfal", "text-to-image", &[], &[]);
        let listing = fal_listing(&[("acme/onlyfal", "text-to-image", t2i)]);
        let (fal2, _) = fake_server(move |target| {
            if target.starts_with("/v1/models") {
                (200, listing.clone())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let or_dead = dead_base().await;
        let outcome = find_generation_models(
            &request(GenerationKind::Image, "onlyfal", None),
            &bases(&fal2, &or_dead),
        )
        .await;
        assert!(outcome.models.iter().any(|m| m.id == "acme/onlyfal"));
        assert!(
            outcome.notes.iter().any(|n| n.contains("OpenRouter") || n.contains("openrouter")),
            "{:?}",
            outcome.notes
        );
        forget_find_cache();
    }

    #[tokio::test]
    async fn openrouter_image_models_are_filtered_by_output_modality_and_priced() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        let listing = r#"{"data":[
            {"id":"acme/or-image","name":"Acme OR Image","architecture":{"input_modalities":["text","image"],"output_modalities":["image","text"]},"pricing":{"image_output":"0.02"}},
            {"id":"acme/or-chat","name":"Acme Chat","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"pricing":{"prompt":"0.001"}},
            {"id":"acme/or-video","name":"Acme Video","architecture":{"input_modalities":["text"],"output_modalities":["video"]}}
        ]}"#;
        let (or, _) = fake_server(move |target| {
            if target.starts_with("/api/v1/models") {
                (200, listing.to_string())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let fal = dead_base().await;

        let outcome = find_generation_models(
            &request(GenerationKind::Image, "acme", None),
            &bases(&fal, &or),
        )
        .await;
        let ids: Vec<&str> = outcome.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["acme/or-image"], "{ids:?}");
        let found = &outcome.models[0];
        assert_eq!(found.model_arg, "openrouter:acme/or-image");
        assert_eq!(found.provider, GenerationProvider::OpenRouter);
        let price = found.price.as_ref().expect("OpenRouter publishes it");
        assert!((price.usd - 0.02).abs() < 1e-9);
        assert!(
            found.operations.contains(&GenerationOperation::CreateImage)
                && found.operations.contains(&GenerationOperation::EditImage),
            "text+image inputs mean create and edit: {:?}",
            found.operations
        );

        // An edit asks for a model that takes an image; a video operation
        // finds nothing in the image list.
        forget_find_cache();
        let outcome = find_generation_models(
            &request(
                GenerationKind::Image,
                "acme",
                Some(GenerationOperation::EditImage),
            ),
            &bases(&fal, &or),
        )
        .await;
        assert_eq!(outcome.models.len(), 1);
        forget_find_cache();
        let outcome = find_generation_models(
            &request(
                GenerationKind::Image,
                "acme",
                Some(GenerationOperation::TextToVideo),
            ),
            &bases(&fal, &or),
        )
        .await;
        assert!(
            outcome.models.is_empty(),
            "a video operation has no image model: {:?}",
            outcome.models
        );
        forget_find_cache();
    }

    #[tokio::test]
    async fn openrouter_video_models_bring_durations_and_a_per_second_price() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        let listing = r#"{"data":[
            {"id":"acme/or-clip","name":"Acme Clip","supported_durations":[4,8],"supported_resolutions":["720p","1080p"],"supported_aspect_ratios":["16:9"],"input_modalities":[{"type":"text"},{"type":"image"}],"output_modalities":[{"type":"video"}],"pricing_skus":{"video_output_seconds_720p":"0.08"}}
        ]}"#;
        let (or, _) = fake_server(move |target| {
            if target.starts_with("/api/v1/videos/models") {
                (200, listing.to_string())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let fal = dead_base().await;

        let outcome = find_generation_models(
            &request(GenerationKind::Video, "clip", None),
            &bases(&fal, &or),
        )
        .await;
        assert_eq!(outcome.models.len(), 1, "{:?}", outcome);
        let found = &outcome.models[0];
        assert_eq!(found.model_arg, "openrouter:acme/or-clip");
        assert_eq!(found.durations, vec!["4".to_string(), "8".to_string()]);
        assert_eq!(found.resolutions, vec!["720p".to_string(), "1080p".to_string()]);
        let price = found.price.as_ref().expect("a per-second price");
        assert!((price.usd - 0.08).abs() < 1e-9);
        assert!(price.unit.contains("second"), "{}", price.unit);
        assert!(
            found.operations.contains(&GenerationOperation::TextToVideo)
                && found.operations.contains(&GenerationOperation::ImageToVideo),
            "{:?}",
            found.operations
        );
        let text = render_find_outcome(&request(GenerationKind::Video, "clip", None), &outcome);
        assert!(text.contains("$0.08 per second"), "{text}");
        forget_find_cache();
    }

    #[tokio::test]
    async fn a_max_price_ceiling_drops_dearer_and_unpriced_models() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        let listing = r#"{"data":[
            {"id":"acme/cheap","architecture":{"input_modalities":["text"],"output_modalities":["image"]},"pricing":{"image_output":"0.01"}},
            {"id":"acme/dear","architecture":{"input_modalities":["text"],"output_modalities":["image"]},"pricing":{"image_output":"0.50"}},
            {"id":"acme/unpriced","architecture":{"input_modalities":["text"],"output_modalities":["image"]}}
        ]}"#;
        let (or, _) = fake_server(move |target| {
            if target.starts_with("/api/v1/models") {
                (200, listing.to_string())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let fal = dead_base().await;
        let mut req = request(GenerationKind::Image, "acme", None);
        req.max_price = Some(0.10);

        let outcome = find_generation_models(&req, &bases(&fal, &or)).await;
        let ids: Vec<&str> = outcome.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["acme/cheap"], "{ids:?}");
        assert!(
            outcome.notes.iter().any(|n| n.contains("2")),
            "the drop is counted: {:?}",
            outcome.notes
        );
        forget_find_cache();
    }

    #[tokio::test]
    async fn a_second_identical_search_comes_from_the_cache() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        let t2i = fal_schema("acme/cached", "text-to-image", &[], &[]);
        let listing = fal_listing(&[("acme/cached", "text-to-image", t2i)]);
        let (fal, hits) = fake_server(move |target| {
            if target.starts_with("/v1/models") {
                (200, listing.clone())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let (or, or_hits) = fake_server(|target| {
            if target.starts_with("/api/v1/models") {
                (200, r#"{"data":[]}"#.to_string())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let bases = bases(&fal, &or);
        let req = request(GenerationKind::Image, "cached", None);

        let first = find_generation_models(&req, &bases).await;
        let second = find_generation_models(&req, &bases).await;
        assert_eq!(first, second);
        let fal_hits = *hits.lock().unwrap();
        let or_hits = *or_hits.lock().unwrap();
        assert!(
            fal_hits <= 2 && or_hits <= 1,
            "the second search asked nothing new: fal={fal_hits} or={or_hits}"
        );
        forget_find_cache();
    }

    /// A catalog that could not be read is not cached: when it recovers, the
    /// very next search sees it again instead of hiding the recovery for the
    /// whole cache TTL.
    #[tokio::test]
    async fn a_failed_catalog_is_not_cached_so_the_recovery_shows() {
        let _guard = FIND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        forget_find_cache();
        let t2i = fal_schema("acme/recover", "text-to-image", &[], &[]);
        let listing = fal_listing(&[("acme/recover", "text-to-image", t2i)]);
        let hits = Arc::new(Mutex::new(0usize));
        let hits2 = hits.clone();
        let (fal, _) = fake_server(move |target| {
            if !target.starts_with("/v1/models") {
                return (404, "{}".to_string());
            }
            let mut count = hits2.lock().unwrap();
            *count += 1;
            if *count == 1 {
                // The first search's catalog request fails.
                (500, "{}".to_string())
            } else {
                (200, listing.clone())
            }
        })
        .await;
        let (or, _) = fake_server(|_| (500, "{}".to_string())).await;
        let bases = bases(&fal, &or);
        let req = request(GenerationKind::Image, "recover", Some(GenerationOperation::CreateImage));

        let first = find_generation_models(&req, &bases).await;
        assert!(first.models.is_empty(), "{:?}", first.models);
        assert!(
            first.notes.iter().any(|n| n.contains("fal")),
            "{:?}",
            first.notes
        );

        let second = find_generation_models(&req, &bases).await;
        assert_eq!(
            second.models.len(),
            1,
            "the recovered catalog answers on the very next search: {:?}",
            second
        );
        assert_eq!(second.models[0].id, "acme/recover");
        forget_find_cache();
    }

    #[test]
    fn the_render_names_the_model_argument_the_provider_and_the_price_or_unknown() {
        let req = request(GenerationKind::Video, "clip", None);
        let outcome = FindOutcome {
            models: vec![
                FoundModel {
                    id: "acme/clip/image-to-video".to_string(),
                    model_arg: "acme/clip/image-to-video".to_string(),
                    provider: GenerationProvider::Fal,
                    display_name: "Acme Clip".to_string(),
                    operations: vec![GenerationOperation::ImageToVideo],
                    key_inputs: vec!["prompt".to_string(), "image_url".to_string()],
                    durations: vec!["5".to_string()],
                    resolutions: vec!["720p".to_string()],
                    aspect_ratios: vec!["16:9".to_string()],
                    price: Some(FoundPrice {
                        usd: 0.08,
                        unit: "second".to_string(),
                    }),
                    description: None,
                },
                FoundModel {
                    id: "acme/or-clip".to_string(),
                    model_arg: "openrouter:acme/or-clip".to_string(),
                    provider: GenerationProvider::OpenRouter,
                    display_name: "Acme OR".to_string(),
                    operations: vec![GenerationOperation::TextToVideo],
                    key_inputs: vec!["prompt".to_string()],
                    durations: vec![],
                    resolutions: vec![],
                    aspect_ratios: vec![],
                    price: None,
                    description: None,
                },
            ],
            notes: vec!["fal prices could not be read: boom".to_string()],
        };
        let text = render_find_outcome(&req, &outcome);
        assert!(text.contains("acme/clip/image-to-video"), "{text}");
        assert!(text.contains("openrouter:acme/or-clip"), "{text}");
        assert!(text.contains("fal"), "{text}");
        assert!(text.contains("openrouter"), "{text}");
        assert!(text.contains("$0.08 per second"), "{text}");
        assert!(text.contains("unknown"), "{text}");
        assert!(text.contains("boom"), "the note travels: {text}");
        assert!(text.contains("5"), "the duration is shown: {text}");
    }
}
