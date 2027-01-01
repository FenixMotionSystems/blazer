//! Translate a [`GenerationRequest`] into the input of one fal endpoint,
//! guided by that endpoint's own schema.
//!
//! fal publishes an OpenAPI schema per endpoint, and no two agree: the first
//! frame is `start_image_url`, `first_frame_url` or `image_url`; a duration is
//! `5`, `"5"` or `"8s"`; a resolution is `720p` or `768P`; a shape is `16:9` or
//! `landscape_16_9`. A hand-written table per model went stale the day it was
//! written (and sent labels like "Cuadrado 1:1" as values). Reading the schema
//! works for every endpoint, including ones that do not exist yet.

use super::request::{GenerationRequest, TranslationNotes};
use super::schema::ExtractedFalSchema;
use super::types::GenerationSlot;
use crate::tx;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// The input body for the endpoint, and what could not be carried over.
#[derive(Debug, Clone, PartialEq)]
pub struct FalInput {
    pub body: Value,
    pub notes: TranslationNotes,
}

/// Where each slot can live, most specific name first. The first one the
/// endpoint has wins.
fn slot_fields(slot: GenerationSlot) -> &'static [&'static str] {
    match slot {
        GenerationSlot::Start => &["start_image_url", "first_frame_url", "image_url"],
        GenerationSlot::End => &["end_image_url", "last_frame_url"],
        GenerationSlot::Src => &["image_urls", "image_url"],
        GenerationSlot::RefImg => &["reference_image_urls", "image_urls"],
        GenerationSlot::RefVid => &["reference_video_urls", "video_urls"],
        GenerationSlot::RefAud => &["reference_audio_urls", "audio_urls"],
        GenerationSlot::Lipsync => &["target_audio_url"],
        // Muse Video 2 takes the clip to edit as a list, like Muse Image does
        // with the picture.
        GenerationSlot::Video => &["video_url", "video_urls"],
        // The clip to continue is a single URL field. It is NOT offered
        // `video_urls` as well: an edit endpoint's list must not silently take
        // a clip that was meant to be continued.
        GenerationSlot::Continue => &["video_url"],
        // fal's `elements` are structured objects (frontal image, references,
        // per-element prompts), not a list of URLs. Filling them from a URL
        // would be a guess, so they are not filled at all.
        GenerationSlot::Elements => &[],
    }
}

fn slot_for_field(field: &str) -> Option<GenerationSlot> {
    GenerationSlot::all()
        .iter()
        .copied()
        .find(|slot| slot_fields(*slot).contains(&field))
}

/// Every slot that can fill `field`: a list field takes the image to edit or
/// the references, whichever the call gave.
fn slots_for_field<'a>(field: &'a str) -> impl Iterator<Item = GenerationSlot> + 'a {
    GenerationSlot::all()
        .iter()
        .copied()
        .filter(move |slot| slot_fields(*slot).contains(&field))
}

/// Whether the endpoint's schema has a field that carries `slot`.
pub fn schema_takes_slot(schema: &ExtractedFalSchema, slot: GenerationSlot) -> bool {
    slot_fields(slot)
        .iter()
        .any(|field| schema.properties.contains_key(*field))
}

/// The slots of `inputs` an endpoint has no field for, with how many files
/// each carries: what a call sent there as is would lose. Empty when the
/// endpoint's schema is not known — nobody can promise what an unread schema
/// takes.
pub fn dropped_slots(
    endpoint: &str,
    inputs: &BTreeMap<GenerationSlot, Vec<String>>,
) -> Vec<(GenerationSlot, usize)> {
    let Some(schema) = super::schema::endpoint_schema(endpoint) else {
        return Vec::new();
    };
    inputs
        .iter()
        .filter(|(slot, values)| !values.is_empty() && !schema_takes_slot(&schema, **slot))
        .map(|(slot, values)| (*slot, values.len()))
        .collect()
}

/// Whether every required field of the schema is covered by the prompt or by
/// one of the given slots. Moving a call to another operation is only safe
/// when the target endpoint would not refuse it for a missing field.
pub fn required_fields_covered(
    schema: &ExtractedFalSchema,
    given: &BTreeMap<GenerationSlot, Vec<String>>,
) -> bool {
    schema.properties.iter().all(|(field, info)| {
        !info.required
            || info.default_value.is_some()
            || field == "prompt"
            || slots_for_field(field).any(|slot| given.get(&slot).is_some_and(|v| !v.is_empty()))
    })
}

/// fal's named sizes, by the ratio people ask for.
fn image_size_for_ratio(ratio: &str) -> Option<&'static str> {
    match ratio.trim() {
        "1:1" => Some("square_hd"),
        "4:3" => Some("landscape_4_3"),
        "3:4" => Some("portrait_4_3"),
        "16:9" => Some("landscape_16_9"),
        "9:16" => Some("portrait_16_9"),
        _ => None,
    }
}

/// Pixel height a resolution label stands for, to pick the nearest one.
pub(super) fn resolution_height(label: &str) -> Option<u32> {
    let lower = label.trim().to_ascii_lowercase();
    match lower.as_str() {
        "2k" => return Some(1440),
        "4k" => return Some(2160),
        _ => {}
    }
    lower.trim_end_matches('p').parse().ok()
}

fn seconds_of(label: &str) -> Option<u32> {
    label.trim().trim_end_matches('s').parse().ok()
}

/// The endpoint's value closest to `wanted`, by `measure`. Ties go to the
/// larger value: a little more video or resolution than asked beats less.
pub(super) fn nearest<'a>(
    options: &'a [String],
    wanted: u32,
    measure: impl Fn(&str) -> Option<u32>,
) -> Option<&'a String> {
    options
        .iter()
        .filter_map(|option| measure(option).map(|value| (option, value)))
        .min_by_key(|(_, value)| (value.abs_diff(wanted), std::cmp::Reverse(*value)))
        .map(|(option, _)| option)
}

struct Builder<'a> {
    schema: &'a ExtractedFalSchema,
    body: Map<String, Value>,
    notes: TranslationNotes,
}

impl Builder<'_> {
    fn has(&self, field: &str) -> bool {
        self.schema.properties.contains_key(field)
    }

    fn type_of(&self, field: &str) -> Option<&str> {
        self.schema.properties.get(field)?.type_name.as_deref()
    }

    fn enum_of(&self, field: &str) -> &[String] {
        self.schema
            .properties
            .get(field)
            .map(|p| p.enum_values.as_slice())
            .unwrap_or(&[])
    }

    fn first_field<'f>(&self, candidates: &[&'f str]) -> Option<&'f str> {
        candidates.iter().copied().find(|field| self.has(field))
    }

    /// Put a value from a closed list, matching case-insensitively.
    fn set_from_list(&mut self, field: &str, wanted: &str, what: &str) {
        let options = self.enum_of(field);
        if options.is_empty() {
            self.body.insert(field.into(), json!(wanted));
            return;
        }
        match options
            .iter()
            .find(|o| o.eq_ignore_ascii_case(wanted.trim()))
        {
            Some(exact) => {
                self.body.insert(field.into(), json!(exact));
            }
            None => self.notes.dropped.push(format!(
                "{what} «{wanted}» (este modelo acepta: {})",
                options.join(", ")
            )),
        }
    }

    fn add_slot(&mut self, slot: GenerationSlot, urls: &[String]) {
        if urls.is_empty() {
            return;
        }
        let Some(field) = self.first_field(slot_fields(slot)) else {
            self.notes.dropped.push(format!(
                "{} ({}): este modelo no lo usa",
                slot.name(),
                urls.len()
            ));
            return;
        };
        if self.type_of(field) == Some("array") {
            let list = self
                .body
                .entry(field.to_string())
                .or_insert_with(|| json!([]));
            if let Some(items) = list.as_array_mut() {
                items.extend(urls.iter().map(|u| json!(u)));
            }
        } else {
            self.body.insert(field.into(), json!(urls[0]));
            if urls.len() > 1 {
                self.notes.dropped.push(format!(
                    "{}: solo admite uno, se usa el primero de {}",
                    slot.name(),
                    urls.len()
                ));
            }
        }
    }

    fn add_duration(&mut self, secs: u32) {
        if !self.has("duration") {
            self.notes
                .dropped
                .push(format!("duración {secs} s: este modelo no la fija"));
            return;
        }
        let options = self.enum_of("duration").to_vec();
        if options.is_empty() {
            let value = if self.type_of("duration") == Some("string") {
                json!(secs.to_string())
            } else {
                json!(secs)
            };
            self.body.insert("duration".into(), value);
            return;
        }
        match nearest(&options, secs, seconds_of) {
            Some(choice) => {
                if seconds_of(choice) != Some(secs) {
                    self.notes.adjusted.push(format!(
                        "duración {secs} s → {choice} (la más cercana que admite)"
                    ));
                }
                self.body.insert("duration".into(), json!(choice));
            }
            None => self.notes.dropped.push(format!("duración {secs} s")),
        }
    }

    fn add_resolution(&mut self, wanted: &str) {
        if !self.has("resolution") {
            self.notes
                .dropped
                .push(format!("resolución {wanted}: este modelo no la fija"));
            return;
        }
        let options = self.enum_of("resolution").to_vec();
        if let Some(exact) = options
            .iter()
            .find(|o| o.eq_ignore_ascii_case(wanted.trim()))
        {
            self.body.insert("resolution".into(), json!(exact));
            return;
        }
        if options.is_empty() {
            self.body.insert("resolution".into(), json!(wanted));
            return;
        }
        match resolution_height(wanted).and_then(|h| nearest(&options, h, resolution_height)) {
            Some(choice) => {
                self.notes.adjusted.push(format!(
                    "resolución {wanted} → {choice} (la más cercana que admite)"
                ));
                self.body.insert("resolution".into(), json!(choice));
            }
            None => self.notes.dropped.push(format!(
                "resolución {wanted} (este modelo acepta: {})",
                options.join(", ")
            )),
        }
    }

    fn add_aspect_ratio(&mut self, ratio: &str) {
        if self.has("aspect_ratio") {
            self.set_from_list("aspect_ratio", ratio, "proporción");
        } else if self.has("image_size") {
            match image_size_for_ratio(ratio) {
                Some(named) if self.enum_of("image_size").iter().any(|o| o == named) => {
                    self.body.insert("image_size".into(), json!(named));
                }
                _ => self.notes.dropped.push(format!("proporción {ratio}")),
            }
        } else {
            self.notes
                .dropped
                .push(format!("proporción {ratio}: este modelo no la fija"));
        }
    }

    fn add_plain(&mut self, fields: &[&str], value: Value, what: &str) {
        match self.first_field(fields) {
            Some(field) => {
                self.body.insert(field.into(), value);
            }
            None => self
                .notes
                .dropped
                .push(format!("{what}: este modelo no lo usa")),
        }
    }
}

pub fn build_fal_input(
    schema: &ExtractedFalSchema,
    request: &GenerationRequest,
) -> Result<FalInput, String> {
    let mut b = Builder {
        schema,
        body: Map::new(),
        notes: TranslationNotes::default(),
    };

    if b.has("prompt") {
        b.body.insert("prompt".into(), json!(request.prompt));
    }

    // Slots in their declared order, so the image to edit lands ahead of
    // references that share its list.
    for slot in GenerationSlot::all() {
        let urls = request.input(*slot).to_vec();
        b.add_slot(*slot, &urls);
    }

    let o = &request.options;
    if let Some(secs) = o.duration_secs {
        b.add_duration(secs);
    }
    if let Some(resolution) = &o.resolution {
        b.add_resolution(resolution);
    }
    if let Some(ratio) = &o.aspect_ratio {
        b.add_aspect_ratio(ratio);
    }
    if let Some(quality) = &o.quality {
        if b.has("quality") {
            b.set_from_list("quality", quality, "calidad");
        } else {
            b.notes
                .dropped
                .push(format!("calidad {quality}: este modelo no la fija"));
        }
    }
    if let Some(audio) = o.audio {
        match b.first_field(&["generate_audio", "audio"]) {
            Some(field) => {
                b.body.insert(field.into(), json!(audio));
            }
            // Muse Video 2 always makes sound and has no switch for it. «Not
            // used» read as «silent», and the agent told the person so about a
            // clip that has sound (2026-12-17).
            None => b.notes.dropped.push(
                "audio: este modelo no deja elegirlo; puede llevar sonido igualmente".into(),
            ),
        }
    }
    if let Some(negative) = &o.negative_prompt {
        b.add_plain(&["negative_prompt"], json!(negative), "prompt negativo");
    }
    if let Some(seed) = o.seed {
        b.add_plain(&["seed"], json!(seed), "semilla");
    }
    if let Some(count) = o.count {
        b.add_plain(&["num_images"], json!(count), "número de imágenes");
    }
    if let Some(format) = &o.output_format {
        if b.has("output_format") {
            b.set_from_list("output_format", format, "formato de archivo");
        }
    }
    if let Some(background) = &o.background {
        if b.has("background") {
            b.set_from_list("background", background, "fondo");
        } else {
            b.notes
                .dropped
                .push(format!("fondo {background}: este modelo no lo fija"));
        }
    }

    // The model's own switches (the approval card sets them). Only fields the
    // schema has; a choice outside an enum is dropped with a note, not sent.
    for (name, value) in &o.model_options {
        match schema.properties.get(name) {
            None => b
                .notes
                .dropped
                .push(format!("opción {name}: este modelo no la usa")),
            Some(info) if !info.enum_values.is_empty() => match value.as_str() {
                Some(choice) if info.enum_values.iter().any(|v| v == choice) => {
                    b.body.insert(name.clone(), value.clone());
                }
                _ => {
                    // A file-valued switch never echoes its value into the
                    // notes: inlined, that value is a whole image, and the
                    // notes reach the tool result and the session history.
                    if name.ends_with("_url") || name.ends_with("_urls") {
                        b.notes.dropped.push(format!(
                            "opción {name} (este modelo acepta: {})",
                            info.enum_values.join(", ")
                        ));
                    } else {
                        b.notes.dropped.push(format!(
                            "opción {name} = {value} (este modelo acepta: {})",
                            info.enum_values.join(", ")
                        ));
                    }
                }
            },
            Some(_) => {
                b.body.insert(name.clone(), value.clone());
            }
        }
    }

    // A required field with no value and no default would be refused by fal
    // after the request is queued; refuse it here, before anything is spent.
    let missing: Vec<String> = schema
        .properties
        .iter()
        .filter(|(field, info)| {
            info.required && info.default_value.is_none() && !b.body.contains_key(field.as_str())
        })
        .map(|(field, _)| match slot_for_field(field) {
            Some(slot) => slot.name().to_string(),
            None => field.clone(),
        })
        .collect();
    if !missing.is_empty() {
        return Err(tx!(
            "missing for this model: {}",
            "falta para este modelo: {}",
            missing.join(", ")
        ));
    }

    Ok(FalInput {
        body: Value::Object(b.body),
        notes: b.notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::request::GenerationOptions;
    use crate::generation::schema::FalSchemaReader;
    use crate::generation::types::GenerationOperation;
    use std::collections::BTreeMap;

    fn schema(endpoint: &str) -> ExtractedFalSchema {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/fal_schemas")
            .join(format!("{}.json", endpoint.replace('/', "__")));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        FalSchemaReader::parse_schema_str(&text).expect("schema parses")
    }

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
            prompt: "a fox in the snow".into(),
            inputs: map,
            options,
        }
    }

    #[test]
    fn a_models_own_switches_reach_the_request_only_where_the_model_has_them() {
        let mut model_options = BTreeMap::new();
        model_options.insert("enable_thinking".to_string(), json!(true));
        model_options.insert("enable_prompt_expansion".to_string(), json!(false));
        model_options.insert("does_not_exist".to_string(), json!(true));
        model_options.insert("resolution".to_string(), json!("8k"));
        let input = build_fal_input(
            &schema("alibaba/wan-3.0/text-to-video"),
            &request(
                GenerationOperation::TextToVideo,
                &[],
                GenerationOptions {
                    model_options,
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["enable_thinking"], true);
        assert_eq!(input.body["enable_prompt_expansion"], false);
        assert!(input.body.get("does_not_exist").is_none());
        assert!(
            input.body.get("resolution").is_none(),
            "a value outside the model's list is not sent"
        );
        let notes = input.notes.dropped.join(" | ");
        assert!(
            notes.contains("does_not_exist") && notes.contains("8k"),
            "{notes}"
        );
    }

    #[test]
    fn muse_edit_takes_the_image_as_a_list() {
        let input = build_fal_input(
            &schema("meta/muse-image-2/edit"),
            &request(
                GenerationOperation::EditImage,
                &[(GenerationSlot::Src, &["https://x/a.png"])],
                GenerationOptions {
                    aspect_ratio: Some("16:9".into()),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["prompt"], "a fox in the snow");
        assert_eq!(input.body["image_urls"], json!(["https://x/a.png"]));
        assert_eq!(input.body["aspect_ratio"], "16:9");
        assert!(input.notes.is_empty(), "{:?}", input.notes);
    }

    #[test]
    fn muse_video_takes_its_inputs_in_every_operation() {
        let build = |endpoint: &str, op, slots: &[(GenerationSlot, &[&str])]| {
            let input = build_fal_input(
                &schema(endpoint),
                &request(
                    op,
                    slots,
                    GenerationOptions {
                        duration_secs: Some(4),
                        resolution: Some("720p".into()),
                        ..Default::default()
                    },
                ),
            )
            .unwrap_or_else(|error| panic!("{endpoint}: {error}"));
            assert!(input.notes.is_empty(), "{endpoint}: {:?}", input.notes);
            assert_eq!(input.body["duration"], 4, "{endpoint}");
            assert_eq!(input.body["resolution"], "720p", "{endpoint}");
            input.body
        };
        build(
            "meta/muse-video-2/text-to-video",
            GenerationOperation::TextToVideo,
            &[],
        );
        let animated = build(
            "meta/muse-video-2/image-to-video",
            GenerationOperation::ImageToVideo,
            &[(GenerationSlot::Start, &["https://x/a.png"])],
        );
        assert_eq!(animated["image_url"], "https://x/a.png");
        let referenced = build(
            "meta/muse-video-2/reference-to-video",
            GenerationOperation::ReferenceToVideo,
            &[(
                GenerationSlot::RefImg,
                &["https://x/a.png", "https://x/b.png"],
            )],
        );
        assert_eq!(
            referenced["reference_image_urls"],
            json!(["https://x/a.png", "https://x/b.png"])
        );
        let edited = build(
            "meta/muse-video-2/video-to-video",
            GenerationOperation::EditVideo,
            &[
                (GenerationSlot::Video, &["https://x/clip.mp4"]),
                (GenerationSlot::RefImg, &["https://x/look.png"]),
            ],
        );
        assert_eq!(edited["video_urls"], json!(["https://x/clip.mp4"]));
        assert_eq!(
            edited["reference_image_urls"],
            json!(["https://x/look.png"])
        );
    }

    #[test]
    fn continue_video_takes_the_clip_in_the_field_its_schema_asks() {
        // Read through serde, the way a saved call names the operation and
        // the slot.
        let op: GenerationOperation = serde_json::from_str("\"continue_video\"").unwrap();
        let slot: GenerationSlot = serde_json::from_str("\"continue_from\"").unwrap();
        let input = build_fal_input(
            &schema("meta/muse-video-2/continue-video"),
            &request(
                op,
                &[
                    (slot, &["https://x/clip.mp4"]),
                    (GenerationSlot::RefImg, &["https://x/look.png"]),
                ],
                GenerationOptions {
                    duration_secs: Some(4),
                    resolution: Some("720p".into()),
                    aspect_ratio: Some("16:9".into()),
                    ..Default::default()
                },
            ),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(input.body["video_url"], "https://x/clip.mp4");
        assert_eq!(
            input.body["reference_image_urls"],
            json!(["https://x/look.png"])
        );
        assert_eq!(input.body["duration"], 4);
        assert_eq!(input.body["resolution"], "720p");
        assert_eq!(input.body["aspect_ratio"], "16:9");
        assert!(input.notes.is_empty(), "{:?}", input.notes);
    }

    #[test]
    fn a_continue_without_the_clip_is_refused_before_spending() {
        let op: GenerationOperation = serde_json::from_str("\"continue_video\"").unwrap();
        let error = build_fal_input(
            &schema("meta/muse-video-2/continue-video"),
            &request(op, &[], GenerationOptions::default()),
        )
        .unwrap_err();
        assert!(error.contains("Vídeo a continuar"), "{error}");
    }

    #[test]
    fn an_edit_without_the_image_to_edit_says_what_is_missing() {
        let error = build_fal_input(
            &schema("meta/muse-image-2/edit"),
            &request(
                GenerationOperation::EditImage,
                &[],
                GenerationOptions::default(),
            ),
        )
        .unwrap_err();
        assert!(error.contains("Imagen a editar"), "{error}");
    }

    #[test]
    fn what_is_missing_for_a_model_is_said_in_the_persons_language() {
        let english = crate::lang::with_spanish(false, || {
            build_fal_input(
                &schema("meta/muse-image-2/edit"),
                &request(
                    GenerationOperation::EditImage,
                    &[],
                    GenerationOptions::default(),
                ),
            )
            .unwrap_err()
        });
        assert!(
            english.starts_with("missing for this model: ") && english.contains("Image to edit"),
            "{english}"
        );
    }

    #[test]
    fn gpt_image_26_gif_and_its_new_switches_reach_the_body() {
        let mut model_options = BTreeMap::new();
        model_options.insert("reasoning_effort".into(), json!("medium"));
        model_options.insert("enable_safety_checker".into(), json!(false));
        model_options.insert("markup_image_url".into(), json!("https://x/mark.png"));
        model_options.insert("frame_count".into(), json!(12));
        model_options.insert("frame_duration_ms".into(), json!(150));
        let input = build_fal_input(
            &schema("openai/gpt-image-2.6/flare/edit"),
            &request(
                GenerationOperation::EditImage,
                &[(GenerationSlot::Src, &["https://x/src.png"])],
                GenerationOptions {
                    output_format: Some("gif".into()),
                    model_options,
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["output_format"], "gif");
        assert_eq!(input.body["reasoning_effort"], "medium");
        assert_eq!(input.body["enable_safety_checker"], false);
        assert_eq!(input.body["markup_image_url"], "https://x/mark.png");
        assert_eq!(input.body["frame_count"], 12);
        assert_eq!(input.body["frame_duration_ms"], 150);
        assert!(input.notes.is_empty(), "{:?}", input.notes);
    }

    #[test]
    fn flare_turns_a_ratio_into_its_named_size() {
        let input = build_fal_input(
            &schema("openai/gpt-image-2.6/flare/text-to-image"),
            &request(
                GenerationOperation::CreateImage,
                &[],
                GenerationOptions {
                    aspect_ratio: Some("16:9".into()),
                    quality: Some("low".into()),
                    count: Some(2),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["image_size"], "landscape_16_9");
        assert_eq!(input.body["quality"], "low");
        assert_eq!(input.body["num_images"], 2);
    }

    #[test]
    fn an_edit_with_references_sends_the_image_first_then_the_references() {
        let input = build_fal_input(
            &schema("openai/gpt-image-2.6/sunburst/edit"),
            &request(
                GenerationOperation::EditImage,
                &[
                    (GenerationSlot::Src, &["https://x/src.png"]),
                    (
                        GenerationSlot::RefImg,
                        &["https://x/r1.png", "https://x/r2.png"],
                    ),
                ],
                GenerationOptions::default(),
            ),
        )
        .unwrap();
        assert_eq!(
            input.body["image_urls"],
            json!(["https://x/src.png", "https://x/r1.png", "https://x/r2.png"])
        );
    }

    #[test]
    fn seedance_takes_a_text_duration_and_lowercase_resolution() {
        let input = build_fal_input(
            &schema("bytedance/seedance-2.0/image-to-video"),
            &request(
                GenerationOperation::ImageToVideo,
                &[
                    (GenerationSlot::Start, &["https://x/first.png"]),
                    (GenerationSlot::End, &["https://x/last.png"]),
                ],
                GenerationOptions {
                    duration_secs: Some(8),
                    resolution: Some("1080P".into()),
                    audio: Some(false),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["image_url"], "https://x/first.png");
        assert_eq!(input.body["end_image_url"], "https://x/last.png");
        assert_eq!(input.body["duration"], "8");
        assert_eq!(input.body["resolution"], "1080p");
        assert_eq!(input.body["generate_audio"], false);
        assert!(input.notes.is_empty(), "{:?}", input.notes);
    }

    #[test]
    fn veo_rounds_a_duration_it_does_not_offer_and_says_so() {
        let input = build_fal_input(
            &schema("fal-ai/veo3.1/first-last-frame-to-video"),
            &request(
                GenerationOperation::ImageToVideo,
                &[
                    (GenerationSlot::Start, &["https://x/a.png"]),
                    (GenerationSlot::End, &["https://x/b.png"]),
                ],
                GenerationOptions {
                    duration_secs: Some(7),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["first_frame_url"], "https://x/a.png");
        assert_eq!(input.body["last_frame_url"], "https://x/b.png");
        assert_eq!(input.body["duration"], "8s");
        assert_eq!(input.notes.adjusted.len(), 1, "{:?}", input.notes);
    }

    #[test]
    fn veo_without_a_last_frame_is_refused_before_spending() {
        let error = build_fal_input(
            &schema("fal-ai/veo3.1/first-last-frame-to-video"),
            &request(
                GenerationOperation::ImageToVideo,
                &[(GenerationSlot::Start, &["https://x/a.png"])],
                GenerationOptions::default(),
            ),
        )
        .unwrap_err();
        assert!(error.contains("Último fotograma"), "{error}");
    }

    #[test]
    fn minimax_takes_a_number_and_its_own_resolutions_and_the_lip_sync_audio() {
        let input = build_fal_input(
            &schema("minimax/h3-max/image-to-video"),
            &request(
                GenerationOperation::ImageToVideo,
                &[
                    (GenerationSlot::Start, &["https://x/a.png"]),
                    (GenerationSlot::Lipsync, &["https://x/voice.mp3"]),
                ],
                GenerationOptions {
                    duration_secs: Some(6),
                    resolution: Some("720p".into()),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["duration"], 6);
        assert_eq!(input.body["resolution"], "768P");
        assert_eq!(input.body["target_audio_url"], "https://x/voice.mp3");
        assert_eq!(input.notes.adjusted.len(), 1, "{:?}", input.notes);
    }

    #[test]
    fn what_an_endpoint_does_not_take_is_dropped_and_named() {
        let input = build_fal_input(
            &schema("google/gemini-omni-flash/edit"),
            &request(
                GenerationOperation::EditVideo,
                &[
                    (GenerationSlot::Video, &["https://x/clip.mp4"]),
                    (GenerationSlot::RefImg, &["https://x/look.png"]),
                ],
                GenerationOptions {
                    duration_secs: Some(5),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["video_url"], "https://x/clip.mp4");
        assert!(input.body.get("duration").is_none());
        assert_eq!(input.notes.dropped.len(), 2, "{:?}", input.notes);
    }

    #[test]
    fn reference_video_goes_to_the_reference_lists() {
        let input = build_fal_input(
            &schema("alibaba/wan-3.0/reference-to-video"),
            &request(
                GenerationOperation::ReferenceToVideo,
                &[
                    (GenerationSlot::RefImg, &["https://x/a.png"]),
                    (GenerationSlot::RefVid, &["https://x/m.mp4"]),
                    (GenerationSlot::RefAud, &["https://x/s.mp3"]),
                ],
                GenerationOptions {
                    aspect_ratio: Some("9:16".into()),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(
            input.body["reference_image_urls"],
            json!(["https://x/a.png"])
        );
        assert_eq!(
            input.body["reference_video_urls"],
            json!(["https://x/m.mp4"])
        );
        assert_eq!(
            input.body["reference_audio_urls"],
            json!(["https://x/s.mp3"])
        );
        assert_eq!(input.body["aspect_ratio"], "9:16");
    }

    #[test]
    fn kling_elements_are_not_guessed() {
        let input = build_fal_input(
            &schema("fal-ai/kling-video/v3/pro/image-to-video"),
            &request(
                GenerationOperation::ImageToVideo,
                &[
                    (GenerationSlot::Start, &["https://x/a.png"]),
                    (GenerationSlot::Elements, &["https://x/char.png"]),
                ],
                GenerationOptions {
                    negative_prompt: Some("blur".into()),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(input.body["start_image_url"], "https://x/a.png");
        assert_eq!(input.body["negative_prompt"], "blur");
        assert!(input.body.get("elements").is_none());
        assert_eq!(input.notes.dropped.len(), 1, "{:?}", input.notes);
    }

    #[test]
    fn a_dropped_file_valued_switch_never_echoes_its_content_into_the_notes() {
        // Inlined, a file-valued switch is a whole image; the notes reach the
        // tool result and the session history, so they must never carry it.
        let mut model_options = BTreeMap::new();
        model_options.insert(
            "markup_image_url".into(),
            json!("data:image/png;base64,QUJDREVGRw=="),
        );
        let input = build_fal_input(
            &schema("meta/muse-image-2/edit"),
            &request(
                GenerationOperation::EditImage,
                &[(GenerationSlot::Src, &["https://x/src.png"])],
                GenerationOptions {
                    model_options,
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert!(
            input.body.get("markup_image_url").is_none(),
            "muse has no such field"
        );
        let notes = input.notes.dropped.join(" | ");
        assert!(notes.contains("markup_image_url"), "{notes}");
        assert!(
            !notes.contains("QUJDREVGRw"),
            "the inline image never reaches the notes: {notes}"
        );
    }
}
