//! Named model families, and which endpoint does each operation.
//!
//! On fal every operation is its own endpoint (`meta/muse-image-2` creates,
//! `meta/muse-image-2/edit` edits), and a short name like "muse" names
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
use crate::tx;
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
    /// Dollars per 1024×1024 image, by quality. A family brings its own table
    /// in JSON; an empty map means the estimate declares the price unknown.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub price_by_quality: BTreeMap<String, f64>,
}

impl ModelFamily {
    fn with_quality_prices(mut self, prices: &[(&str, f64)]) -> Self {
        self.price_by_quality = prices
            .iter()
            .map(|(quality, usd)| (quality.to_string(), *usd))
            .collect();
        self
    }

    /// What is wrong with a family read from JSON, if anything. One bad entry
    /// is skipped; the rest of the catalog keeps working.
    pub fn problem(&self) -> Option<String> {
        if self.id.trim().is_empty() {
            return Some(tx!("no id", "sin id"));
        }
        if self.display_name.trim().is_empty() {
            return Some(tx!("no display name", "sin nombre visible"));
        }
        if self.endpoints.is_empty() {
            return Some(tx!("no endpoints", "sin endpoints"));
        }
        for (operation, endpoint) in &self.endpoints {
            let looks_like_fal = endpoint.contains('/')
                && !endpoint.trim().is_empty()
                && !endpoint.chars().any(char::is_whitespace);
            if !looks_like_fal {
                return Some(tx!(
                    "the endpoint of \"{}\" does not look like a fal id: \"{endpoint}\"",
                    "el endpoint de «{}» no parece un id de fal: «{endpoint}»",
                    operation.label()
                ));
            }
        }
        None
    }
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

fn report_once(warning: &str) {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let warned = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    let mut warned = warned.lock().unwrap_or_else(|e| e.into_inner());
    if warned.insert(warning.to_string()) {
        tracing::warn!(target: "blazer::generation", "{warning}");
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
    /// The family's per-quality 1024×1024 table; empty when it has none.
    pub price_by_quality: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationCatalog {
    pub families: Vec<ModelFamily>,
    /// Problems found while reading `generation-models.json`; the baked
    /// families still work. `load()` reports each once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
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
        price_by_quality: BTreeMap::new(),
    }
}

impl GenerationCatalog {
    /// The families Blazer knows by name. Endpoints checked against fal's
    /// published schemas on 2026-12-17 (Muse), 2026-12-18 (Muse continue-video),
    /// 2026-11-14 (GPT Image 2.6) and 2026-10-02 (the rest).
    pub fn baked() -> Self {
        use GenerationKind::{Image, Video};
        use GenerationOperation::*;
        Self {
            families: vec![
                fal_family(
                    "muse",
                    "Muse Image 2",
                    Image,
                    &[
                        (CreateImage, "meta/muse-image-2"),
                        (EditImage, "meta/muse-image-2/edit"),
                    ],
                    &["muse-image", "muse-image-2"],
                ),
                fal_family(
                    "flare",
                    "GPT Image 2.6 Flare",
                    Image,
                    &[
                        (CreateImage, "openai/gpt-image-2.6/flare/text-to-image"),
                        (EditImage, "openai/gpt-image-2.6/flare/edit"),
                    ],
                    &["gpt-image-flare"],
                )
                // fal publishes one real-world 1024×1024 figure for 2.6:
                // ~$0.053 at high quality and low reasoning (family page,
                // read 2026-11-14). No low/medium/xhigh/max table is
                // published, so those qualities honestly say «unknown».
                .with_quality_prices(&[("high", 0.053)]),
                fal_family(
                    "sunburst",
                    "GPT Image 2.6 Sunburst",
                    Image,
                    &[
                        (CreateImage, "openai/gpt-image-2.6/sunburst/text-to-image"),
                        (EditImage, "openai/gpt-image-2.6/sunburst/edit"),
                    ],
                    &["gpt-image-sunburst"],
                )
                .with_quality_prices(&[("high", 0.053)]),
                // «muse» alone reaches this one when a video is asked for: see
                // `find_for`.
                fal_family(
                    "muse-video",
                    "Muse Video 2",
                    Video,
                    &[
                        (TextToVideo, "meta/muse-video-2/text-to-video"),
                        (ImageToVideo, "meta/muse-video-2/image-to-video"),
                        (ReferenceToVideo, "meta/muse-video-2/reference-to-video"),
                        (EditVideo, "meta/muse-video-2/video-to-video"),
                        (ContinueVideo, "meta/muse-video-2/continue-video"),
                    ],
                    &["muse", "muse-video-2"],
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
            warnings: Vec::new(),
        }
    }

    /// `~/.blazer/generation-models.json` (or `BLAZER_GENERATION_MODELS_FILE`).
    pub fn home_path() -> Option<std::path::PathBuf> {
        if let Some(path) =
            std::env::var_os("BLAZER_GENERATION_MODELS_FILE").filter(|p| !p.is_empty())
        {
            return Some(std::path::PathBuf::from(path));
        }
        Some(crate::machine_guard::blazer_dir().join("generation-models.json"))
    }

    /// The baked families plus what the person's JSON adds or replaces. Read
    /// every time it is called (opening `/generacion`, a generation), so a new
    /// model does not need a restart.
    pub fn load() -> Self {
        let catalog = Self::home_path()
            .map(|path| Self::load_from(&path))
            .unwrap_or_else(Self::baked);
        for warning in &catalog.warnings {
            report_once(warning);
        }
        catalog
    }

    /// Like `load`, from an explicit path. Problems become `warnings` and the
    /// baked families stay usable; this function never fails.
    pub fn load_from(path: &std::path::Path) -> Self {
        let mut catalog = Self::baked();
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return catalog,
            Err(error) => {
                catalog
                    .warnings
                    .push(format!("{}: {error}", path.display()));
                return catalog;
            }
        };
        let value: serde_json::Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                // serde_json's message carries "at line N column M".
                catalog
                    .warnings
                    .push(format!("{}: {error}", path.display()));
                return catalog;
            }
        };
        let items = match value {
            serde_json::Value::Array(items) => items,
            serde_json::Value::Object(mut object) => {
                match object
                    .remove("families")
                    .or_else(|| object.remove("models"))
                {
                    Some(serde_json::Value::Array(items)) => items,
                    _ => {
                        catalog.warnings.push(format!(
                            "{}: expected a list of families (at the top level or under «families»)",
                            path.display()
                        ));
                        return catalog;
                    }
                }
            }
            _ => {
                catalog
                    .warnings
                    .push(format!("{}: expected a list of families", path.display()));
                return catalog;
            }
        };
        for (index, item) in items.into_iter().enumerate() {
            let family = match serde_json::from_value::<ModelFamily>(item) {
                Ok(family) => family,
                Err(error) => {
                    catalog.warnings.push(format!(
                        "{}: familia #{}: {error}",
                        path.display(),
                        index + 1
                    ));
                    continue;
                }
            };
            if let Some(problem) = family.problem() {
                catalog.warnings.push(format!(
                    "{}: familia «{}»: {problem}",
                    path.display(),
                    family.id
                ));
                continue;
            }
            match catalog
                .families
                .iter_mut()
                .find(|existing| existing.id.eq_ignore_ascii_case(&family.id))
            {
                Some(existing) => *existing = family,
                None => catalog.families.push(family),
            }
        }
        catalog
    }

    pub fn find(&self, query: &str) -> Option<&ModelFamily> {
        self.families.iter().find(|f| f.matches(query))
    }

    /// Like `find`, among the families of one kind: a maker can have an image
    /// model and a video model under one name («muse»), and what is being made
    /// says which one is meant.
    pub fn find_for(&self, query: &str, kind: GenerationKind) -> Option<&ModelFamily> {
        self.families_for(kind).find(|f| f.matches(query))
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
            return Err(tx!("the model is missing", "falta el modelo"));
        }
        if let Some(model) = q.strip_prefix("openrouter:") {
            return Ok(ResolvedModel {
                provider: GenerationProvider::OpenRouter,
                target: model.trim().to_string(),
                display_name: model.trim().to_string(),
                price: None,
                price_by_quality: BTreeMap::new(),
            });
        }
        let bare = q.strip_prefix("fal:").unwrap_or(q);
        if let Some(family) = self.find_for(bare, op.kind()).or_else(|| self.find(bare)) {
            if family.kind != op.kind() {
                return Err(tx!(
                    "{} is a {} model, not a {}",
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
                    price_by_quality: family.price_by_quality.clone(),
                }),
                None => Err(tx!(
                    "{} does not know \"{}\"; it knows: {}",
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
                price_by_quality: BTreeMap::new(),
            });
        }
        Err(tx!(
            "I do not know the model \"{q}\". Known: {}. A fal endpoint (with \"/\") or \"openrouter:<model>\" works too",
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
    fn flare_and_sunburst_resolve_to_gpt_image_26() {
        let catalog = GenerationCatalog::baked();
        for (name, model, shown) in [
            ("flare", "flare", "GPT Image 2.6 Flare"),
            ("gpt-image-flare", "flare", "GPT Image 2.6 Flare"),
            ("sunburst", "sunburst", "GPT Image 2.6 Sunburst"),
            ("gpt-image-sunburst", "sunburst", "GPT Image 2.6 Sunburst"),
        ] {
            let create = catalog.resolve(name, CreateImage).unwrap();
            assert_eq!(
                create.target,
                format!("openai/gpt-image-2.6/{model}/text-to-image")
            );
            assert_eq!(create.display_name, shown);
            let edit = catalog.resolve(name, EditImage).unwrap();
            assert_eq!(edit.target, format!("openai/gpt-image-2.6/{model}/edit"));
        }
    }

    #[test]
    fn families_are_added_and_replaced_from_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(
            &path,
            r#"{
                "families": [
                    {
                        "id": "flare",
                        "display_name": "GPT Image 2.7 Flare",
                        "provider": "fal",
                        "kind": "image",
                        "endpoints": {
                            "create_image": "openai/gpt-image-2.7/flare/text-to-image",
                            "edit_image": "openai/gpt-image-2.7/flare/edit"
                        },
                        "aliases": ["gpt-image-flare"],
                        "price_by_quality": {"high": 0.07}
                    },
                    {
                        "id": "banana",
                        "display_name": "Nano Banana Pro",
                        "provider": "fal",
                        "kind": "image",
                        "endpoints": {"create_image": "fal-ai/nano-banana-pro/text-to-image"},
                        "aliases": ["banana"]
                    }
                ]
            }"#,
        )
        .unwrap();
        let catalog = GenerationCatalog::load_from(&path);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert_eq!(
            catalog.find("flare").unwrap().display_name,
            "GPT Image 2.7 Flare",
            "a family with the same id replaces the baked one"
        );
        assert_eq!(
            catalog.resolve("flare", CreateImage).unwrap().target,
            "openai/gpt-image-2.7/flare/text-to-image"
        );
        assert_eq!(catalog.find("banana").unwrap().id, "banana");
        assert_eq!(
            catalog.families.iter().filter(|f| f.id == "flare").count(),
            1,
            "replaced, not appended"
        );
        assert_eq!(
            catalog.find("flare").unwrap().price_by_quality["high"],
            0.07
        );
        let resolved = catalog.resolve("flare", CreateImage).unwrap();
        assert_eq!(
            resolved.price_by_quality["high"], 0.07,
            "the price table travels with the resolved model"
        );
        assert!(
            catalog
                .resolve("banana", CreateImage)
                .unwrap()
                .price_by_quality
                .is_empty(),
            "a family without a table declares the price unknown"
        );
    }

    #[test]
    fn a_broken_models_file_warns_and_keeps_the_baked_families() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(&path, "{ \"families\": [ oops").unwrap();
        let catalog = GenerationCatalog::load_from(&path);
        assert_eq!(catalog.families, GenerationCatalog::baked().families);
        let warnings = catalog.warnings.join(" | ");
        assert!(
            warnings.contains("line") || warnings.contains("column"),
            "a syntax error says where: {warnings}"
        );
    }

    #[test]
    fn a_family_with_a_bad_endpoint_is_skipped_with_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(
            &path,
            r#"{"families": [
                {"id": "good", "display_name": "Good", "provider": "fal", "kind": "image",
                 "endpoints": {"create_image": "fal-ai/good/text-to-image"}},
                {"id": "bad", "display_name": "Bad", "provider": "fal", "kind": "image",
                 "endpoints": {"create_image": "not-an-endpoint"}}
            ]}"#,
        )
        .unwrap();
        let catalog = GenerationCatalog::load_from(&path);
        assert!(catalog.find("good").is_some(), "the valid one still loads");
        assert!(
            catalog.find("bad").is_none(),
            "a family whose endpoint is not a fal id is not used"
        );
        let warnings = catalog.warnings.join(" | ");
        assert!(warnings.contains("bad"), "{warnings}");
        assert!(
            catalog.find("flare").is_some(),
            "the baked families are still there"
        );
    }

    #[test]
    fn a_family_picks_the_endpoint_for_the_operation() {
        let catalog = GenerationCatalog::baked();
        assert_eq!(
            catalog.resolve("muse", CreateImage).unwrap().target,
            "meta/muse-image-2"
        );
        assert_eq!(
            catalog.resolve("Muse", EditImage).unwrap().target,
            "meta/muse-image-2/edit"
        );
        // One name, two models: what is being made says which.
        assert_eq!(
            catalog.resolve("muse", TextToVideo).unwrap().target,
            "meta/muse-video-2/text-to-video"
        );
        assert_eq!(
            catalog.resolve("muse-video", EditVideo).unwrap().target,
            "meta/muse-video-2/video-to-video"
        );
        // The first Muse Image still runs for whoever asks for it by its id.
        assert_eq!(
            catalog
                .resolve("meta/muse-image/text-to-image", CreateImage)
                .unwrap()
                .target,
            "meta/muse-image/text-to-image"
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
            .resolve("flare", TextToVideo)
            .unwrap_err();
        assert!(error.contains("imagen"), "{error}");
    }

    #[test]
    fn continue_video_resolves_where_the_family_knows_it_and_says_so_where_it_does_not() {
        // Read through serde, the way a saved catalog file names the operation.
        let op: GenerationOperation = serde_json::from_str("\"continue_video\"").unwrap();
        let catalog = GenerationCatalog::baked();
        assert_eq!(
            catalog.resolve("muse-video", op).unwrap().target,
            "meta/muse-video-2/continue-video"
        );
        assert_eq!(
            catalog.resolve("muse", op).unwrap().target,
            "meta/muse-video-2/continue-video",
            "«muse» reaches the video model when a video is asked for"
        );
        let error = catalog.resolve("seedance", op).unwrap_err();
        assert!(error.contains("no sabe"), "{error}");
        assert!(
            error.contains("Texto a vídeo"),
            "it says what the family can do instead: {error}"
        );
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

    #[test]
    fn a_refusal_of_the_catalog_is_said_in_the_persons_language() {
        let catalog = GenerationCatalog::baked();
        let english = crate::lang::with_spanish(false, || {
            (
                catalog.resolve("", CreateImage).unwrap_err(),
                catalog.resolve("veo", TextToVideo).unwrap_err(),
                catalog.resolve("nonsense", CreateImage).unwrap_err(),
            )
        });
        assert_eq!(english.0, "the model is missing");
        assert!(
            english.1.contains("does not know \"Text to video\""),
            "{}",
            english.1
        );
        assert!(
            english.2.contains("I do not know the model \"nonsense\""),
            "{}",
            english.2
        );
        assert!(
            catalog
                .resolve("nonsense", CreateImage)
                .unwrap_err()
                .contains("no conozco el modelo «nonsense»")
        );
    }
}
