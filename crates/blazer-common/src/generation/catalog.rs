use super::types::{
    GenerationKind, GenerationOperation, GenerationOptionKey, GenerationProvider, GenerationSlot,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Pricing metadata for an endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EndpointPricing {
    pub base_price: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_second_price: Option<f64>,
    #[serde(default)]
    pub is_known: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl EndpointPricing {
    pub fn free() -> Self {
        Self {
            base_price: 0.0,
            per_second_price: None,
            is_known: true,
            note: Some("local / free".to_string()),
        }
    }

    pub fn fixed(base_price: f64, is_known: bool) -> Self {
        Self {
            base_price,
            per_second_price: None,
            is_known,
            note: None,
        }
    }
}

/// Complete specification of an endpoint in the generation catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EndpointSpec {
    pub endpoint_id: String,
    pub display_name: String,
    pub provider: GenerationProvider,
    pub kind: GenerationKind,
    pub operations: Vec<GenerationOperation>,
    /// Maps slot to provider API field name (e.g. Start -> "image_url")
    pub slot_mappings: BTreeMap<GenerationSlot, String>,
    /// Maps common option to provider API field name (e.g. NegativePrompt -> "negative_prompt")
    pub option_mappings: BTreeMap<GenerationOptionKey, String>,
    #[serde(default)]
    pub valid_durations: Vec<String>,
    #[serde(default)]
    pub valid_resolutions: Vec<String>,
    #[serde(default)]
    pub valid_aspect_ratios: Vec<String>,
    #[serde(default)]
    pub valid_efforts: Vec<String>,
    #[serde(default)]
    pub extra_options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_reference_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<EndpointPricing>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

impl EndpointSpec {
    pub fn can_perform(&self, op: GenerationOperation) -> bool {
        self.operations.contains(&op)
    }

    pub fn accepts_slot(&self, slot: GenerationSlot) -> bool {
        self.slot_mappings.contains_key(&slot)
    }

    pub fn slot_param_name(&self, slot: GenerationSlot) -> Option<&str> {
        self.slot_mappings.get(&slot).map(|s| s.as_str())
    }

    pub fn option_param_name(&self, opt: GenerationOptionKey) -> Option<&str> {
        self.option_mappings.get(&opt).map(|s| s.as_str())
    }

    pub fn matches_query(&self, q: &str) -> bool {
        let q_lower = q.trim().to_lowercase();
        self.endpoint_id.eq_ignore_ascii_case(&q_lower)
            || self.display_name.eq_ignore_ascii_case(&q_lower)
            || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(&q_lower))
    }
}

/// Catalog of generation models, endpoints, slot mappings, and pricing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationCatalog {
    pub endpoints: BTreeMap<String, EndpointSpec>,
}

impl Default for GenerationCatalog {
    fn default() -> Self {
        Self::baked()
    }
}

impl GenerationCatalog {
    pub fn new() -> Self {
        Self {
            endpoints: BTreeMap::new(),
        }
    }

    pub fn register(&mut self, spec: EndpointSpec) {
        self.endpoints.insert(spec.endpoint_id.clone(), spec);
    }

    pub fn find(&self, query: &str) -> Option<&EndpointSpec> {
        let q = query.trim().to_lowercase();
        if let Some(spec) = self.endpoints.get(&q) {
            return Some(spec);
        }
        self.endpoints.values().find(|s| s.matches_query(&q))
    }

    pub fn endpoints_for(&self, kind: GenerationKind, op: Option<GenerationOperation>) -> Vec<&EndpointSpec> {
        self.endpoints
            .values()
            .filter(|s| s.kind == kind && op.map_or(true, |o| s.can_perform(o)))
            .collect()
    }

    pub fn can_perform(&self, endpoint_id_or_alias: &str, op: GenerationOperation) -> bool {
        self.find(endpoint_id_or_alias)
            .map_or(false, |s| s.can_perform(op))
    }

    pub fn accepted_slots(&self, endpoint_id_or_alias: &str, op: GenerationOperation) -> Vec<GenerationSlot> {
        let Some(spec) = self.find(endpoint_id_or_alias) else {
            return Vec::new();
        };
        if !spec.can_perform(op) {
            return Vec::new();
        }
        spec.slot_mappings.keys().copied().collect()
    }

    pub fn translate_slot(
        &self,
        endpoint_id_or_alias: &str,
        op: GenerationOperation,
        slot: GenerationSlot,
    ) -> Option<&str> {
        let spec = self.find(endpoint_id_or_alias)?;
        if !spec.can_perform(op) {
            return None;
        }
        spec.slot_param_name(slot)
    }

    pub fn translate_option(
        &self,
        endpoint_id_or_alias: &str,
        option: GenerationOptionKey,
    ) -> Option<&str> {
        let spec = self.find(endpoint_id_or_alias)?;
        spec.option_param_name(option)
    }

    /// Preserves slots compatible with the new model and reports dropped ones.
    /// Returns `(compatible, dropped)`.
    pub fn filter_compatible_slots(
        &self,
        endpoint_id_or_alias: &str,
        op: GenerationOperation,
        filled_slots: &[GenerationSlot],
    ) -> (Vec<GenerationSlot>, Vec<GenerationSlot>) {
        let accepted = self.accepted_slots(endpoint_id_or_alias, op);
        let mut compatible = Vec::new();
        let mut dropped = Vec::new();

        for slot in filled_slots {
            if accepted.contains(slot) {
                compatible.push(*slot);
            } else {
                dropped.push(*slot);
            }
        }

        (compatible, dropped)
    }

    /// If a tier's model cannot perform the requested operation, propose the closest
    /// model in the catalog that can.
    pub fn propose_closest_endpoint(
        &self,
        current_endpoint_or_alias: &str,
        op: GenerationOperation,
    ) -> Option<&EndpointSpec> {
        if let Some(spec) = self.find(current_endpoint_or_alias) {
            if spec.can_perform(op) {
                return Some(spec);
            }
        }
        // Fallback: look for the first model matching the kind and operation
        self.endpoints_for(op.kind(), Some(op)).into_iter().next()
    }

    /// Estimate cost based on endpoint pricing, effort, and format/duration index.
    pub fn estimate_cost(
        &self,
        endpoint_id_or_alias: &str,
        effort: Option<&str>,
        format_or_duration_idx: Option<usize>,
    ) -> f64 {
        let Some(spec) = self.find(endpoint_id_or_alias) else {
            return 0.0;
        };
        let Some(pricing) = &spec.pricing else {
            return 0.0;
        };
        let mut price = pricing.base_price;

        if price == 0.0 {
            return 0.0;
        }

        // Image effort multipliers (low: 0.6, medium: 1.0, high: 1.6, max: 2.4)
        if spec.kind == GenerationKind::Image {
            let mul = match effort.unwrap_or("medium").to_lowercase().as_str() {
                "low" | "bajo" => 0.6,
                "medium" | "medio" => 1.0,
                "high" | "alto" => 1.6,
                "max" | "máx" | "xhigh" => 2.4,
                _ => 1.0,
            };
            price *= mul;
        }

        // Video format/duration multiplier (e.g. index 0 -> 1x, index 1 -> 1.6x, index 2 -> 2.0x)
        if spec.kind == GenerationKind::Video {
            let duration_mul = match format_or_duration_idx.unwrap_or(0) {
                0 => 1.0,
                1 => 1.6,
                2 => 2.0,
                _ => 1.0,
            };
            price *= duration_mul;
        }

        price
    }

    /// The default pre-baked catalog containing all standard models from design specs.
    pub fn baked() -> Self {
        let mut catalog = Self::new();

        // 1. Minimax H3 Max (Video: ImageToVideo, TextToVideo)
        let mut h3max_slots = BTreeMap::new();
        h3max_slots.insert(GenerationSlot::Start, "image_url".to_string());
        h3max_slots.insert(GenerationSlot::End, "end_image_url".to_string());
        h3max_slots.insert(GenerationSlot::Lipsync, "target_audio_url".to_string());

        let mut h3max_opts = BTreeMap::new();
        h3max_opts.insert(GenerationOptionKey::Resolution, "resolution".to_string());
        h3max_opts.insert(GenerationOptionKey::Duration, "duration".to_string());
        h3max_opts.insert(GenerationOptionKey::Format, "aspect_ratio".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "minimax/h3-max/image-to-video".to_string(),
            display_name: "MiniMax H3 Max".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Video,
            operations: vec![GenerationOperation::ImageToVideo, GenerationOperation::TextToVideo],
            slot_mappings: h3max_slots,
            option_mappings: h3max_opts,
            valid_durations: vec!["5s".to_string(), "10s".to_string()],
            valid_resolutions: vec!["480P".to_string(), "768P".to_string(), "1080P".to_string()],
            valid_aspect_ratios: vec!["16:9".to_string(), "9:16".to_string(), "1:1".to_string()],
            valid_efforts: vec!["480P".to_string(), "768P".to_string(), "1080P".to_string()],
            extra_options: vec![],
            max_reference_count: None,
            pricing: Some(EndpointPricing::fixed(0.90, false)),
            aliases: vec!["h3max".to_string(), "minimax/h3-max".to_string()],
        });

        // 2. Minimax H3 (Video: ReferenceToVideo, TextToVideo, ImageToVideo)
        let mut h3_slots = BTreeMap::new();
        h3_slots.insert(GenerationSlot::Start, "image_url".to_string());
        h3_slots.insert(GenerationSlot::End, "end_image_url".to_string());
        h3_slots.insert(GenerationSlot::RefImg, "image_urls".to_string());
        h3_slots.insert(GenerationSlot::RefVid, "video_urls".to_string());
        h3_slots.insert(GenerationSlot::RefAud, "audio_urls".to_string());

        let mut h3_opts = BTreeMap::new();
        h3_opts.insert(GenerationOptionKey::Resolution, "resolution".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "minimax/h3/reference-to-video".to_string(),
            display_name: "MiniMax H3".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Video,
            operations: vec![
                GenerationOperation::ReferenceToVideo,
                GenerationOperation::TextToVideo,
                GenerationOperation::ImageToVideo,
            ],
            slot_mappings: h3_slots,
            option_mappings: h3_opts,
            valid_durations: vec!["5s".to_string(), "10s".to_string()],
            valid_resolutions: vec!["480P".to_string(), "768P".to_string(), "2K".to_string(), "4K".to_string()],
            valid_aspect_ratios: vec!["16:9".to_string(), "9:16".to_string()],
            valid_efforts: vec!["480P".to_string(), "768P".to_string(), "2K".to_string(), "4K".to_string()],
            extra_options: vec![],
            max_reference_count: Some(9),
            pricing: Some(EndpointPricing::fixed(0.60, false)),
            aliases: vec!["h3".to_string(), "minimax/h3".to_string()],
        });

        // 3. Wan 3.0 (Video: ReferenceToVideo, TextToVideo, ImageToVideo)
        let mut wan_slots = BTreeMap::new();
        wan_slots.insert(GenerationSlot::Start, "image_url".to_string());
        wan_slots.insert(GenerationSlot::End, "end_image_url".to_string());
        wan_slots.insert(GenerationSlot::RefImg, "image_urls".to_string());
        wan_slots.insert(GenerationSlot::RefVid, "video_urls".to_string());
        wan_slots.insert(GenerationSlot::RefAud, "audio_urls".to_string());

        let mut wan_opts = BTreeMap::new();
        wan_opts.insert(GenerationOptionKey::Resolution, "resolution".to_string());
        wan_opts.insert(GenerationOptionKey::NativeAudio, "audio".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "alibaba/wan-3.0/reference-to-video".to_string(),
            display_name: "Wan 3.0".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Video,
            operations: vec![
                GenerationOperation::ReferenceToVideo,
                GenerationOperation::TextToVideo,
                GenerationOperation::ImageToVideo,
            ],
            slot_mappings: wan_slots,
            option_mappings: wan_opts,
            valid_durations: vec!["5s".to_string(), "10s".to_string()],
            valid_resolutions: vec!["480p".to_string(), "720p".to_string(), "1080p".to_string()],
            valid_aspect_ratios: vec!["16:9".to_string(), "9:16".to_string()],
            valid_efforts: vec!["480p".to_string(), "720p".to_string(), "1080p".to_string()],
            extra_options: vec!["enable_thinking".to_string(), "native_audio".to_string()],
            max_reference_count: None,
            pricing: Some(EndpointPricing::fixed(0.20, false)),
            aliases: vec!["wan".to_string(), "wan-3.0".to_string(), "alibaba/wan-3.0".to_string()],
        });

        // 4. Seedance 2.0 (Video: ReferenceToVideo, TextToVideo, ImageToVideo)
        let mut seedance_slots = BTreeMap::new();
        seedance_slots.insert(GenerationSlot::Start, "image_url".to_string());
        seedance_slots.insert(GenerationSlot::End, "end_image_url".to_string());
        seedance_slots.insert(GenerationSlot::RefImg, "image_urls".to_string());
        seedance_slots.insert(GenerationSlot::RefVid, "video_urls".to_string());
        seedance_slots.insert(GenerationSlot::RefAud, "audio_urls".to_string());

        let mut seedance_opts = BTreeMap::new();
        seedance_opts.insert(GenerationOptionKey::Resolution, "resolution".to_string());
        seedance_opts.insert(GenerationOptionKey::NativeAudio, "audio".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "bytedance/seedance-2.0/reference-to-video".to_string(),
            display_name: "Seedance 2.0".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Video,
            operations: vec![
                GenerationOperation::ReferenceToVideo,
                GenerationOperation::TextToVideo,
                GenerationOperation::ImageToVideo,
            ],
            slot_mappings: seedance_slots,
            option_mappings: seedance_opts,
            valid_durations: vec!["5s".to_string(), "8s".to_string(), "10s".to_string()],
            valid_resolutions: vec!["480p".to_string(), "720p".to_string(), "1080p".to_string(), "4k".to_string()],
            valid_aspect_ratios: vec!["16:9".to_string(), "9:16".to_string(), "1:1".to_string()],
            valid_efforts: vec!["480p".to_string(), "720p".to_string(), "1080p".to_string(), "4k".to_string()],
            extra_options: vec!["high_bitrate".to_string()],
            max_reference_count: Some(12),
            pricing: Some(EndpointPricing::fixed(0.45, false)),
            aliases: vec!["seedance".to_string(), "seedance-2.0".to_string(), "bytedance/seedance-2.0".to_string()],
        });

        // 5. Kling 3.0 Pro (Video: ImageToVideo, TextToVideo)
        let mut kling_slots = BTreeMap::new();
        kling_slots.insert(GenerationSlot::Start, "start_image_url".to_string());
        kling_slots.insert(GenerationSlot::End, "end_image_url".to_string());
        kling_slots.insert(GenerationSlot::Elements, "elements".to_string());

        let mut kling_opts = BTreeMap::new();
        kling_opts.insert(GenerationOptionKey::NegativePrompt, "negative_prompt".to_string());
        kling_opts.insert(GenerationOptionKey::NativeAudio, "audio".to_string());
        kling_opts.insert(GenerationOptionKey::Format, "aspect_ratio".to_string());
        kling_opts.insert(GenerationOptionKey::Duration, "duration".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "fal-ai/kling-video/v3/pro/image-to-video".to_string(),
            display_name: "Kling 3.0 Pro".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Video,
            operations: vec![GenerationOperation::ImageToVideo, GenerationOperation::TextToVideo],
            slot_mappings: kling_slots,
            option_mappings: kling_opts,
            valid_durations: vec!["5s".to_string(), "10s".to_string()],
            valid_resolutions: vec!["1080p".to_string()],
            valid_aspect_ratios: vec!["16:9".to_string(), "9:16".to_string(), "1:1".to_string()],
            valid_efforts: vec!["estándar".to_string()],
            extra_options: vec!["multi_prompt".to_string()],
            max_reference_count: None,
            pricing: Some(EndpointPricing::fixed(0.70, false)),
            aliases: vec!["kling".to_string(), "kling-pro".to_string(), "fal-ai/kling-video".to_string()],
        });

        // 6. Veo 3.1 (Video: ImageToVideo, TextToVideo)
        let mut veo_slots = BTreeMap::new();
        veo_slots.insert(GenerationSlot::Start, "first_frame_url".to_string());
        veo_slots.insert(GenerationSlot::End, "last_frame_url".to_string());
        veo_slots.insert(GenerationSlot::RefImg, "reference_image_urls".to_string());

        let mut veo_opts = BTreeMap::new();
        veo_opts.insert(GenerationOptionKey::NegativePrompt, "negative_prompt".to_string());
        veo_opts.insert(GenerationOptionKey::NativeAudio, "generate_audio".to_string());
        veo_opts.insert(GenerationOptionKey::Duration, "duration".to_string());
        veo_opts.insert(GenerationOptionKey::Resolution, "resolution".to_string());
        veo_opts.insert(GenerationOptionKey::Format, "aspect_ratio".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "fal-ai/veo3.1/first-last-frame-to-video".to_string(),
            display_name: "Veo 3.1".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Video,
            operations: vec![GenerationOperation::ImageToVideo, GenerationOperation::TextToVideo],
            slot_mappings: veo_slots,
            option_mappings: veo_opts,
            valid_durations: vec!["4s".to_string(), "6s".to_string(), "8s".to_string()],
            valid_resolutions: vec!["720p".to_string(), "1080p".to_string(), "4k".to_string()],
            valid_aspect_ratios: vec!["auto".to_string(), "16:9".to_string(), "9:16".to_string()],
            valid_efforts: vec!["720p".to_string(), "1080p".to_string(), "4k".to_string()],
            extra_options: vec![],
            max_reference_count: None,
            pricing: Some(EndpointPricing::fixed(0.80, false)),
            aliases: vec!["veo".to_string(), "veo-3.1".to_string(), "fal-ai/veo3.1".to_string()],
        });

        // 7. Gemini Omni Flash (Video: EditVideo, TextToVideo, ImageToVideo, ReferenceToVideo)
        let mut omni_slots = BTreeMap::new();
        omni_slots.insert(GenerationSlot::Video, "video_url".to_string());
        omni_slots.insert(GenerationSlot::Start, "image_url".to_string());
        omni_slots.insert(GenerationSlot::RefImg, "image_urls".to_string());
        omni_slots.insert(GenerationSlot::RefVid, "video_urls".to_string());

        let mut omni_opts = BTreeMap::new();
        omni_opts.insert(GenerationOptionKey::Duration, "duration".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "google/gemini-omni-flash/edit".to_string(),
            display_name: "Gemini Omni Flash".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Video,
            operations: vec![
                GenerationOperation::EditVideo,
                GenerationOperation::TextToVideo,
                GenerationOperation::ImageToVideo,
                GenerationOperation::ReferenceToVideo,
            ],
            slot_mappings: omni_slots,
            option_mappings: omni_opts,
            valid_durations: vec!["5s".to_string(), "10s".to_string()],
            valid_resolutions: vec!["720p".to_string(), "1080p".to_string()],
            valid_aspect_ratios: vec!["16:9".to_string(), "9:16".to_string()],
            valid_efforts: vec!["estándar".to_string()],
            extra_options: vec![],
            max_reference_count: None,
            pricing: Some(EndpointPricing::fixed(0.50, false)),
            aliases: vec!["omni".to_string(), "gemini-omni-flash".to_string(), "google/gemini-omni-flash".to_string()],
        });

        // 8. GPT Image 2.5 Flare (Image: CreateImage, EditImage)
        let mut flare_slots = BTreeMap::new();
        flare_slots.insert(GenerationSlot::Src, "image_url".to_string());

        let mut flare_opts = BTreeMap::new();
        flare_opts.insert(GenerationOptionKey::Effort, "quality".to_string());
        flare_opts.insert(GenerationOptionKey::Format, "image_size".to_string());
        flare_opts.insert(GenerationOptionKey::NegativePrompt, "negative_prompt".to_string());
        flare_opts.insert(GenerationOptionKey::Seed, "seed".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "openai/gpt-image-2.5/flare/text-to-image".to_string(),
            display_name: "GPT Image 2.5 Flare".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Image,
            operations: vec![GenerationOperation::CreateImage, GenerationOperation::EditImage],
            slot_mappings: flare_slots,
            option_mappings: flare_opts,
            valid_durations: vec![],
            valid_resolutions: vec!["1024x1024".to_string(), "1536x1024".to_string(), "1024x1536".to_string()],
            valid_aspect_ratios: vec!["Cuadrado 1:1".to_string(), "Horizontal 16:9".to_string(), "Vertical 9:16".to_string()],
            valid_efforts: vec!["low".to_string(), "medium".to_string(), "high".to_string(), "max".to_string()],
            extra_options: vec!["background".to_string()],
            max_reference_count: Some(16),
            pricing: Some(EndpointPricing::fixed(0.04, false)),
            aliases: vec!["flare".to_string(), "gpt-image-flare".to_string(), "fal-ai/gpt-image-2.5/flare".to_string()],
        });

        // 9. GPT Image 2.5 Sunburst (Image: CreateImage, EditImage)
        let mut sunburst_slots = BTreeMap::new();
        sunburst_slots.insert(GenerationSlot::Src, "image_url".to_string());

        let mut sunburst_opts = BTreeMap::new();
        sunburst_opts.insert(GenerationOptionKey::Effort, "quality".to_string());
        sunburst_opts.insert(GenerationOptionKey::Format, "image_size".to_string());
        sunburst_opts.insert(GenerationOptionKey::NegativePrompt, "negative_prompt".to_string());
        sunburst_opts.insert(GenerationOptionKey::Seed, "seed".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "openai/gpt-image-2.5/sunburst/text-to-image".to_string(),
            display_name: "GPT Image 2.5 Sunburst".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Image,
            operations: vec![GenerationOperation::CreateImage, GenerationOperation::EditImage],
            slot_mappings: sunburst_slots,
            option_mappings: sunburst_opts,
            valid_durations: vec![],
            valid_resolutions: vec!["1024x1024".to_string(), "1536x1024".to_string(), "1024x1536".to_string()],
            valid_aspect_ratios: vec!["Cuadrado 1:1".to_string(), "Horizontal 16:9".to_string(), "Vertical 9:16".to_string()],
            valid_efforts: vec!["low".to_string(), "medium".to_string(), "high".to_string(), "max".to_string()],
            extra_options: vec!["background".to_string()],
            max_reference_count: Some(16),
            pricing: Some(EndpointPricing::fixed(0.12, false)),
            aliases: vec!["sunburst".to_string(), "gpt-image-sunburst".to_string(), "fal-ai/gpt-image-2.5/sunburst".to_string()],
        });

        // 10. Muse Image (Image: CreateImage)
        let mut muse_slots = BTreeMap::new();
        muse_slots.insert(GenerationSlot::Src, "image_urls".to_string());

        let mut muse_opts = BTreeMap::new();
        muse_opts.insert(GenerationOptionKey::Format, "aspect_ratio".to_string());
        muse_opts.insert(GenerationOptionKey::Seed, "seed".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "meta/muse-image/text-to-image".to_string(),
            display_name: "Muse Image".to_string(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Image,
            operations: vec![GenerationOperation::CreateImage],
            slot_mappings: muse_slots,
            option_mappings: muse_opts,
            valid_durations: vec![],
            valid_resolutions: vec!["1024x1024".to_string()],
            valid_aspect_ratios: vec!["Cuadrado 1:1".to_string(), "Horizontal 16:9".to_string(), "Vertical 9:16".to_string()],
            valid_efforts: vec![],
            extra_options: vec![],
            max_reference_count: Some(10),
            pricing: Some(EndpointPricing::fixed(0.01, true)),
            aliases: vec!["muse".to_string(), "muse-image".to_string(), "fal-ai/muse".to_string()],
        });

        // 11. Local Flux (Image: CreateImage, EditImage)
        let mut flux_slots = BTreeMap::new();
        flux_slots.insert(GenerationSlot::Src, "image_url".to_string());

        let mut flux_opts = BTreeMap::new();
        flux_opts.insert(GenerationOptionKey::Effort, "num_inference_steps".to_string());
        flux_opts.insert(GenerationOptionKey::Seed, "seed".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "local/flux".to_string(),
            display_name: "Flux (local, aura)".to_string(),
            provider: GenerationProvider::Local,
            kind: GenerationKind::Image,
            operations: vec![GenerationOperation::CreateImage, GenerationOperation::EditImage],
            slot_mappings: flux_slots,
            option_mappings: flux_opts,
            valid_durations: vec![],
            valid_resolutions: vec!["1024x1024".to_string()],
            valid_aspect_ratios: vec!["Cuadrado 1:1".to_string(), "Horizontal 16:9".to_string(), "Vertical 9:16".to_string()],
            valid_efforts: vec!["low".to_string(), "high".to_string()],
            extra_options: vec![],
            max_reference_count: None,
            pricing: Some(EndpointPricing::free()),
            aliases: vec!["flux".to_string()],
        });

        // 12. Local Qwen Image (Image: CreateImage, EditImage)
        let mut qwen_slots = BTreeMap::new();
        qwen_slots.insert(GenerationSlot::Src, "image_url".to_string());

        let mut qwen_opts = BTreeMap::new();
        qwen_opts.insert(GenerationOptionKey::Seed, "seed".to_string());

        catalog.register(EndpointSpec {
            endpoint_id: "local/qwen-image".to_string(),
            display_name: "Qwen Image (local)".to_string(),
            provider: GenerationProvider::Local,
            kind: GenerationKind::Image,
            operations: vec![GenerationOperation::CreateImage, GenerationOperation::EditImage],
            slot_mappings: qwen_slots,
            option_mappings: qwen_opts,
            valid_durations: vec![],
            valid_resolutions: vec!["1024x1024".to_string()],
            valid_aspect_ratios: vec!["Cuadrado 1:1".to_string(), "Horizontal 16:9".to_string(), "Vertical 9:16".to_string()],
            valid_efforts: vec![],
            extra_options: vec![],
            max_reference_count: None,
            pricing: Some(EndpointPricing::free()),
            aliases: vec!["qwen-image".to_string()],
        });

        catalog
    }
}
