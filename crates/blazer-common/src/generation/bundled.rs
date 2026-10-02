//! fal schemas for the catalog's endpoints, shipped inside the binary.
//!
//! The prompt tells the agent what each tier accepts (efforts, durations,
//! shapes) when a session starts, and the TUI's tier modal lists the same.
//! Neither should need the network to do that, and a known endpoint should
//! not cost a schema download on every first call. Unknown endpoints still go
//! through `FalSchemaReader` (fetched and cached).
//!
//! These are the files fetched from fal on 2026-10-02 into
//! `fixtures/fal_schemas/`; a test checks every catalog endpoint is here.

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
    "meta/muse-image/text-to-image" => "meta__muse-image__text-to-image.json",
    "meta/muse-image/edit" => "meta__muse-image__edit.json",
    "openai/gpt-image-2.5/flare/text-to-image" => "openai__gpt-image-2.5__flare__text-to-image.json",
    "openai/gpt-image-2.5/flare/edit" => "openai__gpt-image-2.5__flare__edit.json",
    "openai/gpt-image-2.5/sunburst/text-to-image" => "openai__gpt-image-2.5__sunburst__text-to-image.json",
    "openai/gpt-image-2.5/sunburst/edit" => "openai__gpt-image-2.5__sunburst__edit.json",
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
    fn muse_has_no_effort_and_flare_does() {
        // Checked against fal's schemas 2026-10-02: Muse takes no quality at
        // all, so its tier has no effort to set.
        let muse = bundled_parsed("meta/muse-image/text-to-image").unwrap();
        assert!(!muse.properties.contains_key("quality"));
        let flare = bundled_parsed("openai/gpt-image-2.5/flare/text-to-image").unwrap();
        assert_eq!(
            flare.properties["quality"].enum_values,
            ["auto", "low", "medium", "high", "xhigh", "max"]
        );
    }
}
