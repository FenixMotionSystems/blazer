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
    build_fal_input, build_openrouter_input, download, FalClient, FalSchemaReader, GeneratedFile,
    GenerationCatalog, GenerationKind, GenerationOperation, GenerationOptions, GenerationProvider,
    GenerationRequest, GenerationSlot, GenerationTiersConfig, OpenRouterClient, TranslationNotes,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// Largest local file sent inline. Providers take data URIs, but a big video
/// as base64 is a request nobody wants to send; past this, ask for a URL.
const MAX_INLINE_BYTES: u64 = 40 * 1024 * 1024;

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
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

/// Which slot each argument fills, per kind.
fn slot_args(kind: GenerationKind) -> &'static [(&'static str, GenerationSlot)] {
    match kind {
        GenerationKind::Image => &[("image", GenerationSlot::Src), ("references", GenerationSlot::RefImg)],
        GenerationKind::Video => &[
            ("first_frame", GenerationSlot::Start),
            ("last_frame", GenerationSlot::End),
            ("reference_images", GenerationSlot::RefImg),
            ("reference_videos", GenerationSlot::RefVid),
            ("reference_audios", GenerationSlot::RefAud),
            ("lipsync_audio", GenerationSlot::Lipsync),
            ("video", GenerationSlot::Video),
        ],
    }
}

/// The operation follows from what was given: an image to edit makes an
/// edit; a video makes a video edit; a first frame, image-to-video;
/// references alone, reference-to-video.
fn infer_operation(kind: GenerationKind, given: &BTreeMap<GenerationSlot, Vec<String>>) -> Result<GenerationOperation> {
    let has = |slot| given.get(&slot).is_some_and(|v: &Vec<String>| !v.is_empty());
    Ok(match kind {
        GenerationKind::Image if has(GenerationSlot::Src) => GenerationOperation::EditImage,
        GenerationKind::Image => GenerationOperation::CreateImage,
        GenerationKind::Video => {
            if has(GenerationSlot::End) && !has(GenerationSlot::Start) {
                bail!("last_frame needs a first_frame too");
            }
            if has(GenerationSlot::Video) {
                GenerationOperation::EditVideo
            } else if has(GenerationSlot::Start) {
                GenerationOperation::ImageToVideo
            } else if has(GenerationSlot::RefImg) || has(GenerationSlot::RefVid) || has(GenerationSlot::RefAud) {
                GenerationOperation::ReferenceToVideo
            } else {
                GenerationOperation::TextToVideo
            }
        }
    })
}

fn options_from(args: &Value) -> GenerationOptions {
    GenerationOptions {
        duration_secs: args.get("duration").and_then(Value::as_u64).map(|d| d as u32),
        resolution: str_arg(args, "resolution").map(str::to_string),
        aspect_ratio: str_arg(args, "aspect_ratio").map(str::to_string),
        quality: str_arg(args, "quality").map(str::to_string),
        audio: args.get("audio").and_then(Value::as_bool),
        negative_prompt: str_arg(args, "negative_prompt").map(str::to_string),
        seed: args.get("seed").and_then(Value::as_i64),
        count: args.get("count").and_then(Value::as_u64).map(|c| c as u32),
        output_format: str_arg(args, "output_format").map(str::to_string),
        background: str_arg(args, "background").map(str::to_string),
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
    let path = match raw.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest),
        None => PathBuf::from(raw),
    };
    if path.is_absolute() { path } else { base.join(path) }
}

/// Where file `index` of `total` goes: the requested path, or with `-1`,
/// `-2`… before the extension when there are several. The extension follows
/// what the provider actually returned when the request did not name one.
fn destination(output: &Path, index: usize, total: usize, media_type: Option<&str>) -> PathBuf {
    let ext = output
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_string)
        .or_else(|| media_type.and_then(extension_for).map(str::to_string));
    let stem = output.file_stem().and_then(|s| s.to_str()).unwrap_or("generated");
    let name = match (total > 1, ext) {
        (true, Some(ext)) => format!("{stem}-{}.{ext}", index + 1),
        (true, None) => format!("{stem}-{}", index + 1),
        (false, Some(ext)) => format!("{stem}.{ext}"),
        (false, None) => stem.to_string(),
    };
    output.with_file_name(name)
}

/// Env first (`FAL_KEY`, `OPENROUTER_API_KEY`), then the credential store,
/// where an OpenRouter chat provider's key is reused as is.
fn api_key(provider: &GenerationProvider) -> Result<String> {
    let (env_names, store_id): (&[&str], &str) = match provider {
        GenerationProvider::Fal => (&["FAL_KEY", "FAL_API_KEY"], "fal"),
        GenerationProvider::OpenRouter => (&["OPENROUTER_API_KEY"], "openrouter"),
        other => bail!("no client for provider «{}»", other.as_str()),
    };
    for name in env_names {
        if let Ok(value) = std::env::var(name) {
            if !value.trim().is_empty() {
                return Ok(value.trim().to_string());
            }
        }
    }
    let namespaces: Vec<String> = ["tui", "server", "shared"].iter().map(|s| s.to_string()).collect();
    blazer_common::auth::resolve_provider_api_key(&namespaces, store_id).ok_or_else(|| {
        anyhow!(
            "no {} key: set {} or save one under the provider id «{store_id}» in ~/.blazer/auth.json",
            provider.as_str(),
            env_names[0]
        )
    })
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
        out.push_str(&format!("\nNot used by this model: {}", notes.dropped.join("; ")));
    }
    out
}

/// Parse the call into a request and a model choice, without touching the
/// network. Separate so it can be tested, and so a bad call fails before
/// anything is spent.
pub(crate) async fn prepare(kind: GenerationKind, args: &Value, base: &Path) -> Result<(GenerationRequest, String, PathBuf)> {
    let prompt = str_arg(args, "prompt").ok_or_else(|| anyhow!("missing prompt"))?.to_string();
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
    Ok((GenerationRequest { operation, prompt, inputs, options: options_from(args) }, model, output))
}

pub async fn generate(kind: GenerationKind, args: &Value) -> Result<String> {
    let base = std::env::current_dir().unwrap_or_default();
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
    let resolved = GenerationCatalog::baked()
        .resolve(&model, request.operation)
        .map_err(|e| anyhow!(e))?;
    let key = api_key(&resolved.provider)?;
    let cancel = CancellationToken::new();

    let (outcome, notes, download_auth) = match &resolved.provider {
        GenerationProvider::Fal => {
            // Known endpoints ship their schema; others are fetched and cached.
            let schema = match blazer_common::generation::bundled_parsed(&resolved.target) {
                Some(schema) => schema,
                None => FalSchemaReader::new(FalSchemaReader::default_cache_dir())
                    .get_schema(&resolved.target)
                    .await
                    .with_context(|| format!("could not read the schema of fal endpoint {}", resolved.target))?,
            };
            let input = build_fal_input(&schema, &request).map_err(|e| anyhow!(e))?;
            let mut client = FalClient::new(key);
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
            let mut client = OpenRouterClient::new(key);
            if let Ok(base) = std::env::var("BLAZER_OPENROUTER_BASE") {
                client = client.with_base(&base);
            }
            let auth = client.key_header();
            match kind {
                GenerationKind::Image => {
                    let input = build_openrouter_input(&resolved.target, &request, None).map_err(|e| anyhow!(e))?;
                    let outcome = client.generate_image(&input.body).await.map_err(|e| anyhow!(e))?;
                    (outcome, input.notes, Some(auth))
                }
                GenerationKind::Video => {
                    // Fit the request to what the model lists; without the
                    // listing the provider still validates it.
                    let caps = client
                        .video_models()
                        .await
                        .ok()
                        .and_then(|models| models.into_iter().find(|m| m.id == resolved.target));
                    let input = build_openrouter_input(&resolved.target, &request, caps.as_ref())
                        .map_err(|e| anyhow!(e))?;
                    let outcome = client.run_video(&input.body, &cancel, |_| {}).await.map_err(|e| anyhow!(e))?;
                    (outcome, input.notes, Some(auth))
                }
            }
        }
        other => bail!("no client for provider «{}»", other.as_str()),
    };

    let total = outcome.files.len();
    let mut saved = Vec::new();
    for (index, file) in outcome.files.iter().enumerate() {
        let (bytes, media_type) = match file {
            GeneratedFile::Bytes { bytes, media_type } => (bytes.clone(), media_type.clone()),
            GeneratedFile::Url { url, media_type, needs_auth } => {
                let auth = if *needs_auth { download_auth.as_deref() } else { None };
                (download(url, auth).await.map_err(|e| anyhow!(e))?, media_type.clone())
            }
        };
        let target = destination(&output, index, total, media_type.as_deref());
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let partial = target.with_file_name(format!(
            ".{}.part",
            target.file_name().and_then(|n| n.to_str()).unwrap_or("generated")
        ));
        tokio::fs::write(&partial, &bytes).await?;
        tokio::fs::rename(&partial, &target).await?;
        saved.push(format!("{} ({} KB)", target.display(), bytes.len() / 1024));
    }

    let cost = match outcome.cost_usd {
        Some(cost) => format!("${cost:.3}"),
        None => "not reported by the provider".to_string(),
    };
    Ok(format!(
        "Generated with {} ({}, {}). Saved: {}. Cost: {}.{}",
        resolved.display_name,
        resolved.provider.as_str(),
        request.operation.label(),
        saved.join(", "),
        cost,
        describe_notes(&notes)
    ))
}

#[cfg(test)]
mod tests {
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
            prepare(GenerationKind::Video, &args, base).await.map(|(r, ..)| r.operation)
        };
        let common = |extra: Value| {
            let mut v = json!({"prompt": "p", "output_path": "v.mp4"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            v
        };
        assert_eq!(op(common(json!({}))).await.unwrap(), GenerationOperation::TextToVideo);
        assert_eq!(
            op(common(json!({"first_frame": "https://x/a.png"}))).await.unwrap(),
            GenerationOperation::ImageToVideo
        );
        assert_eq!(
            op(common(json!({"reference_images": ["https://x/a.png"]}))).await.unwrap(),
            GenerationOperation::ReferenceToVideo
        );
        assert_eq!(
            op(common(json!({"video": "https://x/v.mp4"}))).await.unwrap(),
            GenerationOperation::EditVideo
        );
        assert!(op(common(json!({"last_frame": "https://x/b.png"}))).await.is_err());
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

    #[test]
    fn several_results_are_numbered_and_the_extension_follows_the_file() {
        let out = Path::new("/p/hero.png");
        assert_eq!(destination(out, 0, 1, Some("image/webp")), Path::new("/p/hero.png"));
        assert_eq!(destination(out, 1, 2, None), Path::new("/p/hero-2.png"));
        assert_eq!(destination(Path::new("/p/clip"), 0, 1, Some("video/mp4")), Path::new("/p/clip.mp4"));
    }

    #[test]
    fn the_tier_default_effort_fills_in_only_what_the_call_left_out() {
        let mut image = GenerationOptions::default();
        apply_default_effort(GenerationKind::Image, &mut image, "medium".into());
        assert_eq!(image.quality.as_deref(), Some("medium"));
        let mut asked = GenerationOptions { quality: Some("low".into()), ..Default::default() };
        apply_default_effort(GenerationKind::Image, &mut asked, "high".into());
        assert_eq!(asked.quality.as_deref(), Some("low"), "the call's own effort wins");
        let mut video = GenerationOptions::default();
        apply_default_effort(GenerationKind::Video, &mut video, "720p".into());
        assert_eq!(video.resolution.as_deref(), Some("720p"));
        assert_eq!(video.quality, None);
    }

    #[test]
    fn default_model_is_the_speed_tier_and_resolves_per_operation() {
        let tiers = GenerationTiersConfig::default();
        let family = tiers.find_by_nick_or_id(GenerationKind::Image, "bolt").unwrap().model.clone();
        let resolved = GenerationCatalog::baked().resolve(&family, GenerationOperation::EditImage).unwrap();
        assert_eq!(resolved.target, "openai/gpt-image-2.5/flare/edit");
    }
}
