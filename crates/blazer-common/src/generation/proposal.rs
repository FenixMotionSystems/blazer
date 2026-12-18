//! A generation request as the person sees it before it is paid for: every
//! field the agent filled in, the choices each one has, and what it will cost.
//!
//! The agent proposes (a tool call); the screen shows this, lets the person
//! change the prompt, the model, the effort and the size, and hands the edited
//! call back. The tool then runs what comes back, not what was proposed
//! (`diseno/2026-09-28-generacion-imagen-video.md`, «aprobación que se puede
//! retocar»). The same type serves the TUI modal and, later, the web card.

use super::catalog::GenerationCatalog;
use super::describe::{model_extra_options, model_options, ModelOption};
use super::pricing::{
    cached_fal_price, estimate, placeholder_rate_estimate, EstimateInput, GenerationCost,
    PricePageEstimate,
};
use super::tiers::GenerationTiersConfig;
use super::types::{GenerationKind, GenerationOperation, GenerationProvider, GenerationSlot};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Which argument fills which slot, per kind.
pub fn slot_args(kind: GenerationKind) -> &'static [(&'static str, GenerationSlot)] {
    match kind {
        GenerationKind::Image => &[
            ("image", GenerationSlot::Src),
            ("references", GenerationSlot::RefImg),
        ],
        GenerationKind::Video => &[
            ("first_frame", GenerationSlot::Start),
            ("last_frame", GenerationSlot::End),
            ("reference_images", GenerationSlot::RefImg),
            ("reference_videos", GenerationSlot::RefVid),
            ("reference_audios", GenerationSlot::RefAud),
            ("lipsync_audio", GenerationSlot::Lipsync),
            ("video", GenerationSlot::Video),
            ("continue_from", GenerationSlot::Continue),
        ],
    }
}

/// The operation follows from what was given: an image to edit makes an edit;
/// a video makes a video edit; a clip to continue makes a continue-video; a
/// first frame, image-to-video; references alone, reference-to-video.
pub fn infer_operation(
    kind: GenerationKind,
    given: &BTreeMap<GenerationSlot, Vec<String>>,
) -> Result<GenerationOperation, String> {
    let has = |slot| {
        given
            .get(&slot)
            .is_some_and(|v: &Vec<String>| !v.is_empty())
    };
    Ok(match kind {
        GenerationKind::Image if has(GenerationSlot::Src) => GenerationOperation::EditImage,
        GenerationKind::Image => GenerationOperation::CreateImage,
        GenerationKind::Video => {
            if has(GenerationSlot::End) && !has(GenerationSlot::Start) {
                return Err("last_frame needs a first_frame too".to_string());
            }
            if has(GenerationSlot::Continue) && has(GenerationSlot::Video) {
                return Err(
                    "continue_from and video are different operations; give only one".to_string()
                );
            }
            if has(GenerationSlot::Continue) {
                GenerationOperation::ContinueVideo
            } else if has(GenerationSlot::Video) {
                GenerationOperation::EditVideo
            } else if has(GenerationSlot::Start) {
                GenerationOperation::ImageToVideo
            } else if has(GenerationSlot::RefImg)
                || has(GenerationSlot::RefVid)
                || has(GenerationSlot::RefAud)
            {
                GenerationOperation::ReferenceToVideo
            } else {
                GenerationOperation::TextToVideo
            }
        }
    })
}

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

/// The arguments the proposal owns; everything else rides along untouched.
const OWNED: &[&str] = &[
    "prompt",
    "output_path",
    "model",
    "quality",
    "resolution",
    "aspect_ratio",
    "duration",
    "count",
];

/// Switches on the card that are also arguments of the call, so the model can
/// set them too: they live in the call, not in `model_options`.
const CALL_SWITCHES: &[&str] = &["background"];

#[derive(Debug, Clone, PartialEq)]
pub struct GenerationProposal {
    pub kind: GenerationKind,
    pub operation: GenerationOperation,
    pub prompt: String,
    /// What the call named: a tier nickname ("bolt"), a family ("muse"), a fal
    /// endpoint id or `openrouter:<model>`.
    pub model: String,
    /// `quality` for images, `resolution` for video. `None`: the tier's default.
    pub effort: Option<String>,
    pub aspect_ratio: Option<String>,
    pub duration_secs: Option<u32>,
    pub count: u32,
    pub output_path: String,
    /// Material per slot, as given (paths or URLs). Shown, not edited.
    pub inputs: BTreeMap<GenerationSlot, Vec<String>>,
    /// Arguments this type does not own (negative prompt, seed, format…).
    pub extras: Map<String, Value>,
}

/// One entry in the model selector.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelChoice {
    /// What goes in the call's `model`.
    pub value: String,
    pub label: String,
    /// False when the model cannot do this operation (kept visible, greyed).
    pub enabled: bool,
}

/// The proposal's model, resolved to something callable.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedChoice {
    pub display_name: String,
    pub provider: GenerationProvider,
    pub endpoint: String,
    /// "Bolt · velocidad" when the call named a tier.
    pub tier_label: Option<String>,
    pub default_effort: Option<String>,
    /// The model name to read options for (the tier's model, or the call's).
    pub model_name: String,
    /// The family's per-quality 1024×1024 table; empty when it has none.
    pub price_by_quality: BTreeMap<String, f64>,
}

/// What the chosen model lets the person pick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OptionValues {
    pub efforts: Vec<String>,
    pub aspect_ratios: Vec<String>,
    pub durations: Vec<String>,
    /// What the model makes when the call does not say how long.
    pub default_duration: Option<u32>,
    /// False when nothing could be read about the model.
    pub known: bool,
}

fn selectable(values: &[String]) -> Vec<String> {
    values
        .iter()
        .filter(|v| !v.starts_with("any"))
        .cloned()
        .collect()
}

impl GenerationProposal {
    pub fn from_args(kind: GenerationKind, args: &Value) -> Result<Self, String> {
        let prompt = str_arg(args, "prompt").ok_or("missing prompt")?.to_string();
        let output_path = str_arg(args, "output_path")
            .ok_or("missing output_path")?
            .to_string();
        let mut inputs = BTreeMap::new();
        for (arg, slot) in slot_args(kind) {
            let values = list_arg(args, arg);
            if !values.is_empty() {
                inputs.insert(*slot, values);
            }
        }
        let operation = infer_operation(kind, &inputs)?;
        let effort_key = if kind == GenerationKind::Image {
            "quality"
        } else {
            "resolution"
        };
        let mut extras = Map::new();
        if let Some(map) = args.as_object() {
            let slot_names: Vec<&str> = slot_args(kind).iter().map(|(name, _)| *name).collect();
            for (key, value) in map {
                if OWNED.contains(&key.as_str()) || slot_names.contains(&key.as_str()) {
                    continue;
                }
                extras.insert(key.clone(), value.clone());
            }
            // The effort key of the OTHER kind is not ours either.
            let other = if kind == GenerationKind::Image {
                "resolution"
            } else {
                "quality"
            };
            if let Some(value) = map.get(other) {
                extras.insert(other.to_string(), value.clone());
            }
        }
        Ok(Self {
            kind,
            operation,
            prompt,
            model: str_arg(args, "model").unwrap_or("bolt").to_string(),
            effort: str_arg(args, effort_key).map(str::to_string),
            aspect_ratio: str_arg(args, "aspect_ratio").map(str::to_string),
            duration_secs: args
                .get("duration")
                .and_then(Value::as_u64)
                .map(|d| d as u32),
            count: args
                .get("count")
                .and_then(Value::as_u64)
                .map(|c| c as u32)
                .unwrap_or(1)
                .max(1),
            output_path,
            inputs,
            extras,
        })
    }

    /// The call this proposal stands for: what the tool will run.
    pub fn to_args(&self) -> Value {
        let mut map = Map::new();
        map.insert("prompt".into(), json!(self.prompt));
        map.insert("output_path".into(), json!(self.output_path));
        map.insert("model".into(), json!(self.model));
        let effort_key = if self.kind == GenerationKind::Image {
            "quality"
        } else {
            "resolution"
        };
        if let Some(effort) = &self.effort {
            map.insert(effort_key.into(), json!(effort));
        }
        if let Some(aspect) = &self.aspect_ratio {
            map.insert("aspect_ratio".into(), json!(aspect));
        }
        if let Some(duration) = self.duration_secs {
            map.insert("duration".into(), json!(duration));
        }
        if self.count > 1 {
            map.insert("count".into(), json!(self.count));
        }
        for (arg, slot) in slot_args(self.kind) {
            if let Some(values) = self.inputs.get(slot) {
                if slot.is_multiple() {
                    map.insert((*arg).into(), json!(values));
                } else if let Some(first) = values.first() {
                    map.insert((*arg).into(), json!(first));
                }
            }
        }
        for (key, value) in &self.extras {
            map.entry(key.clone()).or_insert_with(|| value.clone());
        }
        Value::Object(map)
    }

    /// Resolve the model the way the tool will: a tier nickname points at its
    /// model; the family picks the endpoint for this operation.
    pub fn resolve(
        &self,
        tiers: &GenerationTiersConfig,
        catalog: &GenerationCatalog,
    ) -> Result<ResolvedChoice, String> {
        let tier = tiers.find_by_nick_or_id(self.kind, &self.model);
        let model_name = tier
            .map(|t| t.model.clone())
            .unwrap_or_else(|| self.model.clone());
        let resolved = catalog.resolve(&model_name, self.operation)?;
        Ok(ResolvedChoice {
            display_name: resolved.display_name,
            provider: resolved.provider,
            endpoint: resolved.target,
            tier_label: tier.map(|t| t.display_label()),
            default_effort: tier.and_then(|t| t.default_effort.clone()),
            model_name,
            price_by_quality: resolved.price_by_quality,
        })
    }

    /// Tiers first (with the model each one is today), then every other model,
    /// then — if the call named something else — that.
    pub fn model_choices(
        &self,
        tiers: &GenerationTiersConfig,
        catalog: &GenerationCatalog,
    ) -> Vec<ModelChoice> {
        let can = |name: &str| catalog.resolve(name, self.operation).is_ok();
        let mut choices: Vec<ModelChoice> = Vec::new();
        for tier in tiers.tiers_for_kind(self.kind) {
            let target = catalog
                .find_for(&tier.model, self.kind)
                .map(|f| f.display_name.clone())
                .unwrap_or_else(|| tier.model.clone());
            choices.push(ModelChoice {
                value: tier.nickname.to_lowercase(),
                label: format!("{} → {}", tier.display_label(), target),
                enabled: can(&tier.model),
            });
        }
        for family in catalog.families_for(self.kind) {
            choices.push(ModelChoice {
                value: family.id.clone(),
                label: family.display_name.clone(),
                enabled: family.endpoints.contains_key(&self.operation),
            });
        }
        if !choices
            .iter()
            .any(|c| c.value.eq_ignore_ascii_case(&self.model))
        {
            choices.insert(
                0,
                ModelChoice {
                    value: self.model.clone(),
                    // An alias («muse» for the video model) shows its model.
                    label: catalog
                        .find_for(&self.model, self.kind)
                        .map(|f| f.display_name.clone())
                        .unwrap_or_else(|| self.model.clone()),
                    enabled: can(&self.model),
                },
            );
        }
        choices
    }

    pub fn option_values(&self, resolved: &ResolvedChoice) -> OptionValues {
        let options = model_options(&resolved.model_name, self.kind, resolved.provider.as_str());
        OptionValues {
            efforts: selectable(&options.efforts),
            aspect_ratios: selectable(&options.aspect_ratios),
            durations: selectable(&options.durations),
            default_duration: options.default_duration,
            known: options.known,
        }
    }

    /// Seconds to price: the one asked for, else the model's own default, else
    /// its first listed one.
    fn priced_duration(&self, values: &OptionValues) -> Option<u32> {
        if self.kind != GenerationKind::Video {
            return None;
        }
        self.duration_secs.or(values.default_duration).or_else(|| {
            values
                .durations
                .first()
                .and_then(|d| d.trim_end_matches('s').trim().parse().ok())
        })
    }

    /// A forecast from fal's published rate, once fetched. `None` for other
    /// providers, for a rate not fetched yet, or a unit that cannot be counted.
    pub fn estimate(&self, resolved: &ResolvedChoice) -> Option<GenerationCost> {
        if resolved.provider != GenerationProvider::Fal {
            return None;
        }
        let price = cached_fal_price(&resolved.endpoint)?;
        let values = self.option_values(resolved);
        let seconds = self.priced_duration(&values);
        let effort = self
            .effort
            .as_deref()
            .or(resolved.default_effort.as_deref());
        estimate(
            &price,
            &EstimateInput {
                count: self.count,
                duration_secs: seconds,
            },
        )
        // A rate fal lists as «1 unit = $1» is a placeholder: the family's
        // per-quality table is what decides the price (GPT Image 2.6).
        .or_else(|| {
            self.price_page_estimate(resolved)
                .and_then(|estimate| estimate.cost())
        })
        // Token-priced video (Seedance): resolution and length decide it.
        .or_else(|| {
            super::pricing::token_priced_estimate(
                &resolved.endpoint,
                &price,
                effort,
                seconds,
                self.count,
            )
        })
    }

    /// The family's price-page data even when the quality has no published
    /// figure: a screen can then say exactly what it does not know. Serializable
    /// so it can travel to the server and the web card.
    pub fn price_page_estimate(&self, resolved: &ResolvedChoice) -> Option<PricePageEstimate> {
        if resolved.provider != GenerationProvider::Fal {
            return None;
        }
        let price = cached_fal_price(&resolved.endpoint)?;
        let quality = self
            .effort
            .as_deref()
            .or(resolved.default_effort.as_deref());
        placeholder_rate_estimate(
            &resolved.endpoint,
            &price,
            quality,
            self.count,
            &resolved.price_by_quality,
        )
    }

    /// The switches particular to the chosen model (thinking, prompt expansion,
    /// audio…), for the card to offer.
    pub fn extra_options(&self, resolved: &ResolvedChoice) -> Vec<ModelOption> {
        model_extra_options(&resolved.model_name, self.kind)
    }

    /// What the person (or the model) set for one of those switches.
    pub fn option_setting(&self, name: &str) -> Option<&Value> {
        if CALL_SWITCHES.contains(&name) {
            return self.extras.get(name);
        }
        self.extras.get("model_options")?.as_object()?.get(name)
    }

    /// Set one switch, or put it back to the model's own default with `None`.
    pub fn set_option_setting(&mut self, name: &str, value: Option<Value>) {
        if CALL_SWITCHES.contains(&name) {
            match value {
                Some(value) => self.extras.insert(name.to_string(), value),
                None => self.extras.remove(name),
            };
            return;
        }
        let mut options = self
            .extras
            .get("model_options")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        match value {
            Some(value) => {
                options.insert(name.to_string(), value);
            }
            None => {
                options.remove(name);
            }
        }
        if options.is_empty() {
            self.extras.remove("model_options");
        } else {
            self.extras
                .insert("model_options".to_string(), Value::Object(options));
        }
    }

    /// After the model changed: forget the settings the new one does not have.
    pub fn keep_only_options(&mut self, offered: &[ModelOption]) {
        let stale: Vec<String> = self
            .extras
            .get("model_options")
            .and_then(Value::as_object)
            .map(|o| {
                o.keys()
                    .filter(|k| !offered.iter().any(|m| &m.name == *k))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for name in stale {
            self.set_option_setting(&name, None);
        }
        for name in CALL_SWITCHES {
            if !offered.iter().any(|m| m.name == *name) {
                self.set_option_setting(name, None);
            }
        }
    }

    /// Things the call asked for that the chosen model does not offer.
    pub fn warnings(&self, resolved: &ResolvedChoice) -> Vec<String> {
        let values = self.option_values(resolved);
        if !values.known {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(effort) = &self.effort {
            if !values.efforts.is_empty() && !values.efforts.contains(effort) {
                out.push(format!(
                    "{} does not offer «{effort}»: it will be adjusted",
                    resolved.display_name
                ));
            }
            if values.efforts.is_empty() {
                out.push(format!(
                    "{} has no quality or resolution setting: «{effort}» is ignored",
                    resolved.display_name
                ));
            }
        }
        if let Some(aspect) = &self.aspect_ratio {
            if !values.aspect_ratios.is_empty() && !values.aspect_ratios.contains(aspect) {
                out.push(format!(
                    "{} does not offer {aspect}: it will be adjusted",
                    resolved.display_name
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::pricing::{forget_fal_prices, CostBasis};

    #[test]
    fn a_models_switches_are_set_cleared_and_dropped_with_the_model() {
        let video = json!({"prompt": "a boat", "output_path": "v.mp4", "model": "wan"});
        let mut proposal = GenerationProposal::from_args(GenerationKind::Video, &video).unwrap();
        let resolved = proposal
            .resolve(
                &GenerationTiersConfig::default(),
                &GenerationCatalog::baked(),
            )
            .unwrap();
        let offered = proposal.extra_options(&resolved);
        assert!(offered.iter().any(|o| o.name == "enable_thinking"));
        assert_eq!(proposal.option_setting("enable_thinking"), None);
        proposal.set_option_setting("enable_thinking", Some(json!(true)));
        assert_eq!(
            proposal.to_args()["model_options"]["enable_thinking"],
            true,
            "the approved call carries it"
        );
        // From the call itself too (the model may have set it).
        let again =
            GenerationProposal::from_args(GenerationKind::Video, &proposal.to_args()).unwrap();
        assert_eq!(again.option_setting("enable_thinking"), Some(&json!(true)));
        proposal.keep_only_options(&[]);
        assert_eq!(
            proposal.option_setting("enable_thinking"),
            None,
            "a model without it forgets it"
        );
        assert!(
            proposal.to_args().get("model_options").is_none(),
            "and the empty object is not sent"
        );
        proposal.set_option_setting("audio", Some(json!(false)));
        proposal.set_option_setting("audio", None);
        assert!(proposal.to_args().get("model_options").is_none());
    }

    fn catalog() -> GenerationCatalog {
        GenerationCatalog::baked()
    }

    fn tiers() -> GenerationTiersConfig {
        GenerationTiersConfig::default()
    }

    fn image_call() -> Value {
        json!({
            "prompt": "an aurora over a lake",
            "output_path": "assets/aurora.png",
            "model": "ember",
            "aspect_ratio": "16:9",
            "negative_prompt": "text, watermark",
            "seed": 7
        })
    }

    #[test]
    fn a_call_becomes_a_proposal_and_back_without_losing_anything() {
        let proposal = GenerationProposal::from_args(GenerationKind::Image, &image_call()).unwrap();
        assert_eq!(proposal.operation, GenerationOperation::CreateImage);
        assert_eq!(proposal.model, "ember");
        assert_eq!(proposal.extras["seed"], json!(7));
        assert_eq!(
            proposal.to_args(),
            image_call(),
            "an unedited proposal is the same call"
        );
    }

    #[test]
    fn the_inputs_decide_the_operation_and_round_trip() {
        let call = json!({"prompt": "make it night", "output_path": "n.png", "image": "photo.png", "references": ["a.png", "b.png"]});
        let proposal = GenerationProposal::from_args(GenerationKind::Image, &call).unwrap();
        assert_eq!(proposal.operation, GenerationOperation::EditImage);
        assert_eq!(proposal.to_args()["image"], json!("photo.png"));
        assert_eq!(proposal.to_args()["references"], json!(["a.png", "b.png"]));
    }

    #[test]
    fn a_video_to_continue_is_its_own_operation_and_round_trips() {
        let call = json!({
            "prompt": "the red panda climbs down the branch",
            "output_path": "o.mp4",
            "continue_from": "clip.mp4"
        });
        let proposal = GenerationProposal::from_args(GenerationKind::Video, &call).unwrap();
        assert_eq!(
            proposal.operation.id_str(),
            "continue",
            "continue_from picks the continue-video operation"
        );
        assert_eq!(
            proposal.to_args()["continue_from"],
            json!("clip.mp4"),
            "the clip travels in the call the tool will run"
        );
        // A clip to edit and a clip to continue are two different operations.
        let both = json!({
            "prompt": "p",
            "output_path": "o.mp4",
            "video": "a.mp4",
            "continue_from": "b.mp4"
        });
        assert!(
            GenerationProposal::from_args(GenerationKind::Video, &both).is_err(),
            "giving both clips is refused, not silently resolved"
        );
    }

    #[test]
    fn a_call_without_a_prompt_or_destination_is_refused_up_front() {
        assert!(GenerationProposal::from_args(
            GenerationKind::Image,
            &json!({"output_path": "a.png"})
        )
        .is_err());
        assert!(
            GenerationProposal::from_args(GenerationKind::Image, &json!({"prompt": "x"})).is_err()
        );
    }

    #[test]
    fn edits_reach_the_call_the_tool_will_run() {
        let mut proposal =
            GenerationProposal::from_args(GenerationKind::Image, &image_call()).unwrap();
        proposal.prompt = "a calmer aurora".into();
        proposal.model = "blaze".into();
        proposal.effort = Some("high".into());
        proposal.count = 2;
        let args = proposal.to_args();
        assert_eq!(args["prompt"], "a calmer aurora");
        assert_eq!(args["model"], "blaze");
        assert_eq!(args["quality"], "high");
        assert_eq!(args["count"], 2);
        assert_eq!(
            args["negative_prompt"], "text, watermark",
            "what the person did not touch survives"
        );
    }

    #[test]
    fn a_tier_name_resolves_to_its_model_and_the_endpoint_for_the_operation() {
        let proposal = GenerationProposal::from_args(GenerationKind::Image, &image_call()).unwrap();
        let resolved = proposal.resolve(&tiers(), &catalog()).unwrap();
        assert_eq!(resolved.endpoint, "meta/muse-image-2");
        assert_eq!(resolved.provider, GenerationProvider::Fal);
        assert!(resolved
            .tier_label
            .unwrap()
            .to_lowercase()
            .contains("ember"));
    }

    #[test]
    fn the_selector_lists_tiers_then_models_and_greys_out_what_cannot_do_the_operation() {
        let call = json!({"prompt": "p", "output_path": "o.mp4", "first_frame": "f.png"});
        let proposal = GenerationProposal::from_args(GenerationKind::Video, &call).unwrap();
        assert_eq!(proposal.operation, GenerationOperation::ImageToVideo);
        let choices = proposal.model_choices(&tiers(), &catalog());
        assert!(choices.len() > 3);
        let find = |value: &str| {
            choices
                .iter()
                .find(|c| c.value == value)
                .unwrap_or_else(|| panic!("{value} missing"))
        };
        assert!(find("h3-max").enabled, "H3 Max animates an image");
        assert!(!find("wan").enabled, "Wan has no image-to-video endpoint");
        assert!(
            choices[0].label.contains('→'),
            "tiers show the model behind them: {}",
            choices[0].label
        );
    }

    #[test]
    fn muse_asked_for_a_video_shows_its_model_its_length_and_its_price() {
        let _guard = crate::generation::pricing::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let call = json!({"prompt": "p", "output_path": "o.mp4", "model": "muse", "first_frame": "f.png"});
        let mut proposal = GenerationProposal::from_args(GenerationKind::Video, &call).unwrap();
        let choices = proposal.model_choices(&tiers(), &catalog());
        assert_eq!(choices[0].label, "Muse Video 2");
        let resolved = proposal.resolve(&tiers(), &catalog()).unwrap();
        let values = proposal.option_values(&resolved);
        assert_eq!(values.durations.first().map(String::as_str), Some("4"));
        assert_eq!(values.durations.last().map(String::as_str), Some("30"));
        let rate = crate::generation::pricing::parse_fal_pricing(&json!({"prices": [
            {"endpoint_id": "meta/muse-video-2/image-to-video", "unit_price": 0.04, "unit": "seconds"}
        ]}));
        crate::generation::pricing::seed_fal_prices_for_tests(&rate);
        let by_default = proposal.estimate(&resolved).unwrap().usd;
        assert!((by_default - 0.20).abs() < 1e-9, "5 s unless told: {by_default}");
        proposal.duration_secs = Some(4);
        let asked = proposal.estimate(&resolved).unwrap().usd;
        assert!((asked - 0.16).abs() < 1e-9, "{asked}");
        forget_fal_prices();
    }

    #[test]
    fn a_model_named_outside_the_list_is_kept_visible() {
        let call = json!({"prompt": "p", "output_path": "o.png", "model": "fal-ai/some-new/model"});
        let proposal = GenerationProposal::from_args(GenerationKind::Image, &call).unwrap();
        let choices = proposal.model_choices(&tiers(), &catalog());
        assert_eq!(choices[0].value, "fal-ai/some-new/model");
    }

    #[test]
    fn efforts_come_from_the_model_and_muse_has_none() {
        let mut proposal =
            GenerationProposal::from_args(GenerationKind::Image, &image_call()).unwrap();
        let muse = proposal.resolve(&tiers(), &catalog()).unwrap();
        assert!(proposal.option_values(&muse).efforts.is_empty());
        proposal.model = "sunburst".into();
        let sunburst = proposal.resolve(&tiers(), &catalog()).unwrap();
        assert!(
            !proposal.option_values(&sunburst).efforts.is_empty(),
            "GPT Image 2.6 takes a quality setting"
        );
    }

    // 2026-10-27: GPT Image can cut the background out, but the card had no
    // row for it; only the model could ask, through the call's `background`.
    #[test]
    fn the_card_offers_the_background_and_writes_it_to_the_call() {
        let mut call = image_call();
        call["model"] = json!("sunburst");
        call["background"] = json!("opaque");
        let mut proposal = GenerationProposal::from_args(GenerationKind::Image, &call).unwrap();
        let sunburst = proposal.resolve(&tiers(), &catalog()).unwrap();
        let background = proposal
            .extra_options(&sunburst)
            .into_iter()
            .find(|o| o.name == "background")
            .expect("GPT Image offers a background row");
        assert!(background.choices.contains(&"transparent".to_string()));
        assert_eq!(
            proposal.option_setting("background"),
            Some(&json!("opaque"))
        );

        proposal.set_option_setting("background", Some(json!("transparent")));
        let args = proposal.to_args();
        assert_eq!(args["background"], "transparent");
        assert!(args.get("model_options").is_none(), "{args}");

        proposal.model = "muse".into();
        let muse = proposal.resolve(&tiers(), &catalog()).unwrap();
        proposal.keep_only_options(&proposal.extra_options(&muse));
        assert!(proposal.to_args().get("background").is_none());
    }

    #[test]
    fn asking_a_model_for_a_setting_it_lacks_is_flagged_before_anything_is_spent() {
        let mut proposal =
            GenerationProposal::from_args(GenerationKind::Image, &image_call()).unwrap();
        proposal.effort = Some("high".into());
        let muse = proposal.resolve(&tiers(), &catalog()).unwrap();
        let warnings = proposal.warnings(&muse);
        assert!(
            warnings.iter().any(|w| w.contains("ignored")),
            "{warnings:?}"
        );
    }

    #[test]
    fn the_estimate_comes_from_fals_published_rate_and_says_nothing_without_one() {
        let _guard = crate::generation::pricing::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let proposal = GenerationProposal::from_args(GenerationKind::Image, &image_call()).unwrap();
        let resolved = proposal.resolve(&tiers(), &catalog()).unwrap();
        forget_fal_prices();
        assert_eq!(
            proposal.estimate(&resolved),
            None,
            "no rate fetched: no number"
        );
        // Seed the cache the way a fetch does.
        let rate = crate::generation::pricing::parse_fal_pricing(&json!({"prices": [
            {"endpoint_id": "meta/muse-image-2", "unit_price": 0.011, "unit": "image"}
        ]}));
        assert_eq!(rate.len(), 1);
        crate::generation::pricing::seed_fal_prices_for_tests(&rate);
        let cost = proposal.estimate(&resolved).unwrap();
        assert!((cost.usd - 0.011).abs() < 1e-9);
        assert_eq!(cost.basis, CostBasis::Estimated);
        forget_fal_prices();
    }
}
