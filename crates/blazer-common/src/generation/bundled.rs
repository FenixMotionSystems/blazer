//! fal schemas for the catalog's endpoints, shipped inside the binary.
//!
//! The prompt tells the agent what each tier accepts (efforts, durations,
//! shapes) when a session starts, and the TUI's tier modal lists the same.
//! Neither should need the network to do that, and a known endpoint should
//! not cost a schema download on every first call. Unknown endpoints still go
//! through `FalSchemaReader` (fetched and cached).
//!
//! The Muse files were fetched from fal on 2026-12-17 (continue-video on
//! 2026-12-18), the GPT Image 2.6 ones on 2026-11-14 and the rest on
//! 2026-10-02. A test checks every catalog endpoint is here.

macro_rules! bundled {
    ($($endpoint:literal => $file:literal),* $(,)?) => {
        /// The schema JSON fal published for `endpoint`, if it ships here.
        pub fn bundled_schema(endpoint: &str) -> Option<&'static str> {
            match endpoint {
                $($endpoint => Some(include_str!(concat!("../../fixtures/fal_schemas/", $file))),)*
                _ => None,
            }
        }

        pub fn bundled_endpoints() -> &'static [&'static str] {
            &[$($endpoint),*]
        }
    };
}

bundled! {
    "meta/muse-image-2" => "meta__muse-image-2.json",
    "meta/muse-image-2/edit" => "meta__muse-image-2__edit.json",
    "meta/muse-video-2/text-to-video" => "meta__muse-video-2__text-to-video.json",
    "meta/muse-video-2/image-to-video" => "meta__muse-video-2__image-to-video.json",
    "meta/muse-video-2/reference-to-video" => "meta__muse-video-2__reference-to-video.json",
    "meta/muse-video-2/video-to-video" => "meta__muse-video-2__video-to-video.json",
    "meta/muse-video-2/continue-video" => "meta__muse-video-2__continue-video.json",
    "openai/gpt-image-2.6/flare/text-to-image" => "openai__gpt-image-2.6__flare__text-to-image.json",
    "openai/gpt-image-2.6/flare/edit" => "openai__gpt-image-2.6__flare__edit.json",
    "openai/gpt-image-2.6/sunburst/text-to-image" => "openai__gpt-image-2.6__sunburst__text-to-image.json",
    "openai/gpt-image-2.6/sunburst/edit" => "openai__gpt-image-2.6__sunburst__edit.json",
    "bytedance/seedance-2.0/text-to-video" => "bytedance__seedance-2.0__text-to-video.json",
    "bytedance/seedance-2.0/image-to-video" => "bytedance__seedance-2.0__image-to-video.json",
    "bytedance/seedance-2.0/reference-to-video" => "bytedance__seedance-2.0__reference-to-video.json",
    "alibaba/wan-3.0/text-to-video" => "alibaba__wan-3.0__text-to-video.json",
    "alibaba/wan-3.0/reference-to-video" => "alibaba__wan-3.0__reference-to-video.json",
    "minimax/h3/text-to-video" => "minimax__h3__text-to-video.json",
    "minimax/h3/reference-to-video" => "minimax__h3__reference-to-video.json",
    "minimax/h3-max/image-to-video" => "minimax__h3-max__image-to-video.json",
    "fal-ai/kling-video/v3/pro/image-to-video" => "fal-ai__kling-video__v3__pro__image-to-video.json",
    "fal-ai/veo3.1/first-last-frame-to-video" => "fal-ai__veo3.1__first-last-frame-to-video.json",
    "google/gemini-omni-flash/edit" => "google__gemini-omni-flash__edit.json",
}

/// The parsed schema for a bundled endpoint.
pub fn bundled_parsed(endpoint: &str) -> Option<super::schema::ExtractedFalSchema> {
    super::schema::FalSchemaReader::parse_schema_str(bundled_schema(endpoint)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_catalog_endpoint_ships_with_its_schema() {
        for family in super::super::GenerationCatalog::baked().families {
            for endpoint in family.endpoints.values() {
                let parsed = bundled_parsed(endpoint)
                    .unwrap_or_else(|| panic!("{endpoint} is in the catalog but not bundled"));
                assert!(parsed.properties.contains_key("prompt"), "{endpoint}");
            }
        }
    }

    #[test]
    fn gpt_image_26_openapi_31_reads_every_new_parameter() {
        // fal published 2.6 as OpenAPI 3.1.0: nullable values are `anyOf`
        // with a `null` branch, and every switch has its default in the schema.
        for endpoint in [
            "openai/gpt-image-2.6/flare/text-to-image",
            "openai/gpt-image-2.6/flare/edit",
            "openai/gpt-image-2.6/sunburst/text-to-image",
            "openai/gpt-image-2.6/sunburst/edit",
        ] {
            let parsed =
                bundled_parsed(endpoint).unwrap_or_else(|| panic!("{endpoint} is not bundled"));
            let reasoning = &parsed.properties["reasoning_effort"];
            assert_eq!(
                reasoning.enum_values,
                ["low", "medium", "high"],
                "{endpoint}"
            );
            assert_eq!(reasoning.default_value, Some("high".into()), "{endpoint}");
            assert_eq!(
                parsed.properties["enable_safety_checker"]
                    .type_name
                    .as_deref(),
                Some("boolean"),
                "{endpoint}"
            );
            assert_eq!(
                parsed.properties["enable_safety_checker"].default_value,
                Some(true.into()),
                "{endpoint}"
            );
            let output = &parsed.properties["output_format"];
            assert!(
                output.enum_values.contains(&"gif".to_string()),
                "{endpoint}"
            );
            assert_eq!(output.default_value, Some("png".into()), "{endpoint}");
            assert_eq!(
                parsed.properties["frame_count"].type_name.as_deref(),
                Some("integer"),
                "{endpoint}"
            );
            assert_eq!(
                parsed.properties["frame_count"].default_value,
                Some(9.into()),
                "{endpoint}"
            );
            assert_eq!(
                parsed.properties["frame_duration_ms"].default_value,
                Some(200.into()),
                "{endpoint}"
            );
            if endpoint.ends_with("/edit") {
                assert_eq!(
                    parsed.properties["markup_image_url"].type_name.as_deref(),
                    Some("string"),
                    "{endpoint}: nullable via anyOf"
                );
                assert_eq!(
                    parsed.properties["mask_url"].type_name.as_deref(),
                    Some("string"),
                    "{endpoint}: nullable via anyOf"
                );
            }
            assert_eq!(
                parsed.properties["quality"].default_value,
                Some("high".into())
            );
        }
    }

    #[test]
    fn muse_has_no_effort_and_flare_does() {
        // Checked against fal's schemas (2.6 on 2026-11-14): Muse takes no
        // quality at all, so its tier has no effort to set.
        let muse = bundled_parsed("meta/muse-image-2").unwrap();
        assert!(!muse.properties.contains_key("quality"));
        let flare = bundled_parsed("openai/gpt-image-2.6/flare/text-to-image").unwrap();
        assert_eq!(
            flare.properties["quality"].enum_values,
            ["auto", "low", "medium", "high", "xhigh", "max"]
        );
    }
}
