//! Translate a [`GenerationRequest`] into an OpenRouter image or video request.
//!
//! OpenRouter keeps one shape for every model (`POST /api/v1/images`,
//! `POST /api/v1/videos`), so there is nothing to discover per field. What
//! differs per model is which values it accepts; the video model listing
//! (`GET /api/v1/videos/models`) says so, and when we have it the request is
//! fitted to it the same way fal requests are fitted to a schema.

use super::request::{GenerationRequest, TranslationNotes};
use super::types::{GenerationKind, GenerationOperation, GenerationSlot};
use crate::tx;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// One modality of a video model listing, as `GET /api/v1/videos/models`
/// sends it: an object with a `type` (`{"type":"image"}`), not a bare string
/// like `/api/v1/models` uses.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenRouterModality {
    #[serde(rename = "type", default)]
    pub kind: String,
}

/// What one video model accepts, from `GET /api/v1/videos/models`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenRouterVideoModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub supported_durations: Vec<u32>,
    #[serde(default)]
    pub supported_resolutions: Vec<String>,
    #[serde(default)]
    pub supported_aspect_ratios: Vec<String>,
    /// What the model takes and produces (`{"type":"text"}`…). The generation
    /// search reads the operations off these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modalities: Vec<OpenRouterModality>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modalities: Vec<OpenRouterModality>,
    /// OpenRouter's prices per SKU (`video_output_seconds_720p` is dollars per
    /// second at 720p). Strings, as OpenRouter sends them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pricing_skus: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenRouterInput {
    pub body: Value,
    pub notes: TranslationNotes,
}

fn image_ref(url: &str) -> Value {
    json!({ "type": "image_url", "image_url": { "url": url } })
}

fn frame(url: &str, frame_type: &str) -> Value {
    json!({ "type": "image_url", "image_url": { "url": url }, "frame_type": frame_type })
}

/// Slots this API has no place for, by kind.
fn unsupported_slots(kind: GenerationKind) -> &'static [GenerationSlot] {
    match kind {
        GenerationKind::Image => &[
            GenerationSlot::Start,
            GenerationSlot::End,
            GenerationSlot::RefVid,
            GenerationSlot::RefAud,
            GenerationSlot::Lipsync,
            GenerationSlot::Elements,
            GenerationSlot::Continue,
            GenerationSlot::Video,
        ],
        GenerationKind::Video => &[
            GenerationSlot::Src,
            GenerationSlot::RefVid,
            GenerationSlot::RefAud,
            GenerationSlot::Lipsync,
            GenerationSlot::Elements,
            GenerationSlot::Continue,
            GenerationSlot::Video,
        ],
    }
}

pub fn build_openrouter_input(
    model: &str,
    request: &GenerationRequest,
    video_model: Option<&OpenRouterVideoModel>,
) -> Result<OpenRouterInput, String> {
    let kind = request.kind();
    if request.operation == GenerationOperation::EditVideo {
        return Err(tx!(
            "OpenRouter does not offer editing an existing video; use a fal model for that",
            "OpenRouter no ofrece editar un vídeo existente; usa un modelo de fal para eso"
        ));
    }
    if request.operation == GenerationOperation::ContinueVideo {
        return Err(tx!(
            "OpenRouter does not offer continuing an existing video; use a fal model for that",
            "OpenRouter no ofrece continuar un vídeo existente; usa un modelo de fal para eso"
        ));
    }
    let mut body = Map::new();
    let mut notes = TranslationNotes::default();
    body.insert("model".into(), json!(model));
    body.insert("prompt".into(), json!(request.prompt));

    for slot in unsupported_slots(kind) {
        let urls = request.input(*slot);
        if !urls.is_empty() {
            notes.dropped.push(format!(
                "{} ({}): OpenRouter no lo admite aquí",
                slot.name(),
                urls.len()
            ));
        }
    }

    let o = &request.options;
    match kind {
        GenerationKind::Image => {
            let src = request.input(GenerationSlot::Src);
            if request.operation == GenerationOperation::EditImage && src.is_empty() {
                return Err(tx!(
                    "missing to edit: {}",
                    "falta para editar: {}",
                    GenerationSlot::Src.name()
                ));
            }
            let references: Vec<Value> = src
                .iter()
                .chain(request.input(GenerationSlot::RefImg))
                .map(|url| image_ref(url))
                .collect();
            if !references.is_empty() {
                body.insert("input_references".into(), Value::Array(references));
            }
            if let Some(ratio) = &o.aspect_ratio {
                body.insert("aspect_ratio".into(), json!(ratio));
            }
            if let Some(resolution) = &o.resolution {
                body.insert("resolution".into(), json!(resolution));
            }
            if let Some(quality) = &o.quality {
                body.insert("quality".into(), json!(quality));
            }
            if let Some(count) = o.count {
                body.insert("n".into(), json!(count));
            }
            if let Some(format) = &o.output_format {
                body.insert("output_format".into(), json!(format));
            }
            if let Some(background) = &o.background {
                body.insert("background".into(), json!(background));
            }
            if o.duration_secs.is_some() {
                notes.dropped.push("duración: una imagen no tiene".into());
            }
        }
        GenerationKind::Video => {
            let mut frames = Vec::new();
            if let Some(first) = request.input(GenerationSlot::Start).first() {
                frames.push(frame(first, "first_frame"));
            }
            if let Some(last) = request.input(GenerationSlot::End).first() {
                frames.push(frame(last, "last_frame"));
            }
            if !frames.is_empty() {
                body.insert("frame_images".into(), Value::Array(frames));
            }
            let references: Vec<Value> = request
                .input(GenerationSlot::RefImg)
                .iter()
                .map(|url| image_ref(url))
                .collect();
            if !references.is_empty() {
                body.insert("input_references".into(), Value::Array(references));
            }

            if let Some(secs) = o.duration_secs {
                let offered = video_model
                    .map(|m| m.supported_durations.as_slice())
                    .unwrap_or(&[]);
                let chosen = offered
                    .iter()
                    .copied()
                    .min_by_key(|d| (d.abs_diff(secs), std::cmp::Reverse(*d)))
                    .unwrap_or(secs);
                if chosen != secs {
                    notes.adjusted.push(format!(
                        "duración {secs} s → {chosen} s (la más cercana que admite)"
                    ));
                }
                body.insert("duration".into(), json!(chosen));
            }
            if let Some(resolution) = &o.resolution {
                let offered = video_model
                    .map(|m| m.supported_resolutions.clone())
                    .unwrap_or_default();
                let chosen = if offered.is_empty() {
                    resolution.to_ascii_lowercase()
                } else if let Some(exact) =
                    offered.iter().find(|r| r.eq_ignore_ascii_case(resolution))
                {
                    exact.clone()
                } else {
                    let near = super::fal_input::resolution_height(resolution).and_then(|h| {
                        super::fal_input::nearest(&offered, h, super::fal_input::resolution_height)
                    });
                    match near {
                        Some(choice) => {
                            notes.adjusted.push(format!(
                                "resolución {resolution} → {choice} (la más cercana que admite)"
                            ));
                            choice.clone()
                        }
                        None => resolution.clone(),
                    }
                };
                body.insert("resolution".into(), json!(chosen));
            }
            if let Some(ratio) = &o.aspect_ratio {
                let offered = video_model
                    .map(|m| m.supported_aspect_ratios.as_slice())
                    .unwrap_or(&[]);
                if offered.is_empty() || offered.iter().any(|r| r == ratio) {
                    body.insert("aspect_ratio".into(), json!(ratio));
                } else {
                    notes.dropped.push(format!(
                        "proporción {ratio} (este modelo acepta: {})",
                        offered.join(", ")
                    ));
                }
            }
            if let Some(audio) = o.audio {
                body.insert("generate_audio".into(), json!(audio));
            }
            if o.count.is_some() {
                notes.dropped.push("número de vídeos: se genera uno".into());
            }
        }
    }
    if let Some(seed) = o.seed {
        body.insert("seed".into(), json!(seed));
    }
    if o.negative_prompt.is_some() {
        notes
            .dropped
            .push("prompt negativo: OpenRouter no lo admite".into());
    }

    Ok(OpenRouterInput {
        body: Value::Object(body),
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::request::GenerationOptions;
    use std::collections::BTreeMap;

    fn request(
        operation: GenerationOperation,
        inputs: &[(GenerationSlot, &[&str])],
        options: GenerationOptions,
    ) -> GenerationRequest {
        let mut map = BTreeMap::new();
        for (slot, urls) in inputs {
            map.insert(*slot, urls.iter().map(|u| u.to_string()).collect());
        }
        GenerationRequest {
            operation,
            prompt: "a lighthouse at dusk".into(),
            inputs: map,
            options,
        }
    }

    fn veo() -> OpenRouterVideoModel {
        OpenRouterVideoModel {
            id: "google/veo-3.1".into(),
            supported_durations: vec![4, 6, 8],
            supported_resolutions: vec!["720p".into(), "1080p".into()],
            supported_aspect_ratios: vec!["16:9".into(), "9:16".into(), "1:1".into()],
            ..Default::default()
        }
    }

    #[test]
    fn an_image_edit_sends_the_image_then_the_references_as_input_references() {
        let input = build_openrouter_input(
            "openai/gpt-image-2",
            &request(
                GenerationOperation::EditImage,
                &[
                    (GenerationSlot::Src, &["https://x/src.png"]),
                    (GenerationSlot::RefImg, &["https://x/ref.png"]),
                ],
                GenerationOptions {
                    aspect_ratio: Some("16:9".into()),
                    quality: Some("high".into()),
                    count: Some(2),
                    ..Default::default()
                },
            ),
            None,
        )
        .unwrap();
        assert_eq!(input.body["model"], "openai/gpt-image-2");
        assert_eq!(input.body["prompt"], "a lighthouse at dusk");
        assert_eq!(
            input.body["input_references"],
            json!([
                image_ref("https://x/src.png"),
                image_ref("https://x/ref.png")
            ])
        );
        assert_eq!(input.body["aspect_ratio"], "16:9");
        assert_eq!(input.body["quality"], "high");
        assert_eq!(input.body["n"], 2);
    }

    #[test]
    fn an_image_edit_without_the_image_is_refused() {
        let error = build_openrouter_input(
            "openai/gpt-image-2",
            &request(
                GenerationOperation::EditImage,
                &[],
                GenerationOptions::default(),
            ),
            None,
        )
        .unwrap_err();
        assert!(error.contains("Imagen a editar"), "{error}");
    }

    #[test]
    fn first_and_last_frames_become_frame_images() {
        let input = build_openrouter_input(
            "google/veo-3.1",
            &request(
                GenerationOperation::ImageToVideo,
                &[
                    (GenerationSlot::Start, &["https://x/a.png"]),
                    (GenerationSlot::End, &["https://x/b.png"]),
                ],
                GenerationOptions {
                    duration_secs: Some(6),
                    resolution: Some("1080P".into()),
                    audio: Some(false),
                    ..Default::default()
                },
            ),
            Some(&veo()),
        )
        .unwrap();
        assert_eq!(
            input.body["frame_images"],
            json!([
                frame("https://x/a.png", "first_frame"),
                frame("https://x/b.png", "last_frame")
            ])
        );
        assert_eq!(input.body["duration"], 6);
        assert_eq!(input.body["resolution"], "1080p");
        assert_eq!(input.body["generate_audio"], false);
        assert!(input.notes.is_empty(), "{:?}", input.notes);
    }

    #[test]
    fn a_duration_the_model_does_not_offer_is_rounded_and_said() {
        let input = build_openrouter_input(
            "google/veo-3.1",
            &request(
                GenerationOperation::TextToVideo,
                &[],
                GenerationOptions {
                    duration_secs: Some(5),
                    resolution: Some("4k".into()),
                    ..Default::default()
                },
            ),
            Some(&veo()),
        )
        .unwrap();
        assert_eq!(input.body["duration"], 6);
        assert_eq!(input.body["resolution"], "1080p");
        assert_eq!(input.notes.adjusted.len(), 2, "{:?}", input.notes);
    }

    #[test]
    fn reference_images_for_video_are_input_references() {
        let input = build_openrouter_input(
            "alibaba/wan-2.7",
            &request(
                GenerationOperation::ReferenceToVideo,
                &[
                    (GenerationSlot::RefImg, &["https://x/style.png"]),
                    (GenerationSlot::RefAud, &["https://x/song.mp3"]),
                ],
                GenerationOptions::default(),
            ),
            None,
        )
        .unwrap();
        assert_eq!(
            input.body["input_references"],
            json!([image_ref("https://x/style.png")])
        );
        assert_eq!(input.notes.dropped.len(), 1, "{:?}", input.notes);
    }

    #[test]
    fn video_editing_is_not_offered_by_this_api() {
        let error = build_openrouter_input(
            "google/veo-3.1",
            &request(
                GenerationOperation::EditVideo,
                &[(GenerationSlot::Video, &["https://x/clip.mp4"])],
                GenerationOptions::default(),
            ),
            None,
        )
        .unwrap_err();
        assert!(error.contains("OpenRouter"), "{error}");
    }

    #[test]
    fn a_refusal_of_openrouter_is_said_in_the_persons_language() {
        let english = crate::lang::with_spanish(false, || {
            build_openrouter_input(
                "google/veo-3.1",
                &request(
                    GenerationOperation::ContinueVideo,
                    &[],
                    GenerationOptions::default(),
                ),
                None,
            )
            .unwrap_err()
        });
        assert!(
            english.starts_with("OpenRouter does not offer continuing"),
            "{english}"
        );
        let missing = crate::lang::with_spanish(false, || {
            build_openrouter_input(
                "openai/gpt-image-2",
                &request(
                    GenerationOperation::EditImage,
                    &[],
                    GenerationOptions::default(),
                ),
                None,
            )
            .unwrap_err()
        });
        assert_eq!(missing, "missing to edit: Image to edit");
    }
}
