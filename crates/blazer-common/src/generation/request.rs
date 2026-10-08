//! What a generation call asks for, in Blazer's own terms.
//!
//! Every provider names things differently (fal's `start_image_url` /
//! `first_frame_url` / `image_url`; OpenRouter's `frame_images`), types them
//! differently (`5`, `"5"`, `"8s"`) and spells values differently (`720p`,
//! `768P`; `16:9`, `landscape_16_9`). The tools speak this one shape, and each
//! provider adapter translates it for the endpoint at hand.

use super::types::{GenerationKind, GenerationOperation, GenerationSlot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Options common to image and video. Each is optional: what is left out the
/// endpoint decides with its own default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GenerationOptions {
    /// Video length in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u32>,
    /// As people say it: "720p", "1080p", "4k", "2K".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    /// "16:9", "9:16", "1:1", "4:3"…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<String>,
    /// Image effort: "low", "medium", "high"…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    /// Generate an audio track with the video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    /// How many images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// "png", "jpeg", "webp".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_format: Option<String>,
    /// "transparent", "opaque", "auto".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// Switches particular to the chosen model, by the name its schema gives
    /// them (`enable_thinking`, `enable_prompt_expansion`…). Applied only where
    /// the model has the field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_options: BTreeMap<String, serde_json::Value>,
}

/// One generation call, provider-agnostic.
///
/// `inputs` holds media already made reachable by the provider: an
/// `https://` URL or a `data:` URI. Turning a local path or a chat attachment
/// into one of those is the caller's job, because only the caller can read
/// the person's files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationRequest {
    pub operation: GenerationOperation,
    pub prompt: String,
    #[serde(default)]
    pub inputs: BTreeMap<GenerationSlot, Vec<String>>,
    #[serde(default)]
    pub options: GenerationOptions,
}

impl GenerationRequest {
    pub fn kind(&self) -> GenerationKind {
        self.operation.kind()
    }

    pub fn input(&self, slot: GenerationSlot) -> &[String] {
        self.inputs.get(&slot).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// What an adapter could not carry over, said in the person's terms so the
/// approval card and the tool result can show it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TranslationNotes {
    /// Inputs or options the endpoint does not accept, dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<String>,
    /// Values the endpoint does not offer, replaced by the nearest it does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adjusted: Vec<String>,
}

impl TranslationNotes {
    pub fn is_empty(&self) -> bool {
        self.dropped.is_empty() && self.adjusted.is_empty()
    }
}
