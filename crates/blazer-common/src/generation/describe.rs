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
            merge(&mut options.durations, &["any (seconds)".to_string()]);
        } else {
            let numeric: Vec<String> = field.enum_values.iter().filter(|d| *d != "auto").cloned().collect();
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

pub fn tier_options(tier: &GenerationTierConfig, kind: GenerationKind) -> TierOptions {
    let catalog = GenerationCatalog::baked();
    let model = tier.model.trim();
    if let Some(family) = catalog.find(model).filter(|f| f.kind == kind) {
        let mut options = TierOptions {
            display_name: family.display_name.clone(),
            provider: family.provider.as_str().to_string(),
            operations: family.operations(),
            ..Default::default()
        };
        for endpoint in family.endpoints.values() {
            if let Some(schema) = bundled_parsed(endpoint) {
                options.known = true;
                read_schema(&mut options, kind, &schema);
            }
        }
        return options;
    }
    let bare = model.strip_prefix("fal:").unwrap_or(model);
    if let Some(schema) = bundled_parsed(bare) {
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
        display_name: model.strip_prefix("openrouter:").unwrap_or(model).to_string(),
        provider: if model.starts_with("openrouter:") { "openrouter" } else { tier.provider.as_str() }
            .to_string(),
        ..Default::default()
    }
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
        parts.push(o.operations.iter().map(|op| op_name(*op)).collect::<Vec<_>>().join(", "));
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
        parts.push(format!("duration {}", o.durations.join("|")));
    }
    if !o.aspect_ratios.is_empty() {
        parts.push(format!("shape {}", o.aspect_ratios.join("|")));
    }
    parts.join(" · ")
}

/// The prompt section for a session's start.
pub fn describe_tiers_for_prompt(tiers: &GenerationTiersConfig) -> String {
    let mut out = String::from(
        "## Generating images and video\n\
Each call costs money and the person approves it first, so pick the cheapest tier that does the job unless they ask otherwise. \
`model` takes a tier name below (bolt is used when you leave it out), a named model, a fal endpoint id or `openrouter:<model>`. \
Set the effort per call (`quality` for images, `resolution` for video) only within what the tier's model accepts; \
leave it out to use the tier's default. If the person changes a tier during this conversation, a note tells you.\n",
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
pub fn describe_tier_changes(before: &GenerationTiersConfig, after: &GenerationTiersConfig) -> Option<String> {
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
                    lines.push(format!("{label} tier {} changed: {}. Now: {}", tier.nickname, what.join("; "), tier_line(tier, kind).trim_start_matches("- ")));
                }
                None => lines.push(format!("{label} tier added: {}", tier_line(tier, kind).trim_start_matches("- "))),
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
    use crate::generation::tiers::GenerationTierId;

    #[test]
    fn the_prompt_lists_each_tier_with_what_its_model_takes() {
        let text = describe_tiers_for_prompt(&GenerationTiersConfig::default());
        assert!(text.contains("- ember (cost) → Muse Image [fal] · create, edit · no quality setting"), "{text}");
        assert!(text.contains("quality auto|low|medium|high|xhigh|max (default medium)"), "{text}");
        assert!(text.contains("- ember (cost) → Wan 3.0 [fal]"), "{text}");
        assert!(text.contains("resolution 480p|720p|1080p (default 720p)"), "{text}");
    }

    #[test]
    fn a_tier_change_becomes_a_note_naming_old_and_new() {
        let before = GenerationTiersConfig::default();
        let mut after = before.clone();
        after.image[0].model = "flare".into();
        after.image[0].default_effort = Some("low".into());
        let note = describe_tier_changes(&before, &after).unwrap();
        assert!(note.contains("model Muse Image → GPT Image 2.5 Flare"), "{note}");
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
}
