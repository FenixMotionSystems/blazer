//! Named model families, and which endpoint does each operation.
//!
//! On fal every operation is its own endpoint (`meta/muse-image/text-to-image`
//! creates, `meta/muse-image/edit` edits), and a short name like "muse" names
//! the model, not an endpoint. A family maps each operation it can do to the
//! endpoint that does it.
//!
//! Field names and accepted values are NOT kept here: they come from each
//! endpoint's schema (`fal_input.rs`). The first version of this catalog kept
//! them by hand and got them wrong — labels sent as values, the image to edit
//! routed to the create endpoint. Every endpoint below has its schema in
//! `fixtures/fal_schemas/`, and a test fails if one does not.
//!
//! An endpoint id that is not in any family still works: the tools accept a
//! raw fal endpoint id or an `openrouter:` model id.

use super::types::{GenerationKind, GenerationOperation, GenerationProvider};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What one call is known to cost, when it is known.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PriceHint {
    PerImage(f64),
    PerVideoSecond(f64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelFamily {
    /// Short name people and the agent use: "muse", "seedance".
    pub id: String,
    pub display_name: String,
    pub provider: GenerationProvider,
    pub kind: GenerationKind,
    pub endpoints: BTreeMap<GenerationOperation, String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<PriceHint>,
}

impl ModelFamily {
    fn matches(&self, query: &str) -> bool {
        let q = query.trim();
        self.id.eq_ignore_ascii_case(q)
            || self.display_name.eq_ignore_ascii_case(q)
            || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(q))
            || self.endpoints.values().any(|e| e.eq_ignore_ascii_case(q))
    }

    pub fn operations(&self) -> Vec<GenerationOperation> {
        self.endpoints.keys().copied().collect()
    }
}

/// A model reference resolved to something a client can call.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedModel {
    pub provider: GenerationProvider,
    /// fal endpoint id, or OpenRouter model id.
    pub target: String,
    /// What to show the person: "Muse Image", or the raw id.
    pub display_name: String,
    pub price: Option<PriceHint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationCatalog {
    pub families: Vec<ModelFamily>,
}

impl Default for GenerationCatalog {
    fn default() -> Self {
        Self::baked()
    }
}

fn fal_family(
    id: &str,
    display_name: &str,
    kind: GenerationKind,
    endpoints: &[(GenerationOperation, &str)],
    aliases: &[&str],
) -> ModelFamily {
    ModelFamily {
        id: id.into(),
        display_name: display_name.into(),
        provider: GenerationProvider::Fal,
        kind,
        endpoints: endpoints
            .iter()
            .map(|(op, e)| (*op, e.to_string()))
            .collect(),
        aliases: aliases.iter().map(|a| a.to_string()).collect(),
        price: None,
    }
}

impl GenerationCatalog {
    /// The families Blazer knows by name. Endpoints checked against fal's
    /// published schemas on 2026-10-02.
    pub fn baked() -> Self {
        use GenerationKind::{Image, Video};
        use GenerationOperation::*;
        Self {
            families: vec![
                fal_family(
                    "muse",
                    "Muse Image",
                    Image,
                    &[
                        (CreateImage, "meta/muse-image/text-to-image"),
                        (EditImage, "meta/muse-image/edit"),
                    ],
                    &["muse-image"],
                ),
                fal_family(
                    "flare",
                    "GPT Image 2.5 Flare",
                    Image,
                    &[
                        (CreateImage, "openai/gpt-image-2.5/flare/text-to-image"),
                        (EditImage, "openai/gpt-image-2.5/flare/edit"),
                    ],
                    &["gpt-image-flare"],
                ),
                fal_family(
                    "sunburst",
                    "GPT Image 2.5 Sunburst",
                    Image,
                    &[
                        (CreateImage, "openai/gpt-image-2.5/sunburst/text-to-image"),
                        (EditImage, "openai/gpt-image-2.5/sunburst/edit"),
                    ],
                    &["gpt-image-sunburst"],
                ),
                fal_family(
                    "seedance",
                    "Seedance 2.0",
                    Video,
                    &[
                        (TextToVideo, "bytedance/seedance-2.0/text-to-video"),
                        (ImageToVideo, "bytedance/seedance-2.0/image-to-video"),
                        (
                            ReferenceToVideo,
                            "bytedance/seedance-2.0/reference-to-video",
                        ),
                    ],
                    &["seedance-2"],
                ),
                fal_family(
                    "wan",
                    "Wan 3.0",
                    Video,
                    &[
                        (TextToVideo, "alibaba/wan-3.0/text-to-video"),
                        (ReferenceToVideo, "alibaba/wan-3.0/reference-to-video"),
                    ],
                    &["wan-3"],
                ),
                fal_family(
                    "h3",
                    "MiniMax H3",
                    Video,
                    &[
                        (TextToVideo, "minimax/h3/text-to-video"),
                        (ReferenceToVideo, "minimax/h3/reference-to-video"),
                    ],
                    &["minimax-h3"],
                ),
                fal_family(
                    "h3-max",
                    "MiniMax H3 Max",
                    Video,
                    &[(ImageToVideo, "minimax/h3-max/image-to-video")],
                    &["h3max"],
                ),
                fal_family(
                    "kling",
                    "Kling 3.0 Pro",
                    Video,
                    &[(ImageToVideo, "fal-ai/kling-video/v3/pro/image-to-video")],
                    &["kling-3"],
                ),
                fal_family(
                    "veo",
                    "Veo 3.1 (primer y último fotograma)",
                    Video,
                    &[(ImageToVideo, "fal-ai/veo3.1/first-last-frame-to-video")],
                    &["veo-3.1"],
                ),
                fal_family(
                    "omni",
                    "Gemini Omni Flash",
                    Video,
                    &[(EditVideo, "google/gemini-omni-flash/edit")],
                    &["gemini-omni"],
                ),
            ],
        }
    }

    pub fn find(&self, query: &str) -> Option<&ModelFamily> {
        self.families.iter().find(|f| f.matches(query))
    }

    pub fn families_for(&self, kind: GenerationKind) -> impl Iterator<Item = &ModelFamily> {
        self.families.iter().filter(move |f| f.kind == kind)
    }

    /// Resolve what the agent or the person named into a callable target:
    ///
    /// - `openrouter:<model>` → that OpenRouter model;
    /// - a family name or alias ("muse") → the family's endpoint for `op`;
    /// - `fal:<endpoint>` or any id with a `/` → that fal endpoint as is.
    pub fn resolve(&self, query: &str, op: GenerationOperation) -> Result<ResolvedModel, String> {
        let q = query.trim();
        if q.is_empty() {
            return Err("falta el modelo".into());
        }
        if let Some(model) = q.strip_prefix("openrouter:") {
            return Ok(ResolvedModel {
                provider: GenerationProvider::OpenRouter,
                target: model.trim().to_string(),
                display_name: model.trim().to_string(),
                price: None,
            });
        }
        let bare = q.strip_prefix("fal:").unwrap_or(q);
        if let Some(family) = self.find(bare) {
            if family.kind != op.kind() {
                return Err(format!(
                    "{} es un modelo de {}, no de {}",
                    family.display_name,
                    family.kind.label().to_lowercase(),
                    op.kind().label().to_lowercase()
                ));
            }
            return match family.endpoints.get(&op) {
                Some(endpoint) => Ok(ResolvedModel {
                    provider: family.provider.clone(),
                    target: endpoint.clone(),
                    display_name: family.display_name.clone(),
                    price: family.price.clone(),
                }),
                None => Err(format!(
                    "{} no sabe «{}»; sabe: {}",
                    family.display_name,
                    op.label(),
                    family
                        .operations()
                        .iter()
                        .map(|o| o.label())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            };
        }
        if bare.contains('/') {
            return Ok(ResolvedModel {
                provider: GenerationProvider::Fal,
                target: bare.to_string(),
                display_name: bare.to_string(),
                price: None,
            });
        }
        Err(format!(
            "no conozco el modelo «{q}». Conocidos: {}. También vale un endpoint de fal (con «/») o «openrouter:<modelo>»",
            self.families.iter().map(|f| f.id.as_str()).collect::<Vec<_>>().join(", ")
        ))
    }
}

/// Rough cost of a call, when the price is known.
pub fn estimate_cost(
    price: Option<&PriceHint>,
    images: u32,
    video_secs: Option<u32>,
) -> Option<f64> {
    match price? {
        PriceHint::PerImage(each) => Some(each * images.max(1) as f64),
        PriceHint::PerVideoSecond(each) => Some(each * video_secs? as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GenerationOperation::*;

    #[test]
    fn every_catalog_endpoint_has_a_real_schema_on_file() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/fal_schemas");
        for family in GenerationCatalog::baked().families {
            for (op, endpoint) in &family.endpoints {
                let file = dir.join(format!("{}.json", endpoint.replace('/', "__")));
                assert!(
                    file.exists(),
                    "{} {:?} → {endpoint}: no schema at {file:?}; fetch it from fal before adding the endpoint",
                    family.id,
                    op
                );
            }
        }
    }

    #[test]
    fn a_family_picks_the_endpoint_for_the_operation() {
        let catalog = GenerationCatalog::baked();
        assert_eq!(
            catalog.resolve("muse", CreateImage).unwrap().target,
            "meta/muse-image/text-to-image"
        );
        assert_eq!(
            catalog.resolve("Muse", EditImage).unwrap().target,
            "meta/muse-image/edit"
        );
        assert_eq!(
            catalog.resolve("seedance", ImageToVideo).unwrap().target,
            "bytedance/seedance-2.0/image-to-video"
        );
    }

    #[test]
    fn an_operation_the_family_lacks_says_what_it_can_do() {
        let error = GenerationCatalog::baked()
            .resolve("veo", TextToVideo)
            .unwrap_err();
        assert!(error.contains("Imagen a vídeo"), "{error}");
        let error = GenerationCatalog::baked()
            .resolve("muse", TextToVideo)
            .unwrap_err();
        assert!(error.contains("imagen"), "{error}");
    }

    #[test]
    fn raw_ids_pass_through_to_their_provider() {
        let catalog = GenerationCatalog::baked();
        let fal = catalog
            .resolve("fal-ai/some-new/model", CreateImage)
            .unwrap();
        assert_eq!(fal.provider, GenerationProvider::Fal);
        assert_eq!(fal.target, "fal-ai/some-new/model");
        let or = catalog
            .resolve("openrouter:google/veo-3.1", ImageToVideo)
            .unwrap();
        assert_eq!(or.provider, GenerationProvider::OpenRouter);
        assert_eq!(or.target, "google/veo-3.1");
        assert!(catalog.resolve("nonsense", CreateImage).is_err());
    }
}
