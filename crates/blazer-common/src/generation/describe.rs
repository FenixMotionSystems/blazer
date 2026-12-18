//! What each generation tier is and accepts, said for the agent.
//!
//! A session starts with this in the prompt, so the agent can pick a tier
//! and set the effort per call within what that model takes. When the person
//! changes a tier mid-session, the prompt stays (a new prefix would throw the
//! cache away) and the change arrives as a note built here.

use super::bundled::bundled_parsed;
use super::catalog::GenerationCatalog;
use super::schema::ExtractedFalSchema;
use super::tiers::{GenerationTierConfig, GenerationTiersConfig};
use super::types::{GenerationKind, GenerationOperation, GenerationProvider};

/// What one tier's model accepts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TierOptions {
    pub display_name: String,
    pub provider: String,
    pub operations: Vec<GenerationOperation>,
    /// Image: `quality` values. Video: `resolution` values. Empty: none.
    pub efforts: Vec<String>,
    pub durations: Vec<String>,
    /// What the model makes when the call does not say how long.
    pub default_duration: Option<u32>,
    pub aspect_ratios: Vec<String>,
    /// False when nothing could be read (OpenRouter, unknown endpoint).
    pub known: bool,
}

fn op_name(op: GenerationOperation) -> &'static str {
    match op {
        GenerationOperation::CreateImage => "create",
        GenerationOperation::EditImage => "edit",
        GenerationOperation::TextToVideo => "text→video",
        GenerationOperation::ImageToVideo => "frames→video",
        GenerationOperation::ReferenceToVideo => "references→video",
        GenerationOperation::EditVideo => "edit video",
        GenerationOperation::ContinueVideo => "continue video",
    }
}

fn merge(into: &mut Vec<String>, values: &[String]) {
    for value in values {
        if !into.contains(value) {
            into.push(value.clone());
        }
    }
}

fn read_schema(options: &mut TierOptions, kind: GenerationKind, schema: &ExtractedFalSchema) {
    let effort_field = match kind {
        GenerationKind::Image => "quality",
        GenerationKind::Video => "resolution",
    };
    if let Some(field) = schema.properties.get(effort_field) {
        merge(&mut options.efforts, &field.enum_values);
    }
    if let Some(field) = schema.properties.get("duration") {
        if field.enum_values.is_empty() {
            // A range of whole seconds is a list to choose from: the card
            // showed no length at all for a model that charges by the second.
            let seconds = match (field.minimum, field.maximum) {
                (Some(min), Some(max)) if min >= 1.0 && max >= min && max - min <= 60.0 => {
                    (min.ceil() as u32..=max as u32)
                        .map(|s| s.to_string())
                        .collect()
                }
                _ => vec!["any (seconds)".to_string()],
            };
            merge(&mut options.durations, &seconds);
            options.default_duration = options.default_duration.or_else(|| {
                let default = field.default_value.as_ref()?.as_u64()?;
                u32::try_from(default).ok()
            });
        } else {
            let numeric: Vec<String> = field
                .enum_values
                .iter()
                .filter(|d| *d != "auto")
                .cloned()
                .collect();
            merge(&mut options.durations, &numeric);
        }
    }
    if let Some(field) = schema.properties.get("aspect_ratio") {
        if field.enum_values.is_empty() {
            merge(&mut options.aspect_ratios, &["any".to_string()]);
        } else {
            merge(&mut options.aspect_ratios, &field.enum_values);
        }
    } else if schema.properties.contains_key("image_size") {
        merge(
            &mut options.aspect_ratios,
            &["1:1", "4:3", "3:4", "16:9", "9:16"].map(String::from),
        );
    }
}

/// One switch particular to a model, as its schema declares it.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelOption {
    /// The field's name in fal's schema (`enable_thinking`).
    pub name: String,
    /// The name as a person reads it («Enable thinking»).
    pub label: String,
    pub description: Option<String>,
    /// Yes/no, instead of a list of named choices.
    pub boolean: bool,
    /// The named choices (empty for a yes/no).
    pub choices: Vec<String>,
    /// What the model does when the switch is left alone.
    pub default: Option<String>,
}

/// Fields the tool owns (they have their own arguments and rows on the card) or
/// that a person should not flip from a card: files, safety, plumbing.
const NOT_SWITCHES: &[&str] = &[
    "prompt",
    "duration",
    "resolution",
    "aspect_ratio",
    "image_size",
    "quality",
    "num_images",
    "num_videos",
    "seed",
    "negative_prompt",
    "output_format",
    "svg_model",
    "enable_safety_checker",
    "safety_tolerance",
    "sync_mode",
    "webhook_url",
];

fn humanize(name: &str) -> String {
    // «enable_thinking» reads «Thinking»: the card says on or off beside it.
    let name = name
        .strip_prefix("enable_")
        .or_else(|| name.strip_prefix("generate_"))
        .unwrap_or(name);
    let spaced = name.replace('_', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// The yes/no and pick-one switches `model` offers beyond what the card already
/// has (audio, thinking, prompt expansion…), read from the bundled schema of
/// its endpoint. Empty when nothing is known about the model.
pub fn model_extra_options(model: &str, kind: GenerationKind) -> Vec<ModelOption> {
    let catalog = GenerationCatalog::load();
    let model = model.trim();
    let bare = model.strip_prefix("fal:").unwrap_or(model);
    let endpoints: Vec<String> = match catalog.find_for(bare, kind) {
        Some(family) => family.endpoints.values().cloned().collect(),
        None if bare.contains('/') => vec![bare.to_string()],
        None => Vec::new(),
    };
    let mut out: Vec<ModelOption> = Vec::new();
    for endpoint in endpoints {
        let Some(schema) = bundled_parsed(&endpoint) else {
            continue;
        };
        for (name, info) in &schema.properties {
            let lower = name.to_ascii_lowercase();
            if NOT_SWITCHES.contains(&lower.as_str())
                || lower.ends_with("_url")
                || lower.ends_with("_urls")
                || out.iter().any(|o| o.name == *name)
            {
                continue;
            }
            let boolean = info.type_name.as_deref() == Some("boolean");
            if !boolean && info.enum_values.is_empty() {
                continue;
            }
            let default = info.default_value.as_ref().map(|v| match v {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            });
            out.push(ModelOption {
                name: name.clone(),
                label: humanize(name),
                description: info.description.clone(),
                boolean,
                choices: if boolean {
                    Vec::new()
                } else {
                    info.enum_values.clone()
                },
                default,
            });
        }
    }
    out
}

pub fn tier_options(tier: &GenerationTierConfig, kind: GenerationKind) -> TierOptions {
    model_options(&tier.model, kind, tier.provider.as_str())
}

/// What `model` accepts, by name: a family ("muse"), a fal endpoint id or an
/// `openrouter:` id. `provider_hint` names the provider when nothing else does.
pub fn model_options(model: &str, kind: GenerationKind, provider_hint: &str) -> TierOptions {
    model_options_in(
        &GenerationCatalog::load(),
        model,
        kind,
        provider_hint,
        &super::schema::FalSchemaReader::default_cache_dir(),
    )
}

/// `model_options` with the catalog and the folder of downloaded schemas
/// given. A model added by its fal id has no bundled schema: what it accepts
/// is the schema cached next to `generation-models.json`, which is what
/// `schema_cache` points at.
pub fn model_options_in(
    catalog: &GenerationCatalog,
    model: &str,
    kind: GenerationKind,
    provider_hint: &str,
    schema_cache: &std::path::Path,
) -> TierOptions {
    let model = model.trim();
    if let Some(family) = catalog.find_for(model, kind) {
        let mut options = TierOptions {
            display_name: family.display_name.clone(),
            provider: family.provider.as_str().to_string(),
            operations: family.operations(),
            ..Default::default()
        };
        for endpoint in family.endpoints.values() {
            if let Some(schema) = schema_for(endpoint, schema_cache) {
                options.known = true;
                read_schema(&mut options, kind, &schema);
            }
        }
        return options;
    }
    let bare = model.strip_prefix("fal:").unwrap_or(model);
    if let Some(schema) = schema_for(bare, schema_cache) {
        let mut options = TierOptions {
            display_name: bare.to_string(),
            provider: GenerationProvider::Fal.as_str().to_string(),
            known: true,
            ..Default::default()
        };
        read_schema(&mut options, kind, &schema);
        return options;
    }
    TierOptions {
        display_name: model
            .strip_prefix("openrouter:")
            .unwrap_or(model)
            .to_string(),
        provider: if model.starts_with("openrouter:") {
            "openrouter"
        } else {
            provider_hint
        }
        .to_string(),
        ..Default::default()
    }
}

/// An endpoint's schema: the one that ships inside Blazer, or — for a model
/// added by its fal id — the one the import cached next to the JSON.
fn schema_for(endpoint: &str, schema_cache: &std::path::Path) -> Option<ExtractedFalSchema> {
    bundled_parsed(endpoint).or_else(|| {
        super::schema::FalSchemaReader::new(schema_cache)
            .cached_text(endpoint)
            .and_then(|text| super::schema::FalSchemaReader::parse_schema_str(&text).ok())
    })
}

fn tier_line(tier: &GenerationTierConfig, kind: GenerationKind) -> String {
    let o = tier_options(tier, kind);
    let effort_name = match kind {
        GenerationKind::Image => "quality",
        GenerationKind::Video => "resolution",
    };
    let mut parts = vec![format!(
        "- {} ({}) → {} [{}]",
        tier.nickname.to_lowercase(),
        tier.id.id_str(),
        o.display_name,
        o.provider
    )];
    if !o.known {
        parts.push("options checked by the provider when called".into());
        return parts.join(" · ");
    }
    if !o.operations.is_empty() {
        parts.push(
            o.operations
                .iter()
                .map(|op| op_name(*op))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if o.efforts.is_empty() {
        parts.push(format!("no {effort_name} setting"));
    } else {
        let default = tier
            .default_effort
            .as_deref()
            .map(|d| format!(" (default {d})"))
            .unwrap_or_default();
        parts.push(format!("{effort_name} {}{default}", o.efforts.join("|")));
    }
    if !o.durations.is_empty() {
        parts.push(format!("duration {}", durations_in_words(&o.durations)));
    }
    if !o.aspect_ratios.is_empty() {
        parts.push(format!("shape {}", o.aspect_ratios.join("|")));
    }
    parts.join(" · ")
}

/// `4-30 (seconds)` for a run of whole seconds; the list as it is otherwise.
fn durations_in_words(durations: &[String]) -> String {
    let seconds: Vec<u32> = durations.iter().filter_map(|d| d.parse().ok()).collect();
    match (seconds.first(), seconds.last()) {
        (Some(first), Some(last))
            if seconds.len() == durations.len()
                && seconds.len() > 3
                && seconds.windows(2).all(|pair| pair[1] == pair[0] + 1) =>
        {
            format!("{first}-{last} (seconds)")
        }
        _ => durations.join("|"),
    }
}

/// The prompt section for a session's start.
pub fn describe_tiers_for_prompt(tiers: &GenerationTiersConfig) -> String {
    let mut out = String::from(
        "## Generating images and video\n\
Each call costs money and the person approves it first, so pick the cheapest tier that does the job unless they ask otherwise. \
`model` takes a tier name below (bolt is used when you leave it out), a named model, a fal endpoint id or `openrouter:<model>`. \
Set the effort per call (`quality` for images, `resolution` for video) only within what the tier's model accepts; \
leave it out to use the tier's default. If the person changes a tier during this conversation, a note tells you.\n\
When the tiers and named models do not cover what the person asks, or she asks what is out there, `find_generation_models` searches the fal and OpenRouter catalogs (free, read-only, no approval): propose 2-3 of its results with their prices and why before generating.\n\
To change a picture pass its file path as `image`; to borrow style, subject or layout pass paths or https URLs as `references` \
(video: `reference_images`; to continue a clip from its last frame pass it as `continue_from`, and the prompt says only what happens next). A picture attached to a message is listed with its path at the end of that message; one the person \
names (\"the screenshot called …\") you find with glob. Look at it first so your prompt matches what it shows.\n",
    );
    out.push_str("Image tiers:\n");
    for tier in &tiers.image {
        out.push_str(&tier_line(tier, GenerationKind::Image));
        out.push('\n');
    }
    out.push_str("Video tiers:\n");
    for tier in &tiers.video {
        out.push_str(&tier_line(tier, GenerationKind::Video));
        out.push('\n');
    }
    out
}

/// The note for a mid-session change, or `None` if nothing the agent uses
/// changed.
pub fn describe_tier_changes(
    before: &GenerationTiersConfig,
    after: &GenerationTiersConfig,
) -> Option<String> {
    let mut lines = Vec::new();
    for (kind, label, old, new) in [
        (GenerationKind::Image, "Image", &before.image, &after.image),
        (GenerationKind::Video, "Video", &before.video, &after.video),
    ] {
        for tier in new {
            match old.iter().find(|t| t.id == tier.id) {
                Some(prev) if prev == tier => {}
                Some(prev) => {
                    let mut what = Vec::new();
                    if prev.model != tier.model {
                        what.push(format!(
                            "model {} → {}",
                            tier_options(prev, kind).display_name,
                            tier_options(tier, kind).display_name
                        ));
                    }
                    if prev.default_effort != tier.default_effort {
                        what.push(format!(
                            "default effort {} → {}",
                            prev.default_effort.as_deref().unwrap_or("none"),
                            tier.default_effort.as_deref().unwrap_or("none")
                        ));
                    }
                    if prev.nickname != tier.nickname {
                        what.push(format!("renamed {} → {}", prev.nickname, tier.nickname));
                    }
                    lines.push(format!(
                        "{label} tier {} changed: {}. Now: {}",
                        tier.nickname,
                        what.join("; "),
                        tier_line(tier, kind).trim_start_matches("- ")
                    ));
                }
                None => lines.push(format!(
                    "{label} tier added: {}",
                    tier_line(tier, kind).trim_start_matches("- ")
                )),
            }
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(format!(
            "[System note: the person changed the generation tiers; this replaces what the prompt says for them.\n{}]",
            lines.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The point of adding a model by its fal id: the tier modal offers the
    // qualities fal publishes for it, read from the schema cached next to the
    // JSON, exactly as a bundled model does.
    #[test]
    fn a_model_added_from_fal_offers_the_qualities_of_its_cached_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(
            &path,
            r#"{"families": [{
                "id": "microsoft/mai-image-2.7",
                "display_name": "Mai Image 2.7",
                "provider": "fal",
                "kind": "image",
                "endpoints": {
                    "create_image": "microsoft/mai-image-2.7/text-to-image",
                    "edit_image": "microsoft/mai-image-2.7/edit"
                }
            }]}"#,
        )
        .unwrap();
        let cache = dir.path().join("generation-schemas");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(
            cache.join("microsoft__mai-image-2.7__text-to-image.json"),
            include_str!(
                "../../fixtures/fal_schemas/openai__gpt-image-2.6__flare__text-to-image.json"
            ),
        )
        .unwrap();

        let catalog = GenerationCatalog::load_from(&path);
        let options = model_options_in(
            &catalog,
            "microsoft/mai-image-2.7",
            GenerationKind::Image,
            "fal",
            &cache,
        );

        assert!(
            options.known,
            "a cached schema is a known schema: {options:?}"
        );
        assert!(
            options.efforts.contains(&"xhigh".to_string()),
            "the qualities come from the cached schema: {:?}",
            options.efforts
        );
        assert_eq!(options.display_name, "Mai Image 2.7");
    }

    #[test]
    fn wans_own_switches_are_listed_and_the_ones_the_card_owns_are_not() {
        let options = model_extra_options("wan", GenerationKind::Video);
        let names: Vec<&str> = options.iter().map(|o| o.name.as_str()).collect();
        assert!(names.contains(&"enable_thinking"), "{names:?}");
        assert!(
            names.contains(&"enable_prompt_expansion") && names.contains(&"audio"),
            "{names:?}"
        );
        for owned in [
            "prompt",
            "resolution",
            "aspect_ratio",
            "duration",
            "seed",
            "enable_safety_checker",
        ] {
            assert!(
                !names.contains(&owned),
                "{owned} has its own place: {names:?}"
            );
        }
        let thinking = options
            .iter()
            .find(|o| o.name == "enable_thinking")
            .unwrap();
        assert!(thinking.boolean && thinking.choices.is_empty());
        assert_eq!(thinking.default.as_deref(), Some("false"));
        assert_eq!(thinking.label, "Thinking");
        assert_eq!(
            names.iter().filter(|n| **n == "enable_thinking").count(),
            1,
            "text and reference share it: listed once"
        );
    }

    #[test]
    fn a_model_nothing_is_known_about_has_no_switches() {
        assert!(model_extra_options("openrouter:some/model", GenerationKind::Video).is_empty());
        assert!(model_extra_options("not-a-model", GenerationKind::Image).is_empty());
    }
    use crate::generation::tiers::GenerationTierId;

    #[test]
    fn the_prompt_lists_each_tier_with_what_its_model_takes() {
        let text = describe_tiers_for_prompt(&GenerationTiersConfig::default());
        assert!(
            text.contains(
                "- ember (cost) → Muse Image 2 [fal] · create, edit · no quality setting"
            ),
            "{text}"
        );
        assert!(
            text.contains("quality auto|low|medium|high|xhigh|max (default medium)"),
            "{text}"
        );
        assert!(
            text.contains("- ember (cost) → Muse Video 2 [fal]"),
            "{text}"
        );
        assert!(text.contains("duration 4-30 (seconds)"), "{text}");
        assert!(
            text.contains("resolution 480p|720p|1080p|4k (default 720p)"),
            "{text}"
        );
    }

    #[test]
    fn a_tier_change_becomes_a_note_naming_old_and_new() {
        let before = GenerationTiersConfig::default();
        let mut after = before.clone();
        after.image[0].model = "flare".into();
        after.image[0].default_effort = Some("low".into());
        let note = describe_tier_changes(&before, &after).unwrap();
        assert!(
            note.contains("model Muse Image 2 → GPT Image 2.6 Flare"),
            "{note}"
        );
        assert!(note.contains("default effort none → low"), "{note}");
        assert!(describe_tier_changes(&before, &before).is_none());
    }

    #[test]
    fn an_unknown_model_is_listed_without_guessing_its_options() {
        let tier = GenerationTierConfig::new(
            GenerationTierId::Cost,
            GenerationProvider::OpenRouter,
            "openrouter:google/veo-3.1",
            None,
        );
        let line = tier_line(&tier, GenerationKind::Video);
        assert!(line.contains("google/veo-3.1 [openrouter]"), "{line}");
        assert!(line.contains("checked by the provider"), "{line}");
    }

    #[test]
    fn a_file_with_only_image_tiers_keeps_the_default_video_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation.json");
        std::fs::write(
            &path,
            r#"{"image":[{"id":"cost","nickname":"Ember","axis":"coste","provider":"fal","model":"flare"}]}"#,
        )
        .unwrap();
        let tiers = GenerationTiersConfig::load_from(&path);
        assert_eq!(tiers.image.len(), 1);
        assert_eq!(tiers.image[0].model, "flare");
        assert_eq!(tiers.video, GenerationTiersConfig::default().video);
    }

    #[test]
    fn the_guide_says_how_to_hand_a_picture_to_the_tool() {
        let text = describe_tiers_for_prompt(&GenerationTiersConfig::default());
        assert!(
            text.contains("`references`") && text.contains("`image`"),
            "{text}"
        );
        assert!(text.contains("listed with its path"), "{text}");
    }

    /// Lote 246: the guide points at the catalog search for what the tiers do
    /// not cover, and asks for a proposal with prices before generating.
    #[test]
    fn the_guide_points_at_the_catalog_search_for_what_the_tiers_do_not_cover() {
        let text = describe_tiers_for_prompt(&GenerationTiersConfig::default());
        assert!(text.contains("find_generation_models"), "{text}");
        assert!(text.contains("2-3"), "{text}");
        assert!(text.contains("read-only"), "{text}");
    }
}
