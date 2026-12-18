pub mod bundled;
pub mod catalog;
pub mod client;
pub mod describe;
pub mod fal_input;
pub mod find;
pub mod import;
pub mod keys;
pub mod openrouter_input;
pub mod pricing;
pub mod proposal;
pub mod request;
pub mod schema;
pub mod tiers;
pub mod types;

pub use bundled::*;
pub use catalog::*;
pub use client::*;
pub use describe::*;
pub use fal_input::*;
pub use find::*;
pub use import::*;
pub use openrouter_input::*;
pub use request::*;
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
        assert_eq!(
            GenerationOperation::CreateImage.kind(),
            GenerationKind::Image
        );
        assert_eq!(GenerationOperation::EditImage.kind(), GenerationKind::Image);
        assert_eq!(
            GenerationOperation::TextToVideo.kind(),
            GenerationKind::Video
        );
        assert_eq!(
            GenerationOperation::ImageToVideo.kind(),
            GenerationKind::Video
        );
        assert_eq!(
            GenerationOperation::ReferenceToVideo.kind(),
            GenerationKind::Video
        );
        assert_eq!(GenerationOperation::EditVideo.kind(), GenerationKind::Video);
        assert_eq!(
            GenerationOperation::ContinueVideo.kind(),
            GenerationKind::Video
        );

        assert_eq!(GenerationOperation::CreateImage.id_str(), "t2i");
        assert_eq!(GenerationOperation::EditImage.id_str(), "edit");
        assert_eq!(GenerationOperation::TextToVideo.id_str(), "t2v");
        assert_eq!(GenerationOperation::ImageToVideo.id_str(), "i2v");
        assert_eq!(GenerationOperation::ReferenceToVideo.id_str(), "ref");
        assert_eq!(GenerationOperation::EditVideo.id_str(), "v2v");
        assert_eq!(GenerationOperation::ContinueVideo.id_str(), "continue");

        assert_eq!(
            GenerationOperation::all_for_kind(GenerationKind::Image).len(),
            2
        );
        assert_eq!(
            GenerationOperation::all_for_kind(GenerationKind::Video).len(),
            5
        );

        // Serde aliases
        let op_deser: GenerationOperation = serde_json::from_str("\"t2i\"").unwrap();
        assert_eq!(op_deser, GenerationOperation::CreateImage);
        let op_deser2: GenerationOperation = serde_json::from_str("\"edit\"").unwrap();
        assert_eq!(op_deser2, GenerationOperation::EditImage);
        let op_deser3: GenerationOperation = serde_json::from_str("\"ref\"").unwrap();
        assert_eq!(op_deser3, GenerationOperation::ReferenceToVideo);
        let op_deser4: GenerationOperation = serde_json::from_str("\"continue_video\"").unwrap();
        assert_eq!(op_deser4, GenerationOperation::ContinueVideo);
    }

    #[test]
    fn test_generation_slots_attributes() {
        let slots = GenerationSlot::all();
        assert_eq!(slots.len(), 10);

        assert_eq!(GenerationSlot::Start.name(), "Primer fotograma");
        assert_eq!(GenerationSlot::End.name(), "Último fotograma");
        assert_eq!(GenerationSlot::Src.name(), "Imagen a editar");
        assert_eq!(GenerationSlot::RefImg.name(), "Referencias");
        assert_eq!(GenerationSlot::RefVid.name(), "Vídeos de referencia");
        assert_eq!(GenerationSlot::RefAud.name(), "Audio de referencia");
        assert_eq!(GenerationSlot::Lipsync.name(), "Audio para los labios");
        assert_eq!(GenerationSlot::Elements.name(), "Elementos (@Element1…)");
        assert_eq!(GenerationSlot::Continue.name(), "Vídeo a continuar");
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
        let slot_deser_continue: GenerationSlot =
            serde_json::from_str("\"continue_from\"").unwrap();
        assert_eq!(slot_deser_continue, GenerationSlot::Continue);
    }

    #[test]
    fn test_common_options() {
        let opts = GenerationOptionKey::all();
        assert_eq!(opts.len(), 7);

        assert_eq!(GenerationOptionKey::Duration.name(), "Duración");
        assert_eq!(GenerationOptionKey::Resolution.name(), "Resolución");
        assert_eq!(GenerationOptionKey::Format.name(), "Formato");
        assert_eq!(GenerationOptionKey::NativeAudio.name(), "Audio nativo");
        assert_eq!(
            GenerationOptionKey::NegativePrompt.name(),
            "Prompt negativo"
        );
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

        let names: Vec<_> = tiers
            .image
            .iter()
            .map(|t| (t.nickname.as_str(), t.model.as_str()))
            .collect();
        assert_eq!(
            names,
            [("Ember", "muse"), ("Bolt", "flare"), ("Blaze", "sunburst")]
        );
        assert_eq!(tiers.image[1].axis, "velocidad");
        assert_eq!(tiers.image[1].display_label(), "Bolt · velocidad");
        let video: Vec<_> = tiers.video.iter().map(|t| t.model.as_str()).collect();
        assert_eq!(video, ["muse-video", "seedance", "h3"]);

        // Every default resolves in the catalog for some operation of its kind.
        let catalog = GenerationCatalog::baked();
        for (kind, list) in [
            (GenerationKind::Image, &tiers.image),
            (GenerationKind::Video, &tiers.video),
        ] {
            for tier in list {
                let family = catalog
                    .find_for(&tier.model, kind)
                    .unwrap_or_else(|| panic!("{} not in catalog", tier.model));
                assert_eq!(
                    family.kind,
                    kind,
                    "{} resolves to its own medium",
                    tier.model
                );
                assert!(!family.endpoints.is_empty());
            }
        }

        // Lookups by id, nickname, and the old nicknames old configs carry.
        assert_eq!(
            tiers
                .find_by_nick_or_id(GenerationKind::Image, "ember")
                .unwrap()
                .id,
            GenerationTierId::Cost
        );
        assert_eq!(
            tiers
                .find_by_nick_or_id(GenerationKind::Video, "Bolt")
                .unwrap()
                .id,
            GenerationTierId::Speed
        );
        assert_eq!(
            tiers
                .find_by_nick_or_id(GenerationKind::Image, "quality")
                .unwrap()
                .nickname,
            "Blaze"
        );
        let old: GenerationTierId = serde_json::from_str("\"spark\"").unwrap();
        assert_eq!(old, GenerationTierId::Cost);
    }

    #[test]
    fn test_catalog_finds_families_by_name_alias_or_endpoint() {
        let catalog = GenerationCatalog::baked();
        assert_eq!(
            catalog.find("h3max").unwrap().display_name,
            "MiniMax H3 Max"
        );
        assert_eq!(catalog.find("h3").unwrap().display_name, "MiniMax H3");
        assert_eq!(catalog.find("wan").unwrap().display_name, "Wan 3.0");
        assert_eq!(catalog.find("Seedance 2.0").unwrap().id, "seedance");
        assert_eq!(catalog.find("meta/muse-image-2/edit").unwrap().id, "muse");
        assert_eq!(
            catalog
                .find_for("muse", GenerationKind::Video)
                .unwrap()
                .display_name,
            "Muse Video 2"
        );
        assert_eq!(
            catalog.find("omni").unwrap().display_name,
            "Gemini Omni Flash"
        );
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
            assert_eq!(
                parsed.endpoint_id.as_deref(),
                Some("fal-ai/kling-video/v1.5/pro/image-to-video")
            );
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
            assert_eq!(
                parsed.endpoint_id.as_deref(),
                Some("fal-ai/veo3.1/first-last-frame-to-video")
            );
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

        reader
            .save_to_cache("minimax/h3-max/image-to-video", mock_schema)
            .unwrap();
        assert!(cache_file.exists());

        // Now offline reader reads from cache
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let extracted = rt
            .block_on(reader.get_schema("minimax/h3-max/image-to-video"))
            .unwrap();
        assert_eq!(
            extracted.endpoint_id.as_deref(),
            Some("minimax/h3-max/image-to-video")
        );
        assert_eq!(extracted.resolutions, vec!["480P", "768P", "1080P"]);
        assert_eq!(extracted.durations, vec!["5", "10"]);
    }

    #[test]
    fn test_cost_estimate_only_when_the_price_is_known() {
        // No invented prices: unknown stays unknown, and the card says so.
        assert_eq!(estimate_cost(None, 1, None), None);
        assert_eq!(
            estimate_cost(Some(&PriceHint::PerImage(0.04)), 2, None),
            Some(0.08)
        );
        assert_eq!(
            estimate_cost(Some(&PriceHint::PerVideoSecond(0.1)), 1, Some(5)),
            Some(0.5)
        );
        assert_eq!(
            estimate_cost(Some(&PriceHint::PerVideoSecond(0.1)), 1, None),
            None
        );
    }
}
