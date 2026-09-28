pub mod catalog;
pub mod schema;
pub mod tiers;
pub mod types;

pub use catalog::*;
pub use schema::*;
pub use tiers::*;
pub use types::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join("fal_schemas")
    }

    #[test]
    fn test_generation_operations_and_kinds() {
        assert_eq!(GenerationOperation::CreateImage.kind(), GenerationKind::Image);
        assert_eq!(GenerationOperation::EditImage.kind(), GenerationKind::Image);
        assert_eq!(GenerationOperation::TextToVideo.kind(), GenerationKind::Video);
        assert_eq!(GenerationOperation::ImageToVideo.kind(), GenerationKind::Video);
        assert_eq!(GenerationOperation::ReferenceToVideo.kind(), GenerationKind::Video);
        assert_eq!(GenerationOperation::EditVideo.kind(), GenerationKind::Video);

        assert_eq!(GenerationOperation::CreateImage.id_str(), "t2i");
        assert_eq!(GenerationOperation::EditImage.id_str(), "edit");
        assert_eq!(GenerationOperation::TextToVideo.id_str(), "t2v");
        assert_eq!(GenerationOperation::ImageToVideo.id_str(), "i2v");
        assert_eq!(GenerationOperation::ReferenceToVideo.id_str(), "ref");
        assert_eq!(GenerationOperation::EditVideo.id_str(), "v2v");

        assert_eq!(GenerationOperation::all_for_kind(GenerationKind::Image).len(), 2);
        assert_eq!(GenerationOperation::all_for_kind(GenerationKind::Video).len(), 4);

        // Serde aliases
        let op_deser: GenerationOperation = serde_json::from_str("\"t2i\"").unwrap();
        assert_eq!(op_deser, GenerationOperation::CreateImage);
        let op_deser2: GenerationOperation = serde_json::from_str("\"edit\"").unwrap();
        assert_eq!(op_deser2, GenerationOperation::EditImage);
        let op_deser3: GenerationOperation = serde_json::from_str("\"ref\"").unwrap();
        assert_eq!(op_deser3, GenerationOperation::ReferenceToVideo);
    }

    #[test]
    fn test_generation_slots_attributes() {
        let slots = GenerationSlot::all();
        assert_eq!(slots.len(), 9);

        assert_eq!(GenerationSlot::Start.name(), "Primer fotograma");
        assert_eq!(GenerationSlot::End.name(), "Último fotograma");
        assert_eq!(GenerationSlot::Src.name(), "Imagen a editar");
        assert_eq!(GenerationSlot::RefImg.name(), "Referencias");
        assert_eq!(GenerationSlot::RefVid.name(), "Vídeos de referencia");
        assert_eq!(GenerationSlot::RefAud.name(), "Audio de referencia");
        assert_eq!(GenerationSlot::Lipsync.name(), "Audio para los labios");
        assert_eq!(GenerationSlot::Elements.name(), "Elementos (@Element1…)");
        assert_eq!(GenerationSlot::Video.name(), "Vídeo a editar");

        assert!(GenerationSlot::RefImg.is_multiple());
        assert!(GenerationSlot::RefVid.is_multiple());
        assert!(GenerationSlot::RefAud.is_multiple());
        assert!(GenerationSlot::Elements.is_multiple());
        assert!(!GenerationSlot::Start.is_multiple());
        assert!(!GenerationSlot::Src.is_multiple());

        // Serde aliases test
        let slot_deser: GenerationSlot = serde_json::from_str("\"start\"").unwrap();
        assert_eq!(slot_deser, GenerationSlot::Start);
        let slot_deser_alias: GenerationSlot = serde_json::from_str("\"first_frame\"").unwrap();
        assert_eq!(slot_deser_alias, GenerationSlot::Start);
        let slot_deser_src: GenerationSlot = serde_json::from_str("\"src\"").unwrap();
        assert_eq!(slot_deser_src, GenerationSlot::Src);
    }

    #[test]
    fn test_common_options() {
        let opts = GenerationOptionKey::all();
        assert_eq!(opts.len(), 7);

        assert_eq!(GenerationOptionKey::Duration.name(), "Duración");
        assert_eq!(GenerationOptionKey::Resolution.name(), "Resolución");
        assert_eq!(GenerationOptionKey::Format.name(), "Formato");
        assert_eq!(GenerationOptionKey::NativeAudio.name(), "Audio nativo");
        assert_eq!(GenerationOptionKey::NegativePrompt.name(), "Prompt negativo");
        assert_eq!(GenerationOptionKey::Seed.name(), "Semilla");
        assert_eq!(GenerationOptionKey::Effort.name(), "Esfuerzo");

        let opt_deser: GenerationOptionKey = serde_json::from_str("\"aspect_ratio\"").unwrap();
        assert_eq!(opt_deser, GenerationOptionKey::Format);
    }

    #[test]
    fn test_generation_tiers_defaults() {
        let tiers = GenerationTiersConfig::default();

        assert_eq!(tiers.image.len(), 3);
        assert_eq!(tiers.video.len(), 3);

        // Check image slots
        assert_eq!(tiers.image[0].id, GenerationTierId::Cost);
        assert_eq!(tiers.image[0].nickname, "Spark");
        assert_eq!(tiers.image[0].axis, "coste");
        assert_eq!(tiers.image[0].model, "meta/muse-image/text-to-image");

        assert_eq!(tiers.image[1].id, GenerationTierId::Speed);
        assert_eq!(tiers.image[1].nickname, "Flame");
        assert_eq!(tiers.image[1].axis, "velocidad");
        assert_eq!(tiers.image[1].model, "openai/gpt-image-2.5/flare/text-to-image");
        assert_eq!(tiers.image[1].default_effort, Some("medium".to_string()));

        assert_eq!(tiers.image[2].id, GenerationTierId::Quality);
        assert_eq!(tiers.image[2].nickname, "Blaze");
        assert_eq!(tiers.image[2].axis, "calidad");
        assert_eq!(tiers.image[2].model, "openai/gpt-image-2.5/sunburst/text-to-image");

        // Check video slots
        assert_eq!(tiers.video[0].id, GenerationTierId::Cost);
        assert_eq!(tiers.video[0].nickname, "Spark");
        assert_eq!(tiers.video[0].model, "alibaba/wan-3.0/reference-to-video");

        assert_eq!(tiers.video[1].id, GenerationTierId::Speed);
        assert_eq!(tiers.video[1].nickname, "Flame");
        assert_eq!(tiers.video[1].model, "bytedance/seedance-2.0/reference-to-video");

        assert_eq!(tiers.video[2].id, GenerationTierId::Quality);
        assert_eq!(tiers.video[2].nickname, "Blaze");
        assert_eq!(tiers.video[2].model, "minimax/h3-max/image-to-video");

        // Lookup helpers
        let spark = tiers.find_by_nick_or_id(GenerationKind::Image, "spark").unwrap();
        assert_eq!(spark.id, GenerationTierId::Cost);
        let flame = tiers.find_by_nick_or_id(GenerationKind::Video, "Flame").unwrap();
        assert_eq!(flame.id, GenerationTierId::Speed);
        let blaze = tiers.find_tier(GenerationKind::Image, GenerationTierId::Quality).unwrap();
        assert_eq!(blaze.nickname, "Blaze");
    }

    #[test]
    fn test_baked_catalog_endpoints() {
        let catalog = GenerationCatalog::baked();

        // 12 registered models
        assert!(catalog.endpoints.len() >= 12);

        // Check lookups by endpoint_id
        assert!(catalog.find("minimax/h3-max/image-to-video").is_some());
        assert!(catalog.find("minimax/h3/reference-to-video").is_some());
        assert!(catalog.find("alibaba/wan-3.0/reference-to-video").is_some());
        assert!(catalog.find("bytedance/seedance-2.0/reference-to-video").is_some());
        assert!(catalog.find("fal-ai/kling-video/v3/pro/image-to-video").is_some());
        assert!(catalog.find("fal-ai/veo3.1/first-last-frame-to-video").is_some());
        assert!(catalog.find("google/gemini-omni-flash/edit").is_some());
        assert!(catalog.find("openai/gpt-image-2.5/flare/text-to-image").is_some());
        assert!(catalog.find("openai/gpt-image-2.5/sunburst/text-to-image").is_some());
        assert!(catalog.find("meta/muse-image/text-to-image").is_some());
        assert!(catalog.find("local/flux").is_some());
        assert!(catalog.find("local/qwen-image").is_some());

        // Check lookups by aliases
        assert_eq!(catalog.find("h3max").unwrap().display_name, "MiniMax H3 Max");
        assert_eq!(catalog.find("h3").unwrap().display_name, "MiniMax H3");
        assert_eq!(catalog.find("wan").unwrap().display_name, "Wan 3.0");
        assert_eq!(catalog.find("seedance").unwrap().display_name, "Seedance 2.0");
        assert_eq!(catalog.find("kling").unwrap().display_name, "Kling 3.0 Pro");
        assert_eq!(catalog.find("veo").unwrap().display_name, "Veo 3.1");
        assert_eq!(catalog.find("omni").unwrap().display_name, "Gemini Omni Flash");
        assert_eq!(catalog.find("flare").unwrap().display_name, "GPT Image 2.5 Flare");
        assert_eq!(catalog.find("sunburst").unwrap().display_name, "GPT Image 2.5 Sunburst");
        assert_eq!(catalog.find("muse").unwrap().display_name, "Muse Image");
        assert_eq!(catalog.find("flux").unwrap().display_name, "Flux (local, aura)");
    }

    #[test]
    fn test_endpoint_slot_and_option_mappings() {
        let catalog = GenerationCatalog::baked();

        // MiniMax H3 Max mappings
        assert_eq!(
            catalog.translate_slot("h3max", GenerationOperation::ImageToVideo, GenerationSlot::Start),
            Some("image_url")
        );
        assert_eq!(
            catalog.translate_slot("h3max", GenerationOperation::ImageToVideo, GenerationSlot::End),
            Some("end_image_url")
        );
        assert_eq!(
            catalog.translate_slot("h3max", GenerationOperation::ImageToVideo, GenerationSlot::Lipsync),
            Some("target_audio_url")
        );

        // Kling mappings
        assert_eq!(
            catalog.translate_slot("kling", GenerationOperation::ImageToVideo, GenerationSlot::Start),
            Some("start_image_url")
        );
        assert_eq!(
            catalog.translate_slot("kling", GenerationOperation::ImageToVideo, GenerationSlot::End),
            Some("end_image_url")
        );
        assert_eq!(
            catalog.translate_slot("kling", GenerationOperation::ImageToVideo, GenerationSlot::Elements),
            Some("elements")
        );
        assert_eq!(
            catalog.translate_option("kling", GenerationOptionKey::NegativePrompt),
            Some("negative_prompt")
        );
        assert_eq!(
            catalog.translate_option("kling", GenerationOptionKey::NativeAudio),
            Some("audio")
        );

        // Veo 3.1 mappings
        assert_eq!(
            catalog.translate_slot("veo", GenerationOperation::ImageToVideo, GenerationSlot::Start),
            Some("first_frame_url")
        );
        assert_eq!(
            catalog.translate_slot("veo", GenerationOperation::ImageToVideo, GenerationSlot::End),
            Some("last_frame_url")
        );

        // Omni mappings
        assert_eq!(
            catalog.translate_slot("omni", GenerationOperation::EditVideo, GenerationSlot::Video),
            Some("video_url")
        );
    }

    #[test]
    fn test_filter_compatible_slots_when_switching_models() {
        let catalog = GenerationCatalog::baked();

        // Model A (h3max) accepts Start, End, Lipsync.
        // If we switch to Model B (veo) which accepts Start, End, RefImg:
        let current_filled = vec![GenerationSlot::Start, GenerationSlot::End, GenerationSlot::Lipsync];
        let (compatible, dropped) = catalog.filter_compatible_slots(
            "veo",
            GenerationOperation::ImageToVideo,
            &current_filled,
        );

        assert_eq!(compatible, vec![GenerationSlot::Start, GenerationSlot::End]);
        assert_eq!(dropped, vec![GenerationSlot::Lipsync]);
    }

    #[test]
    fn test_catalog_propose_closest_endpoint() {
        let catalog = GenerationCatalog::baked();

        // Muse only does CreateImage (t2i).
        // If requested to EditImage (edit), it should propose Flare or Sunburst or Flux.
        let proposed = catalog.propose_closest_endpoint("muse", GenerationOperation::EditImage);
        assert!(proposed.is_some());
        let spec = proposed.unwrap();
        assert!(spec.can_perform(GenerationOperation::EditImage));
    }

    #[test]
    fn test_fal_schema_reader_offline_fixtures() {
        let fix_dir = fixtures_dir();

        // Test fast-sdxl fixture
        let sdxl_path = fix_dir.join("fal-ai-fast-sdxl.json");
        if sdxl_path.exists() {
            let content = std::fs::read_to_string(&sdxl_path).unwrap();
            let parsed = FalSchemaReader::parse_schema_str(&content).unwrap();
            assert_eq!(parsed.endpoint_id.as_deref(), Some("fal-ai/fast-sdxl"));
            assert!(parsed.aspect_ratios.contains(&"square_hd".to_string()));
            assert!(parsed.aspect_ratios.contains(&"landscape_16_9".to_string()));
        }

        // Test kling fixture
        let kling_path = fix_dir.join("fal-ai-kling-video.json");
        if kling_path.exists() {
            let content = std::fs::read_to_string(&kling_path).unwrap();
            let parsed = FalSchemaReader::parse_schema_str(&content).unwrap();
            assert_eq!(parsed.endpoint_id.as_deref(), Some("fal-ai/kling-video/v1.5/pro/image-to-video"));
            assert!(parsed.durations.contains(&"5".to_string()));
            assert!(parsed.durations.contains(&"10".to_string()));
            assert!(parsed.aspect_ratios.contains(&"16:9".to_string()));
            assert!(parsed.aspect_ratios.contains(&"9:16".to_string()));
        }

        // Test veo fixture
        let veo_path = fix_dir.join("fal-ai-veo3.1.json");
        if veo_path.exists() {
            let content = std::fs::read_to_string(&veo_path).unwrap();
            let parsed = FalSchemaReader::parse_schema_str(&content).unwrap();
            assert_eq!(parsed.endpoint_id.as_deref(), Some("fal-ai/veo3.1/first-last-frame-to-video"));
            assert!(parsed.durations.contains(&"4s".to_string()));
            assert!(parsed.durations.contains(&"6s".to_string()));
            assert!(parsed.durations.contains(&"8s".to_string()));
            assert!(parsed.resolutions.contains(&"720p".to_string()));
            assert!(parsed.resolutions.contains(&"1080p".to_string()));
            assert!(parsed.resolutions.contains(&"4k".to_string()));
        }

        // Test minimax fixture
        let mm_path = fix_dir.join("minimax-h3-max.json");
        if mm_path.exists() {
            let content = std::fs::read_to_string(&mm_path).unwrap();
            let parsed = FalSchemaReader::parse_schema_str(&content).unwrap();
            assert!(parsed.resolutions.contains(&"480P".to_string()));
            assert!(parsed.resolutions.contains(&"768P".to_string()));
            assert!(parsed.resolutions.contains(&"1080P".to_string()));
        }
    }

    #[test]
    fn test_fal_schema_reader_disk_cache() {
        let temp_dir = tempfile::tempdir().unwrap();
        let reader = FalSchemaReader::new_offline(temp_dir.path());

        // Cache file doesn't exist yet
        let cache_file = reader.cache_file_path("minimax/h3-max/image-to-video");
        assert!(!cache_file.exists());

        // Save a mock schema to cache
        let mock_schema = r#"{
            "openapi": "3.0.0",
            "info": {
                "title": "Mock MiniMax",
                "x-fal-metadata": {
                    "endpointId": "minimax/h3-max/image-to-video"
                }
            },
            "components": {
                "schemas": {
                    "H3MaxInput": {
                        "properties": {
                            "resolution": {
                                "type": "string",
                                "enum": ["480P", "768P", "1080P"]
                            },
                            "duration": {
                                "type": "string",
                                "enum": ["5", "10"]
                            }
                        }
                    }
                }
            }
        }"#;

        reader.save_to_cache("minimax/h3-max/image-to-video", mock_schema).unwrap();
        assert!(cache_file.exists());

        // Now offline reader reads from cache
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let extracted = rt.block_on(reader.get_schema("minimax/h3-max/image-to-video")).unwrap();
        assert_eq!(extracted.endpoint_id.as_deref(), Some("minimax/h3-max/image-to-video"));
        assert_eq!(extracted.resolutions, vec!["480P", "768P", "1080P"]);
        assert_eq!(extracted.durations, vec!["5", "10"]);
    }

    #[test]
    fn test_catalog_pricing_estimation() {
        let catalog = GenerationCatalog::baked();

        // Local is free
        assert_eq!(catalog.estimate_cost("flux", None, None), 0.0);

        // Muse is fixed 0.01
        assert_eq!(catalog.estimate_cost("muse", None, None), 0.01);

        // Flare base 0.04 with effort
        assert!((catalog.estimate_cost("flare", Some("medium"), None) - 0.04).abs() < 1e-4);
        assert!((catalog.estimate_cost("flare", Some("low"), None) - 0.024).abs() < 1e-4);
        assert!((catalog.estimate_cost("flare", Some("high"), None) - 0.064).abs() < 1e-4);
        assert!((catalog.estimate_cost("flare", Some("max"), None) - 0.096).abs() < 1e-4);

        // H3 Max video base 0.90 with duration index
        assert!((catalog.estimate_cost("h3max", None, Some(0)) - 0.90).abs() < 1e-4);
        assert!((catalog.estimate_cost("h3max", None, Some(1)) - 1.44).abs() < 1e-4);
        assert!((catalog.estimate_cost("h3max", None, Some(2)) - 1.80).abs() < 1e-4);
    }
}
