//! `generate_image` and `generate_video`: one call, one paid generation.
//!
//! The agent describes what it wants in Blazer's terms (prompt, inputs by
//! role, seconds, "720p", "16:9"); this module turns that into a request for
//! the chosen provider, runs it, and saves what comes back. Approval happens
//! before this runs (both tools always ask, in every mode, because they spend
//! money); the hard guardrails have already checked `output_path`.
//!
//! Nothing is left half-written: each file is downloaded to a temporary name
//! next to its destination and renamed into place only once complete.

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use blazer_common::generation::{
    build_fal_input, build_openrouter_input, download,
    pricing::{self, CostBasis, EstimateInput, GenerationCost},
    proposal::{
        effective_operation, infer_operation as infer_operation_common, is_file_switch, slot_args,
    },
    ExtractedFalSchema, FalClient, FalSchemaReader, GeneratedFile, GenerationCatalog,
    GenerationKind, GenerationOperation, GenerationOptions, GenerationOutcome, GenerationProvider,
    GenerationRequest, GenerationSlot, GenerationTiersConfig, OpenRouterClient, ResolvedModel,
    TranslationNotes,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// Largest local file sent inline. Providers take data URIs, but a big video
/// as base64 is a request nobody wants to send; past this, ask for a URL.
const MAX_INLINE_BYTES: u64 = 40 * 1024 * 1024;

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn list_arg(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(one)) if !one.trim().is_empty() => vec![one.trim().to_string()],
        _ => Vec::new(),
    }
}

/// The operation follows from what was given (see `proposal::infer_operation`).
fn infer_operation(
    kind: GenerationKind,
    given: &BTreeMap<GenerationSlot, Vec<String>>,
) -> Result<GenerationOperation> {
    infer_operation_common(kind, given).map_err(|e| anyhow!(e))
}

fn options_from(args: &Value) -> GenerationOptions {
    // Model switches the agent can name directly as tool arguments; they are
    // folded into `model_options`, which is what the provider adapter reads.
    const MODEL_SWITCH_ARGS: &[&str] = &[
        "reasoning_effort",
        "enable_safety_checker",
        "markup_image_url",
        "mask_url",
        "frame_count",
        "frame_duration_ms",
    ];
    let mut model_options: BTreeMap<String, serde_json::Value> = args
        .get("model_options")
        .and_then(Value::as_object)
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    for name in MODEL_SWITCH_ARGS {
        if let Some(value) = args.get(*name) {
            model_options
                .entry((*name).to_string())
                .or_insert_with(|| value.clone());
        }
    }
    GenerationOptions {
        duration_secs: args
            .get("duration")
            .and_then(Value::as_u64)
            .map(|d| d as u32),
        resolution: str_arg(args, "resolution").map(str::to_string),
        aspect_ratio: str_arg(args, "aspect_ratio").map(str::to_string),
        quality: str_arg(args, "quality").map(str::to_string),
        audio: args.get("audio").and_then(Value::as_bool),
        negative_prompt: str_arg(args, "negative_prompt").map(str::to_string),
        seed: args.get("seed").and_then(Value::as_i64),
        count: args.get("count").and_then(Value::as_u64).map(|c| c as u32),
        output_format: str_arg(args, "output_format").map(str::to_string),
        background: str_arg(args, "background").map(str::to_string),
        model_options,
    }
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("ogg") => "audio/ogg",
        _ => "application/octet-stream",
    }
}

fn extension_for(media_type: &str) -> Option<&'static str> {
    Some(match media_type.split(';').next()?.trim() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "audio/mpeg" => "mp3",
        "audio/wav" => "wav",
        _ => return None,
    })
}

/// A URL or data URI passes through; anything else is a file, sent inline.
async fn reachable(input: &str, base: &Path) -> Result<String> {
    if input.starts_with("https://") || input.starts_with("http://") || input.starts_with("data:") {
        return Ok(input.to_string());
    }
    let path = expand(input, base);
    let meta = tokio::fs::metadata(&path)
        .await
        .with_context(|| format!("cannot read input {}", path.display()))?;
    if meta.len() > MAX_INLINE_BYTES {
        bail!(
            "{} is {} MB; inputs over {} MB need an https URL",
            path.display(),
            meta.len() / (1024 * 1024),
            MAX_INLINE_BYTES / (1024 * 1024)
        );
    }
    let bytes = tokio::fs::read(&path).await?;
    Ok(format!(
        "data:{};base64,{}",
        mime_for(&path),
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn expand(raw: &str, base: &Path) -> PathBuf {
    // `~/` here names a file the person asked to generate from: their folder,
    // not Blazer's, so the real home is right even in a build under test.
    let path = match raw.strip_prefix("~/") {
        Some(rest) => blazer_common::env::home_dir()
            .unwrap_or_default()
            .join(rest),
        None => PathBuf::from(raw),
    };
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

/// The endpoint's own name for the format `output` is called after, when it
/// has one. Muse Image 2 answers in WebP unless told otherwise, so asking for
/// `photo.png` and nothing else left WebP bytes in a `.png` (2026-12-17).
fn format_from_name(schema: &ExtractedFalSchema, output: &Path) -> Option<String> {
    let wanted = match output.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "jpg" => "jpeg".to_string(),
        other => other.to_string(),
    };
    schema
        .properties
        .get("output_format")?
        .enum_values
        .iter()
        .find(|offered| {
            let offered = offered.to_ascii_lowercase();
            offered == wanted || (offered == "jpg" && wanted == "jpeg")
        })
        .cloned()
}

/// Where file `index` of `total` goes: the requested path, or with `-1`,
/// `-2`… before the extension when there are several. The extension follows
/// what the provider actually returned when the request did not name one.
fn destination(output: &Path, index: usize, total: usize, media_type: Option<&str>) -> PathBuf {
    let requested = output
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    let returned = media_type.and_then(extension_for).map(str::to_string);
    // An animation is a different kind of file, not a PNG someone renamed:
    // when the provider returns a GIF, the name it is saved under ends .gif.
    let ext = if returned.as_deref() == Some("gif") {
        Some("gif".to_string())
    } else {
        requested.or(returned)
    };
    let stem = output
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("generated");
    let name = match (total > 1, ext) {
        (true, Some(ext)) => format!("{stem}-{}.{ext}", index + 1),
        (true, None) => format!("{stem}-{}", index + 1),
        (false, Some(ext)) => format!("{stem}.{ext}"),
        (false, None) => stem.to_string(),
    };
    output.with_file_name(name)
}

fn api_key(provider: &GenerationProvider) -> Result<String> {
    blazer_common::generation::keys::provider_key(provider).map_err(|e| anyhow!(e))
}

/// What the person changed in the approval card, in words for the model — or
/// `None` when they approved the request as it came. Without this the model
/// sees a result that disagrees with its own call (it asked for Muse, GPT Image
/// ran) and concludes that something is broken.
pub fn describe_edits(original: &Value, edited: &Value) -> Option<String> {
    let (Some(before), Some(after)) = (original.as_object(), edited.as_object()) else {
        return None;
    };
    let show = |value: Option<&Value>| match value {
        None | Some(Value::Null) => "unset".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    };
    let mut changes: Vec<String> = Vec::new();
    let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        if key == "description" || before.get(key) == after.get(key) {
            continue;
        }
        if key == "prompt" {
            changes.push("the prompt was reworded".to_string());
        } else {
            changes.push(format!(
                "{key}: {} → {}",
                show(before.get(key)),
                show(after.get(key))
            ));
        }
    }
    (!changes.is_empty()).then(|| changes.join("; "))
}

/// The tier's default effort, unless the call set its own. A model that
/// takes no effort (Muse) simply has none set on its tier; if one is set
/// anyway, the translator reports it as not used rather than failing.
fn apply_default_effort(kind: GenerationKind, options: &mut GenerationOptions, effort: String) {
    match kind {
        GenerationKind::Image if options.quality.is_none() => options.quality = Some(effort),
        GenerationKind::Video if options.resolution.is_none() => options.resolution = Some(effort),
        _ => {}
    }
}

fn describe_notes(notes: &TranslationNotes) -> String {
    let mut out = String::new();
    if !notes.adjusted.is_empty() {
        out.push_str(&format!("\nAdjusted: {}", notes.adjusted.join("; ")));
    }
    if !notes.dropped.is_empty() {
        out.push_str(&format!(
            "\nNot used by this model: {}",
            notes.dropped.join("; ")
        ));
    }
    out
}

/// Parse the call into a request and a model choice, without touching the
/// network. Separate so it can be tested, and so a bad call fails before
/// anything is spent.
pub(crate) async fn prepare(
    kind: GenerationKind,
    args: &Value,
    base: &Path,
) -> Result<(GenerationRequest, String, PathBuf)> {
    let prompt = str_arg(args, "prompt")
        .ok_or_else(|| anyhow!("missing prompt"))?
        .to_string();
    let output = str_arg(args, "output_path").ok_or_else(|| anyhow!("missing output_path"))?;
    let output = expand(output, base);

    let mut given = BTreeMap::new();
    for (arg, slot) in slot_args(kind) {
        let values = list_arg(args, arg);
        if !values.is_empty() {
            given.insert(*slot, values);
        }
    }
    let operation = infer_operation(kind, &given)?;
    let mut inputs = BTreeMap::new();
    for (slot, values) in given {
        let mut resolved = Vec::new();
        for value in values {
            resolved.push(reachable(&value, base).await?);
        }
        inputs.insert(slot, resolved);
    }
    let model = str_arg(args, "model").unwrap_or("bolt").to_string();
    let mut options = options_from(args);
    // An empty path is a switch left out, as it is for the slots.
    options.model_options.retain(|name, value| {
        !is_file_switch(name) || !value.as_str().is_some_and(|v| v.trim().is_empty())
    });
    // A file-valued switch (markup_image_url, mask_url, any *_url) may name a
    // local file exactly like the slots do: inline it with the same path,
    // permission and size checks. The call and the approval card keep the
    // path; only the request to the provider carries the bytes, and nothing
    // written down (notes, receipts, history) ever sees them.
    for (name, value) in options.model_options.iter_mut() {
        if !is_file_switch(name) {
            continue;
        }
        let given = std::mem::replace(value, Value::Null);
        *value = match given {
            Value::String(one) => Value::String(reachable(&one, base).await?),
            Value::Array(items) => {
                let mut resolved = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::String(one) => {
                            resolved.push(Value::String(reachable(&one, base).await?))
                        }
                        other => resolved.push(other),
                    }
                }
                Value::Array(resolved)
            }
            other => other,
        };
    }
    // fal refuses a mask and a markup in the same call: refuse it here,
    // before anything is asked of the person or spent.
    let switch_given = |key: &str| {
        options
            .model_options
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|v| !v.trim().is_empty())
    };
    if switch_given("markup_image_url") && switch_given("mask_url") {
        bail!("markup_image_url and mask_url cannot go in the same call; give only one");
    }
    Ok((
        GenerationRequest {
            operation,
            prompt,
            inputs,
            options,
        },
        model,
        output,
    ))
}

/// Everything a finished generation leaves behind besides the files: the text
/// the model reads, and the facts the spending ledger needs.
#[derive(Debug, Clone)]
pub struct GenerationReceipt {
    /// What the tool returns to the model (and what the card shows).
    pub text: String,
    pub kind: GenerationKind,
    pub provider: String,
    /// The endpoint or model id that ran.
    pub model: String,
    pub cost: Option<GenerationCost>,
    pub units: Option<f64>,
    pub unit: Option<String>,
    pub latency_ms: u64,
    pub files: Vec<PathBuf>,
    /// The provider's own id for the job (fal's `request_id`). It names the
    /// ledger entry, so the bill can be matched call by call later.
    pub job_id: Option<String>,
}

/// Fail before anything is asked of the person or spent: a prompt-less call,
/// an unreadable input, a model that cannot do the operation, no key. Those are
/// the model's to fix, and a approval card for a call that cannot run would
/// only teach the person to click through them.
pub async fn preflight(
    kind: GenerationKind,
    args: &Value,
    base: Option<&Path>,
) -> Result<(), String> {
    let base = base_dir(base);
    let (request, model, _output) = prepare(kind, args, &base)
        .await
        .map_err(|e| e.to_string())?;
    let tiers = GenerationTiersConfig::load();
    let model = tiers
        .find_by_nick_or_id(kind, &model)
        .map(|tier| tier.model.clone())
        .unwrap_or(model);
    let catalog = GenerationCatalog::load();
    // An input the inferred operation's endpoint cannot carry (references with
    // a create endpoint that admits no image) moves the call to the operation
    // of the same family that takes it, so nothing is paid for and dropped.
    let operation = effective_operation(&catalog, &model, kind, request.operation, &request.inputs);
    let resolved = catalog.resolve(&model, operation)?;
    api_key(&resolved.provider).map_err(|e| e.to_string())?;
    Ok(())
}

/// The cost of a finished job: what the provider reported, else what fal billed
/// times its published rate, else a forecast from that rate — each labelled for
/// what it is. Nothing when none of those is available.
async fn settle_cost(
    resolved: &ResolvedModel,
    outcome: &GenerationOutcome,
    request: &GenerationRequest,
    produced: usize,
    key: &str,
) -> (Option<GenerationCost>, Option<f64>, Option<String>) {
    if let Some(usd) = outcome.cost_usd {
        return (Some(pricing::reported(usd)), None, None);
    }
    if resolved.provider != GenerationProvider::Fal {
        return (None, None, None);
    }
    let price = match pricing::cached_fal_price(&resolved.target) {
        Some(price) => Some(price),
        None => {
            let base = std::env::var("BLAZER_FAL_PRICING_URL").ok();
            pricing::fetch_fal_prices(key, &[resolved.target.clone()], base.as_deref())
                .await
                .ok()
                .and_then(|mut prices| prices.remove(&resolved.target))
        }
    };
    let Some(price) = price else {
        return (None, outcome.billable_units, None);
    };
    if let Some(units) = outcome.billable_units {
        return (
            Some(pricing::billed(&price, units)),
            Some(units),
            Some(price.unit.clone()),
        );
    }
    let count = request.options.count.unwrap_or(produced as u32).max(1);
    let forecast = pricing::estimate(
        &price,
        &EstimateInput {
            count,
            duration_secs: request.options.duration_secs,
        },
    )
    // Endpoints listed as «1 unit = $1» (GPT Image 2.6) price by the family's
    // per-quality table.
    .or_else(|| {
        pricing::placeholder_rate_estimate(
            &resolved.target,
            &price,
            request.options.quality.as_deref(),
            count,
            &resolved.price_by_quality,
        )
        .and_then(|estimate| estimate.cost())
    })
    .or_else(|| {
        pricing::token_priced_estimate(
            &resolved.target,
            &price,
            request.options.resolution.as_deref(),
            request.options.duration_secs,
            count,
        )
    });
    (forecast, None, Some(price.unit.clone()))
}

/// How the cost reads in the tool result.
fn cost_line(cost: &Option<GenerationCost>, provider: &str) -> String {
    match cost {
        Some(cost) => {
            let amount = if cost.usd >= 0.01 {
                format!("${:.3}", cost.usd)
            } else {
                format!("${:.4}", cost.usd)
            };
            match cost.basis {
                CostBasis::Billed => {
                    format!("{amount} ({}, billed by {provider})", cost.how_english())
                }
                CostBasis::Reported => format!("{amount} (reported by {provider})"),
                CostBasis::Estimated => {
                    format!(
                        "about {amount} (estimate: {}; {provider} did not report what it billed)",
                        cost.how_english()
                    )
                }
            }
        }
        None => format!("unknown ({provider} reported no cost and no price list was available)"),
    }
}

/// The folder a call resolves its relative paths against: the agent's. One
/// process carries several agents, so its own folder is only what is left when
/// the runtime handed no folder at all.
fn base_dir(base: Option<&Path>) -> PathBuf {
    base.map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

/// The token the generation watches: the turn's own, where the provider can
/// really cancel.
///
/// fal's queue answers a `cancel_url` on submit, and a job that is still queued
/// is "removed immediately and never processed" (fal docs, "Cancel a Request"),
/// so the stop of the turn reaches it and nothing is billed. OpenRouter cancels
/// only streaming chat requests, and only with some providers: for a
/// non-streaming request "the model will continue processing and you will be
/// billed for the complete response" (its docs, "Stream cancellation"), and its
/// generation endpoints are not streaming. There the turn's stop is not joined:
/// the generation is already paid for, so it is allowed to finish and its file
/// is kept — and the approval card said so before the money went out.
fn cancellable_token(
    provider: &GenerationProvider,
    turn: Option<&CancellationToken>,
) -> CancellationToken {
    match (provider, turn) {
        (GenerationProvider::Fal, Some(turn)) => turn.child_token(),
        _ => CancellationToken::new(),
    }
}

pub async fn generate(
    kind: GenerationKind,
    args: &Value,
    base: Option<&Path>,
    turn: Option<CancellationToken>,
) -> Result<GenerationReceipt> {
    let started = std::time::Instant::now();
    let base = base_dir(base);
    let (mut request, model, output) = prepare(kind, args, &base).await?;

    // A tier name points at a family (or an id); the family picks the
    // endpoint for this operation. The tier's default effort applies when the
    // call did not set one (quality for images, resolution for video).
    let tiers = GenerationTiersConfig::load();
    let tier = tiers.find_by_nick_or_id(kind, &model).cloned();
    if let Some(effort) = tier.as_ref().and_then(|t| t.default_effort.clone()) {
        apply_default_effort(kind, &mut request.options, effort);
    }
    let model = tier.map(|tier| tier.model).unwrap_or(model);
    let catalog = GenerationCatalog::load();
    // An input the inferred operation's endpoint cannot carry (references with
    // a create endpoint that admits no image) moves the call to the operation
    // of the same family that takes it, so nothing is paid for and dropped.
    request.operation =
        effective_operation(&catalog, &model, kind, request.operation, &request.inputs);
    let resolved = catalog
        .resolve(&model, request.operation)
        .map_err(|e| anyhow!(e))?;
    let key = api_key(&resolved.provider)?;
    // The turn's stop, where the provider can honour it (see
    // `cancellable_token`).
    let cancel = cancellable_token(&resolved.provider, turn.as_ref());

    let (outcome, notes, download_auth) = match &resolved.provider {
        GenerationProvider::Fal => {
            // Known endpoints ship their schema; others are fetched and cached.
            let schema = match blazer_common::generation::bundled_parsed(&resolved.target) {
                Some(schema) => schema,
                None => FalSchemaReader::new(FalSchemaReader::default_cache_dir())
                    .get_schema(&resolved.target)
                    .await
                    .with_context(|| {
                        format!(
                            "could not read the schema of fal endpoint {}",
                            resolved.target
                        )
                    })?,
            };
            if request.options.output_format.is_none() {
                request.options.output_format = format_from_name(&schema, &output);
            }
            let input = build_fal_input(&schema, &request).map_err(|e| anyhow!(e))?;
            let mut client = FalClient::new(key.clone());
            if let Ok(base) = std::env::var("BLAZER_FAL_QUEUE_BASE") {
                client = client.with_queue_base(&base);
            }
            let outcome = client
                .run(&resolved.target, &input.body, &cancel, |_| {})
                .await
                .map_err(|e| anyhow!(e))?;
            (outcome, input.notes, None)
        }
        GenerationProvider::OpenRouter => {
            let mut client = OpenRouterClient::new(key.clone());
            if let Ok(base) = std::env::var("BLAZER_OPENROUTER_BASE") {
                client = client.with_base(&base);
            }
            let auth = client.key_header();
            match kind {
                GenerationKind::Image => {
                    let input = build_openrouter_input(&resolved.target, &request, None)
                        .map_err(|e| anyhow!(e))?;
                    let outcome = client
                        .generate_image(&input.body)
                        .await
                        .map_err(|e| anyhow!(e))?;
                    (outcome, input.notes, Some(auth))
                }
                GenerationKind::Video => {
                    // Fit the request to what the model lists; without the
                    // listing the provider still validates it.
                    let caps =
                        client.video_models().await.ok().and_then(|models| {
                            models.into_iter().find(|m| m.id == resolved.target)
                        });
                    let input = build_openrouter_input(&resolved.target, &request, caps.as_ref())
                        .map_err(|e| anyhow!(e))?;
                    let outcome = client
                        .run_video(&input.body, &cancel, |_| {})
                        .await
                        .map_err(|e| anyhow!(e))?;
                    (outcome, input.notes, Some(auth))
                }
            }
        }
        other => bail!("no client for provider «{}»", other.as_str()),
    };

    let total = outcome.files.len();
    let mut saved = Vec::new();
    let mut paths = Vec::new();
    for (index, file) in outcome.files.iter().enumerate() {
        let (bytes, media_type) = match file {
            GeneratedFile::Bytes { bytes, media_type } => (bytes.clone(), media_type.clone()),
            GeneratedFile::Url {
                url,
                media_type,
                needs_auth,
            } => {
                let auth = if *needs_auth {
                    download_auth.as_deref()
                } else {
                    None
                };
                (
                    download(url, auth).await.map_err(|e| anyhow!(e))?,
                    media_type.clone(),
                )
            }
        };
        let target = destination(&output, index, total, media_type.as_deref());
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let partial = target.with_file_name(format!(
            ".{}.part",
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("generated")
        ));
        tokio::fs::write(&partial, &bytes).await?;
        tokio::fs::rename(&partial, &target).await?;
        saved.push(format!("{} ({} KB)", target.display(), bytes.len() / 1024));
        paths.push(target);
    }

    let (cost, units, unit) = settle_cost(&resolved, &outcome, &request, total, &key).await;
    let provider = resolved.provider.as_str().to_string();
    // `path:` lines are what the interface looks for to show the picture and to
    // open it; the sentence on top is what the model reads.
    let mut text = format!(
        "Generated with {} ({}, {}): {} file{}.\nCost: {}\n",
        resolved.display_name,
        provider,
        request.operation.label(),
        total,
        if total == 1 { "" } else { "s" },
        cost_line(&cost, &provider),
    );
    // The name goes relative to the folder the turn runs in — the folder every
    // surface resolves it against — because the web asks the server for those
    // bytes (`/api/media/<session>?path=…`) and the server, which takes the name
    // from a client, only accepts one inside the session. A file the call put
    // outside that folder keeps its absolute path: it is nothing the server can
    // serve.
    for path in &paths {
        let shown = path
            .strip_prefix(&base)
            .ok()
            .filter(|inside| !inside.as_os_str().is_empty())
            .map(|inside| inside.display().to_string())
            .unwrap_or_else(|| path.display().to_string());
        text.push_str(&format!("path: {shown}\n"));
    }
    text.push_str(&format!(
        "Saved: {}\nModel: {}",
        saved.join(", "),
        resolved.target
    ));
    text.push_str(&describe_notes(&notes));
    Ok(GenerationReceipt {
        text,
        kind,
        provider,
        model: resolved.target.clone(),
        cost,
        units,
        unit,
        latency_ms: started.elapsed().as_millis() as u64,
        files: paths,
        job_id: outcome.job_id.clone(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn an_image_given_makes_an_edit_and_a_local_file_goes_inline() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("photo.png"), b"\x89PNG").unwrap();
        let (request, model, output) = prepare(
            GenerationKind::Image,
            &json!({"prompt": "make it night", "output_path": "out/night.png", "image": "photo.png", "model": "muse"}),
            dir.path(),
        )
        .await
        .unwrap();
        assert_eq!(request.operation, GenerationOperation::EditImage);
        assert_eq!(model, "muse");
        assert_eq!(output, dir.path().join("out/night.png"));
        let src = &request.inputs[&GenerationSlot::Src][0];
        assert!(src.starts_with("data:image/png;base64,"), "{src}");
    }

    #[tokio::test]
    async fn video_operation_follows_the_inputs() {
        let base = Path::new("/tmp");
        let op = |args: Value| async move {
            prepare(GenerationKind::Video, &args, base)
                .await
                .map(|(r, ..)| r.operation)
        };
        let common = |extra: Value| {
            let mut v = json!({"prompt": "p", "output_path": "v.mp4"});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            v
        };
        assert_eq!(
            op(common(json!({}))).await.unwrap(),
            GenerationOperation::TextToVideo
        );
        assert_eq!(
            op(common(json!({"first_frame": "https://x/a.png"})))
                .await
                .unwrap(),
            GenerationOperation::ImageToVideo
        );
        assert_eq!(
            op(common(json!({"reference_images": ["https://x/a.png"]})))
                .await
                .unwrap(),
            GenerationOperation::ReferenceToVideo
        );
        assert_eq!(
            op(common(json!({"video": "https://x/v.mp4"})))
                .await
                .unwrap(),
            GenerationOperation::EditVideo
        );
        assert_eq!(
            op(common(json!({"continue_from": "https://x/v.mp4"})))
                .await
                .unwrap(),
            GenerationOperation::ContinueVideo
        );
        assert!(
            op(common(json!({
                "video": "https://x/a.mp4",
                "continue_from": "https://x/b.mp4"
            })))
            .await
            .is_err(),
            "a clip to edit and a clip to continue are refused together"
        );
        assert!(op(common(json!({"last_frame": "https://x/b.png"})))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_missing_input_file_fails_before_anything_is_spent() {
        let dir = tempfile::tempdir().unwrap();
        let error = prepare(
            GenerationKind::Image,
            &json!({"prompt": "p", "output_path": "a.png", "image": "nope.png"}),
            dir.path(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("nope.png"), "{error}");
    }

    #[tokio::test]
    async fn a_file_valued_switch_goes_inline_like_the_slots_do() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mark.png"), b"\x89PNG").unwrap();
        std::fs::write(dir.path().join("mask.png"), b"\x89PNG").unwrap();
        // As a tool argument of its own…
        let (request, ..) = prepare(
            GenerationKind::Image,
            &json!({"prompt": "p", "output_path": "o.png", "image": "https://x/a.png", "markup_image_url": "mark.png"}),
            dir.path(),
        )
        .await
        .unwrap();
        let markup = request.options.model_options["markup_image_url"]
            .as_str()
            .unwrap();
        assert!(
            markup.starts_with("data:image/png;base64,"),
            "a local markup goes inline: {markup}"
        );
        // …and inside model_options, like mask_url.
        let (request, ..) = prepare(
            GenerationKind::Image,
            &json!({"prompt": "p", "output_path": "o.png", "image": "https://x/a.png",
                    "model_options": {"mask_url": "mask.png"}}),
            dir.path(),
        )
        .await
        .unwrap();
        let mask = request.options.model_options["mask_url"].as_str().unwrap();
        assert!(
            mask.starts_with("data:image/png;base64,"),
            "a local mask inside model_options goes inline too: {mask}"
        );
        // An empty one is a switch left out, not a file that cannot be read.
        let (request, ..) = prepare(
            GenerationKind::Image,
            &json!({"prompt": "p", "output_path": "o.png", "image": "https://x/a.png", "mask_url": ""}),
            dir.path(),
        )
        .await
        .unwrap();
        assert!(!request.options.model_options.contains_key("mask_url"));
        // An https URL passes through untouched.
        let (request, ..) = prepare(
            GenerationKind::Image,
            &json!({"prompt": "p", "output_path": "o.png", "image": "https://x/a.png", "markup_image_url": "https://x/mark.png"}),
            dir.path(),
        )
        .await
        .unwrap();
        assert_eq!(
            request.options.model_options["markup_image_url"],
            json!("https://x/mark.png")
        );
    }

    #[tokio::test]
    async fn a_mask_and_a_markup_together_are_refused_before_sending() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mark.png"), b"\x89PNG").unwrap();
        std::fs::write(dir.path().join("mask.png"), b"\x89PNG").unwrap();
        let error = prepare(
            GenerationKind::Image,
            &json!({"prompt": "p", "output_path": "o.png", "image": "https://x/a.png",
                    "markup_image_url": "mark.png", "mask_url": "mask.png"}),
            dir.path(),
        )
        .await
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("markup_image_url"), "{message}");
        assert!(message.contains("mask_url"), "{message}");
    }

    #[tokio::test]
    async fn an_unreadable_file_valued_switch_fails_before_anything_is_spent() {
        let dir = tempfile::tempdir().unwrap();
        let error = prepare(
            GenerationKind::Image,
            &json!({"prompt": "p", "output_path": "o.png", "image": "https://x/a.png", "markup_image_url": "nope.png"}),
            dir.path(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("nope.png"), "{error}");
    }

    #[test]
    fn several_results_are_numbered_and_the_extension_follows_the_file() {
        let out = Path::new("/p/hero.png");
        assert_eq!(
            destination(out, 0, 1, Some("image/webp")),
            Path::new("/p/hero.png")
        );
        assert_eq!(destination(out, 1, 2, None), Path::new("/p/hero-2.png"));
        assert_eq!(
            destination(Path::new("/p/clip"), 0, 1, Some("video/mp4")),
            Path::new("/p/clip.mp4")
        );
    }

    #[tokio::test]
    async fn a_family_from_json_resolves_on_generation_without_a_restart() {
        let _guard = ENV.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(
            &path,
            r#"{"families": [{
                "id": "banana",
                "display_name": "Nano Banana Pro",
                "provider": "fal",
                "kind": "image",
                "endpoints": {"create_image": "fal-ai/nano-banana-pro/text-to-image"}
            }]}"#,
        )
        .unwrap();
        std::env::set_var("BLAZER_GENERATION_MODELS_FILE", &path);
        std::env::set_var("FAL_KEY", "test-key-not-real");
        let result = preflight(
            GenerationKind::Image,
            &json!({"prompt": "p", "output_path": "out.png", "model": "banana"}),
            None,
        )
        .await;
        std::env::remove_var("BLAZER_GENERATION_MODELS_FILE");
        std::env::remove_var("FAL_KEY");
        assert_eq!(result, Ok(()), "{result:?}");
    }

    #[test]
    fn a_gif_is_saved_with_a_gif_extension_even_if_the_call_named_png() {
        assert_eq!(
            destination(Path::new("/p/animation"), 0, 1, Some("image/gif")),
            Path::new("/p/animation.gif")
        );
        assert_eq!(
            destination(Path::new("/p/hero.png"), 0, 1, Some("image/gif")),
            Path::new("/p/hero.gif"),
            "GIF bytes are not left in a .png file"
        );
        assert_eq!(mime_for(Path::new("/p/hero.gif")), "image/gif");
        assert_eq!(extension_for("image/gif"), Some("gif"));
    }

    #[test]
    fn the_file_is_asked_for_in_the_format_its_name_says() {
        let muse = blazer_common::generation::bundled_parsed("meta/muse-image-2").unwrap();
        let asked = |name: &str| format_from_name(&muse, Path::new(name));
        assert_eq!(asked("/p/photo.png").as_deref(), Some("png"));
        assert_eq!(asked("/p/photo.JPG").as_deref(), Some("jpeg"));
        assert_eq!(asked("/p/photo.webp").as_deref(), Some("webp"));
        assert_eq!(asked("/p/photo.tiff"), None, "not one the model offers");
        assert_eq!(asked("/p/photo"), None);
        let video =
            blazer_common::generation::bundled_parsed("meta/muse-video-2/text-to-video").unwrap();
        assert_eq!(format_from_name(&video, Path::new("/p/clip.mp4")), None);
    }

    #[test]
    fn the_new_gpt_image_switches_reach_the_model_from_tool_arguments() {
        let options = options_from(&json!({
            "reasoning_effort": "medium",
            "enable_safety_checker": false,
            "markup_image_url": "https://x/markup.png",
            "frame_count": 12,
            "frame_duration_ms": 150,
            "output_format": "gif"
        }));
        assert_eq!(options.model_options["reasoning_effort"], json!("medium"));
        assert_eq!(options.model_options["enable_safety_checker"], json!(false));
        assert_eq!(
            options.model_options["markup_image_url"],
            json!("https://x/markup.png")
        );
        assert_eq!(options.model_options["frame_count"], json!(12));
        assert_eq!(options.model_options["frame_duration_ms"], json!(150));
        assert_eq!(options.output_format.as_deref(), Some("gif"));
    }

    #[test]
    fn the_tier_default_effort_fills_in_only_what_the_call_left_out() {
        let mut image = GenerationOptions::default();
        apply_default_effort(GenerationKind::Image, &mut image, "medium".into());
        assert_eq!(image.quality.as_deref(), Some("medium"));
        let mut asked = GenerationOptions {
            quality: Some("low".into()),
            ..Default::default()
        };
        apply_default_effort(GenerationKind::Image, &mut asked, "high".into());
        assert_eq!(
            asked.quality.as_deref(),
            Some("low"),
            "the call's own effort wins"
        );
        let mut video = GenerationOptions::default();
        apply_default_effort(GenerationKind::Video, &mut video, "720p".into());
        assert_eq!(video.resolution.as_deref(), Some("720p"));
        assert_eq!(video.quality, None);
    }

    #[test]
    fn default_model_is_the_speed_tier_and_resolves_per_operation() {
        let tiers = GenerationTiersConfig::default();
        let family = tiers
            .find_by_nick_or_id(GenerationKind::Image, "bolt")
            .unwrap()
            .model
            .clone();
        let resolved = GenerationCatalog::baked()
            .resolve(&family, GenerationOperation::EditImage)
            .unwrap();
        assert_eq!(resolved.target, "openai/gpt-image-2.6/flare/edit");
    }

    // ---- a whole generation against a pretend fal -----------------------

    /// Env vars are process-wide; the tests that set them take turns on the
    /// lock every tool test shares (tools::TEST_ENV_LOCK), also used by the
    /// host-policy tests in `tools::mod`, which run generations too.
    pub(crate) use crate::tools::TEST_ENV_LOCK as ENV;

    /// A real 1x1 PNG. read_file sniffs what a generation wrote before
    /// handing it to the model, and a truncated file is refused as "not a
    /// usable image" — a fake header would not prove the file is readable.
    const REAL_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\rIDATx\x9cb\x00\x01\x00\x00\x05\x00\x01\r\n-B4\x00\x00\x00\x00IEND\xaeB`\x82";

    /// A throwaway fal: queue, status, result (with the billed-units header),
    /// the file itself, and the price list.
    pub(crate) async fn pretend_fal(billed_units: Option<&'static str>) -> String {
        pretend_fal_recorded(billed_units).await.0
    }

    /// The same pretend fal, plus a log of every request path it received,
    /// so a test can prove a call never reached the provider at all.
    pub(crate) async fn pretend_fal_recorded(
        billed_units: Option<&'static str>,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let root = format!("http://{addr}");
        let served = root.clone();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let root = served.clone();
                let recorded = recorded.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let mut got = 0;
                    loop {
                        let n = socket.read(&mut buf[got..]).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        got += n;
                        let text = String::from_utf8_lossy(&buf[..got]).to_string();
                        if let Some(split) = text.find("\r\n\r\n") {
                            let length = text[..split]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if got >= split + 4 + length {
                                break;
                            }
                        }
                    }
                    let request = String::from_utf8_lossy(&buf[..got]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    recorded.lock().unwrap().push(path.clone());
                    let (content_type, extra, body): (&str, String, Vec<u8>) = if path
                        .starts_with("/meta/muse-image")
                    {
                        ("application/json", String::new(), format!(r#"{{"request_id":"job1","status_url":"{root}/status","response_url":"{root}/result"}}"#).into_bytes())
                    } else if path == "/status" {
                        (
                            "application/json",
                            String::new(),
                            br#"{"status":"COMPLETED"}"#.to_vec(),
                        )
                    } else if path == "/result" {
                        let header = billed_units
                            .map(|u| format!("x-fal-billable-units: {u}\r\n"))
                            .unwrap_or_default();
                        ("application/json", header, format!(r#"{{"images":[{{"url":"{root}/file.png","content_type":"image/png"}}]}}"#).into_bytes())
                    } else if path == "/file.png" {
                        ("image/png", String::new(), REAL_PNG.to_vec())
                    } else if path.starts_with("/pricing") {
                        ("application/json", String::new(), br#"{"prices":[{"endpoint_id":"meta/muse-image-2","unit_price":0.011,"unit":"image","currency":"USD"}]}"#.to_vec())
                    } else {
                        ("text/plain", String::new(), b"not found".to_vec())
                    };
                    let head = format!("HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n", body.len());
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        (root, seen)
    }

    async fn run_muse(billed_units: Option<&'static str>) -> GenerationReceipt {
        let _env = ENV.lock().await;
        let fal = pretend_fal(billed_units).await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("FAL_KEY", "test-key-not-real");
        std::env::set_var("BLAZER_FAL_QUEUE_BASE", &fal);
        std::env::set_var("BLAZER_FAL_PRICING_URL", format!("{fal}/pricing"));
        blazer_common::generation::pricing::forget_fal_prices();
        let output = dir.path().join("aurora.png");
        let receipt = generate(
            GenerationKind::Image,
            &json!({"prompt": "an aurora", "output_path": output, "model": "muse"}),
            Some(dir.path()),
            None,
        )
        .await
        .expect("the generation completes");
        for var in ["FAL_KEY", "BLAZER_FAL_QUEUE_BASE", "BLAZER_FAL_PRICING_URL"] {
            std::env::remove_var(var);
        }
        assert!(output.exists(), "the file is in place");
        receipt
    }

    #[tokio::test]
    async fn what_fal_billed_becomes_the_cost_in_the_result_and_the_receipt() {
        let receipt = run_muse(Some("1")).await;
        let cost = receipt.cost.as_ref().expect("a cost");
        assert!((cost.usd - 0.011).abs() < 1e-9, "{cost:?}");
        assert_eq!(cost.basis, CostBasis::Billed);
        assert_eq!(
            (receipt.units, receipt.unit.as_deref()),
            (Some(1.0), Some("image"))
        );
        assert!(
            receipt
                .text
                .contains("Cost: $0.011 (1 image × $0.011, billed by fal)"),
            "{}",
            receipt.text
        );
        assert!(!receipt.text.contains("not reported"), "{}", receipt.text);
    }

    #[tokio::test]
    async fn the_result_names_the_file_on_a_path_line_the_interface_can_open() {
        let receipt = run_muse(Some("1")).await;
        let path_line = receipt
            .text
            .lines()
            .find(|l| l.starts_with("path: "))
            .expect("a path: line");
        assert!(path_line.ends_with("aurora.png"), "{path_line}");
        assert_eq!(receipt.files.len(), 1);
    }

    /// The line the surfaces read is the name **inside the folder the turn
    /// runs in**, not the machine's absolute path.
    ///
    /// The web chat asks the server for those bytes
    /// (`/api/media/<session>?path=…`), and `resolve_session_media` resolves the
    /// name inside the session's own folders and refuses anything absolute — by
    /// design, because the name comes from the client. A receipt carrying
    /// `/home/…/sessions/<id>/assets/fenix.png` was therefore a picture the web
    /// could never show. `Saved:` keeps the full path: it is the line the person
    /// and the model read.
    #[tokio::test]
    async fn the_path_line_is_relative_to_the_folder_the_turn_runs_in() {
        let receipt = run_muse(Some("1")).await;
        let path_line = receipt
            .text
            .lines()
            .find(|l| l.starts_with("path: "))
            .expect("a path: line");
        assert_eq!(path_line, "path: aurora.png", "{}", receipt.text);
        let saved_line = receipt
            .text
            .lines()
            .find(|l| l.starts_with("Saved: "))
            .expect("a Saved: line");
        assert!(
            saved_line.contains('/'),
            "the line for reading keeps the full path: {saved_line}"
        );
    }

    #[test]
    fn the_models_result_says_what_the_person_changed() {
        let asked = json!({"prompt": "a robot", "model": "muse", "output_path": "a.png", "description": "test"});
        let approved = json!({"prompt": "a robot", "model": "flare", "output_path": "a.png", "quality": "low", "description": "test"});
        let note = describe_edits(&asked, &approved).unwrap();
        assert!(
            note.contains("model: muse → flare") && note.contains("quality: unset → low"),
            "{note}"
        );
        assert!(
            !note.contains("prompt"),
            "an untouched prompt is not mentioned: {note}"
        );
        assert_eq!(describe_edits(&asked, &asked), None, "approved as it came");
        let reworded = json!({"prompt": "a happy robot", "model": "muse", "output_path": "a.png"});
        assert!(describe_edits(&asked, &reworded)
            .unwrap()
            .contains("reworded"));
    }

    #[tokio::test]
    async fn the_receipt_carries_fals_request_id_for_matching_the_bill() {
        let receipt = run_muse(Some("1")).await;
        assert_eq!(receipt.job_id.as_deref(), Some("job1"));
    }

    /// References with no image used to pick «create», whose endpoint admits
    /// no image at all: fal_input dropped them and the person paid for a
    /// generation that never saw them. The call now moves to the operation of
    /// the same family that takes the references.
    #[tokio::test]
    async fn references_without_an_image_run_on_the_endpoint_that_takes_them() {
        let _env = ENV.lock().await;
        let (fal, seen) = pretend_fal_recorded(Some("1")).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ref.png"), REAL_PNG).unwrap();
        std::env::set_var("FAL_KEY", "test-key-not-real");
        std::env::set_var("BLAZER_FAL_QUEUE_BASE", &fal);
        std::env::set_var("BLAZER_FAL_PRICING_URL", format!("{fal}/pricing"));
        blazer_common::generation::pricing::forget_fal_prices();
        let output = dir.path().join("styled.png");
        let receipt = generate(
            GenerationKind::Image,
            &json!({"prompt": "in the style of the reference", "output_path": output, "model": "muse", "references": ["ref.png"]}),
            Some(dir.path()),
            None,
        )
        .await
        .expect("the generation completes");
        for var in ["FAL_KEY", "BLAZER_FAL_QUEUE_BASE", "BLAZER_FAL_PRICING_URL"] {
            std::env::remove_var(var);
        }
        let asked = seen.lock().unwrap().clone();
        assert!(
            asked.iter().any(|path| path == "/meta/muse-image-2/edit"),
            "the references ride on the edit endpoint: {asked:?}"
        );
        assert!(
            !asked.iter().any(|path| path == "/meta/muse-image-2"),
            "the create endpoint, which takes no image, is not used: {asked:?}"
        );
        assert_eq!(receipt.model, "meta/muse-image-2/edit");
        assert!(output.exists(), "the file is in place");
    }

    #[tokio::test]
    async fn when_fal_does_not_say_what_it_billed_the_cost_is_a_labelled_forecast() {
        let receipt = run_muse(None).await;
        let cost = receipt
            .cost
            .as_ref()
            .expect("a forecast from the published rate");
        assert_eq!(cost.basis, CostBasis::Estimated);
        assert!(receipt.text.contains("about $0.011"), "{}", receipt.text);
        assert!(
            receipt.text.contains("did not report what it billed"),
            "{}",
            receipt.text
        );
    }

    #[tokio::test]
    async fn a_call_that_cannot_run_is_refused_before_anything_is_asked() {
        let _env = ENV.lock().await;
        std::env::remove_var("FAL_KEY");
        std::env::remove_var("FAL_API_KEY");
        let no_prompt = preflight(
            GenerationKind::Image,
            &json!({"output_path": "a.png"}),
            None,
        )
        .await
        .unwrap_err();
        assert!(no_prompt.contains("prompt"), "{no_prompt}");
        let wrong_op = preflight(
            GenerationKind::Video,
            &json!({"prompt": "p", "output_path": "v.mp4", "model": "flare"}),
            None,
        )
        .await
        .unwrap_err();
        assert!(!wrong_op.is_empty());
    }

    // ---- stopping a generation -------------------------------------------

    /// A fal queue that never leaves `IN_QUEUE`, and that writes down every
    /// request it was given: the submit, the status polls and the cancel.
    async fn pretend_fal_queue() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let root = format!("http://{addr}");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let served = root.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let root = served.clone();
                let recorded = recorded.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let got = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..got]).to_string();
                    let mut first = request.lines().next().unwrap_or("").split_whitespace();
                    let method = first.next().unwrap_or("").to_string();
                    let path = first.next().unwrap_or("/").to_string();
                    recorded.lock().unwrap().push(format!("{method} {path}"));
                    let body = if path.starts_with("/meta/muse-image") {
                        format!(
                            r#"{{"request_id":"held","status_url":"{root}/status","response_url":"{root}/result","cancel_url":"{root}/cancel"}}"#
                        )
                    } else if path == "/status" {
                        // A job that waits for a runner that never comes.
                        r#"{"status":"IN_QUEUE","queue_position":3}"#.to_string()
                    } else {
                        "{}".to_string()
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        (root, seen)
    }

    /// The stop of the turn reaches the generation: fal's queue is cancelled
    /// (its docs, "Cancel a Request": a queued job is removed and never
    /// processed) and nothing is written where the file would have gone.
    #[tokio::test]
    async fn the_turns_stop_cancels_the_queued_job_at_fal() {
        let _env = ENV.lock().await;
        let (fal, seen) = pretend_fal_queue().await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("FAL_KEY", "test-key-not-real");
        std::env::set_var("BLAZER_FAL_QUEUE_BASE", &fal);
        let output = dir.path().join("never.png");
        let turn = CancellationToken::new();
        let stop = turn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            stop.cancel();
        });
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            generate(
                GenerationKind::Image,
                &json!({"prompt": "an aurora", "output_path": output, "model": "muse"}),
                Some(dir.path()),
                Some(turn),
            ),
        )
        .await
        .expect("the stop reaches the generation: without it the call waits for ever")
        .expect_err("the stop reaches the generation");
        for var in ["FAL_KEY", "BLAZER_FAL_QUEUE_BASE"] {
            std::env::remove_var(var);
        }
        let asked = seen.lock().unwrap().clone();
        assert!(
            asked.iter().any(|line| line == "PUT /cancel"),
            "the queued job is taken out at fal: {asked:?}"
        );
        assert!(!output.exists(), "nothing is written for a cancelled job");
        assert!(
            error.to_string().to_lowercase().contains("cancel"),
            "{error}"
        );
    }

    /// OpenRouter's generation endpoints are not cancellable: its own docs
    /// (`api_reference/streaming`) say an aborted non-streaming request keeps
    /// processing and is billed in full, so the turn's stop is not joined to it
    /// and the approval card is what warns about it.
    #[test]
    fn the_turn_stop_is_joined_only_where_the_provider_takes_a_cancellation() {
        let turn = CancellationToken::new();
        let fal = cancellable_token(&GenerationProvider::Fal, Some(&turn));
        let openrouter = cancellable_token(&GenerationProvider::OpenRouter, Some(&turn));
        turn.cancel();
        assert!(fal.is_cancelled(), "fal's queue takes a cancellation");
        assert!(
            !openrouter.is_cancelled(),
            "cutting an OpenRouter generation stops nothing and the money is gone anyway"
        );
        assert!(
            !cancellable_token(&GenerationProvider::Fal, None).is_cancelled(),
            "a call with no turn in hand has nothing to join"
        );
    }
}
