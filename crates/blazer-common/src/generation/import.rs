//! Adding a generation model by its fal id, without editing JSON by hand.
//!
//! A family in `generation-models.json` maps each operation it can do to the
//! fal endpoint that does it. Writing that by hand means guessing which
//! endpoints the model publishes, and a family without its schema offers no
//! qualities or resolutions. fal publishes an OpenAPI schema per endpoint
//! (`https://fal.ai/api/openapi/queue/openapi.json?endpoint_id=…`, the same
//! URL `FalSchemaReader` downloads for an unknown endpoint), so the endpoints
//! and their parameters can be read instead of guessed.
//!
//! Nothing is written until every schema has been fetched and understood: an
//! id fal does not publish, or a schema that cannot be read, leaves
//! `generation-models.json` exactly as it was.

use super::catalog::ModelFamily;
use super::schema::{ExtractedFalSchema, FalSchemaReader};
use super::types::{GenerationKind, GenerationOperation, GenerationProvider};
use crate::tx;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// fal's public schema host, overridable for tests and for anyone mirroring it.
pub const DEFAULT_OPENAPI_BASE: &str = "https://fal.ai";

/// Where fal publishes each operation of a model, as the last segment of the
/// endpoint id. `edit` is both an image and a video endpoint; its schema says
/// which one it is.
const SUFFIXES: &[(GenerationOperation, &str)] = &[
    (GenerationOperation::CreateImage, "text-to-image"),
    (GenerationOperation::EditImage, "edit"),
    (GenerationOperation::TextToVideo, "text-to-video"),
    (GenerationOperation::ImageToVideo, "image-to-video"),
    (GenerationOperation::ReferenceToVideo, "reference-to-video"),
];

/// The base URL to ask for schemas: `BLAZER_FAL_OPENAPI_BASE`, or fal itself.
pub fn openapi_base() -> String {
    std::env::var("BLAZER_FAL_OPENAPI_BASE")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_OPENAPI_BASE.to_string())
}

/// Where the schemas of imported models are kept: next to the JSON, so the
/// pair travels together (and `generation-models.json` never points at
/// schemas in a cache folder nobody can find).
pub fn schemas_dir(models_path: &Path) -> PathBuf {
    models_path
        .parent()
        .map(|parent| parent.join("generation-schemas"))
        .unwrap_or_else(|| PathBuf::from("generation-schemas"))
}

/// Why an import did not happen, in a form that can be said in either
/// language.
///
/// The reader is a person — the TUI's `/model generation`, the web's Ajustes —
/// and the interface has a language; one crate below them there is nobody to
/// ask. So the facts travel and [`FalImportError::text`] words them in the
/// language the surface hands it, the same way `provider_error` labels and the
/// peer refusals do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FalImportError {
    /// There is no home folder to keep `generation-models.json` in.
    NoHome,
    MissingId,
    IdHasSpaces { input: String },
    IdWithoutOwner { model: String },
    /// A downloaded schema could not be written beside the JSON.
    SchemaNotSaved { endpoint: String, error: String },
    /// fal could not be asked about an endpoint.
    Unreachable { endpoint: String, error: String },
    Unreadable { endpoint: String, error: String },
    NoParameters { endpoint: String },
    UnknownOperation { endpoint: String },
    NothingPublished { model: String, tried: Vec<String> },
    CannotDescribe { model: String, problem: String },
    /// The catalog file itself refused the write (unparseable, not writable).
    Catalog { error: String },
}

impl FalImportError {
    /// The same refusal, in the language of the surface reading it. Anything
    /// that is not English reads Spanish, which is the interface's own default.
    pub fn text(&self, lang: &str) -> String {
        let english = lang.trim().to_ascii_lowercase().starts_with("en");
        match self {
            FalImportError::NoHome if english => {
                "there is no home folder to keep generation-models.json in".to_string()
            }
            FalImportError::NoHome => {
                "no hay carpeta de inicio donde guardar generation-models.json".to_string()
            }
            FalImportError::MissingId if english => "the fal model's id is missing".to_string(),
            FalImportError::MissingId => "falta el id del modelo de fal".to_string(),
            FalImportError::IdHasSpaces { input } if english => {
                format!("«{input}» is not a fal id: an id carries no spaces")
            }
            FalImportError::IdHasSpaces { input } => {
                format!("«{input}» no es un id de fal: un id no lleva espacios")
            }
            FalImportError::IdWithoutOwner { model } if english => format!(
                "«{model}» is not a fal id: it carries the vendor part, like \
                 «microsoft/mai-image-2.7»"
            ),
            FalImportError::IdWithoutOwner { model } => format!(
                "«{model}» no es un id de fal: lleva la parte del proveedor, como \
                 «microsoft/mai-image-2.7»"
            ),
            FalImportError::SchemaNotSaved { endpoint, error } if english => format!(
                "the schema of «{endpoint}» could not be saved beside the JSON: {error}"
            ),
            FalImportError::SchemaNotSaved { endpoint, error } => format!(
                "no se pudo guardar el esquema de «{endpoint}» junto al JSON: {error}"
            ),
            FalImportError::Unreachable { endpoint, error } if english => {
                format!("fal could not be asked about «{endpoint}»: {error}")
            }
            FalImportError::Unreachable { endpoint, error } => {
                format!("no se pudo preguntar a fal por «{endpoint}»: {error}")
            }
            FalImportError::Unreadable { endpoint, error } if english => {
                format!("the schema of «{endpoint}» cannot be read: {error}")
            }
            FalImportError::Unreadable { endpoint, error } => {
                format!("no se entiende el esquema de «{endpoint}»: {error}")
            }
            FalImportError::NoParameters { endpoint } if english => format!(
                "the schema of «{endpoint}» cannot be read: it carries no list of parameters"
            ),
            FalImportError::NoParameters { endpoint } => format!(
                "no se entiende el esquema de «{endpoint}»: no trae la lista de parámetros"
            ),
            FalImportError::UnknownOperation { endpoint } if english => {
                format!("«{endpoint}» is not an operation Blazer knows how to use")
            }
            FalImportError::UnknownOperation { endpoint } => {
                format!("«{endpoint}» no es una operación que Blazer sepa usar")
            }
            FalImportError::NothingPublished { model, tried } if english => format!(
                "fal publishes no endpoint for «{model}». Looked for: {}. If the model exists \
                 under other endpoint names, paste the whole endpoint.",
                tried.join(", ")
            ),
            FalImportError::NothingPublished { model, tried } => format!(
                "fal no publica ningún endpoint para «{model}». Busqué: {}. Si el modelo existe \
                 con otros nombres de endpoint, pega el endpoint entero.",
                tried.join(", ")
            ),
            FalImportError::CannotDescribe { model, problem } if english => {
                format!("the model «{model}» could not be described: {problem}")
            }
            FalImportError::CannotDescribe { model, problem } => {
                format!("el modelo «{model}» no se pudo describir: {problem}")
            }
            FalImportError::Catalog { error } if english => {
                format!("the catalog file could not be written: {error}")
            }
            FalImportError::Catalog { error } => {
                format!("no se pudo escribir el catálogo: {error}")
            }
        }
    }
}

/// The Spanish, for a caller with no interface in front of it (a log, a test).
impl std::fmt::Display for FalImportError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{}", self.text("es"))
    }
}

/// Add the model `model_id` to the catalog file the rest of Blazer reads.
pub async fn add_fal_model(model_id: &str) -> Result<ModelFamily, FalImportError> {
    let path = super::catalog::GenerationCatalog::home_path()
        .ok_or(FalImportError::NoHome)?;
    add_fal_model_at(&openapi_base(), &path, model_id).await
}

/// The model behind what the person pasted: an endpoint loses its last segment
/// (`…/mai-image-2.7/edit` → `…/mai-image-2.7`), so pasting either does the
/// same thing.
fn model_id_of(input: &str) -> String {
    let trimmed = input.trim().trim_end_matches('/');
    let bare = trimmed.strip_prefix("fal:").unwrap_or(trimmed);
    match bare.rsplit_once('/') {
        Some((parent, last))
            if !parent.is_empty()
                && SUFFIXES
                    .iter()
                    .any(|(_, suffix)| suffix.eq_ignore_ascii_case(last)) =>
        {
            parent.to_string()
        }
        _ => bare.to_string(),
    }
}

/// What to show as the model's name: `mai-image-2.7` → «Mai Image 2.7». fal's
/// own title is "Queue OpenAPI for …", which is not a name.
fn display_name_of(model_id: &str) -> String {
    let last = model_id.rsplit('/').next().unwrap_or(model_id);
    let words: Vec<String> = last
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        model_id.to_string()
    } else {
        words.join(" ")
    }
}

/// Which operation an endpoint is. `edit` is decided by the schema: a video
/// edit takes `video_url`, an image edit takes an image.
fn operation_of(suffix: &str, schema: &ExtractedFalSchema) -> Option<GenerationOperation> {
    match suffix {
        "text-to-image" => Some(GenerationOperation::CreateImage),
        "text-to-video" => Some(GenerationOperation::TextToVideo),
        "image-to-video" => Some(GenerationOperation::ImageToVideo),
        "reference-to-video" => Some(GenerationOperation::ReferenceToVideo),
        "edit" => {
            let takes_video = schema
                .properties
                .keys()
                .any(|field| field == "video_url" || field == "video_urls");
            let by_category = schema
                .category
                .as_deref()
                .is_some_and(|category| category.contains("video"));
            Some(if takes_video || by_category {
                GenerationOperation::EditVideo
            } else {
                GenerationOperation::EditImage
            })
        }
        _ => None,
    }
}

/// `add_fal_model` with the base URL and the catalog file given: what tests and
/// a server with its own file use.
///
/// fal publishes one schema per endpoint, so the endpoints are found by asking
/// for the ones each operation would live at; a 404 is "this model does not do
/// that". Every schema is read before anything is written: an id fal has never
/// heard of, or a schema that cannot be read, leaves both the JSON and the
/// cache untouched.
pub async fn add_fal_model_at(
    base: &str,
    models_path: &Path,
    model_id: &str,
) -> Result<ModelFamily, FalImportError> {
    let described = describe_fal_model_at(base, models_path, model_id).await?;
    let reader = FalSchemaReader::new(schemas_dir(models_path)).with_base_url(base);
    for (endpoint, text) in &described.schemas {
        reader
            .save_to_cache(endpoint, text)
            .map_err(|error| FalImportError::SchemaNotSaved {
                endpoint: endpoint.clone(),
                error: error.to_string(),
            })?;
    }
    save_family(models_path, &described.family)
        .map_err(|error| FalImportError::Catalog { error })?;
    // Importing an id the catalog already has is how a model is «refrescado»:
    // fal's schemas come down again and the file is rewritten. The rates come
    // from a cache of six hours (`pricing::TTL`), so without this the card keeps
    // pricing the endpoint with the rate fal published before, which is the one
    // reason somebody refreshes. One line, at the one place every import goes
    // through — the web's endpoint, `import_fal_model` and the designer's save
    // (lote 135d). Only this model's rates: the others stay priced (18-12).
    crate::generation::pricing::forget_fal_prices_for(described.family.endpoints.values());
    Ok(described.family)
}

/// A fal model as fal publishes it: the family its schemas describe, plus the
/// schema texts that belong beside it. **Nothing is written** — not the catalog
/// and not the cache.
///
/// Split out for the configuration designer (lote 40): the chat has to show the
/// family as a diff *before* the person saves it, so it needs the description
/// without the side effects. `add_fal_model_at` is this plus the write, which is
/// why the two can never describe a model differently.
#[derive(Debug, Clone, PartialEq)]
pub struct DescribedFalModel {
    pub family: ModelFamily,
    /// `(endpoint, schema text)` for every schema this call had to download.
    pub schemas: Vec<(String, String)>,
}

/// The description half of [`add_fal_model_at`], with no write of any kind.
pub async fn describe_fal_model_at(
    base: &str,
    models_path: &Path,
    model_id: &str,
) -> Result<DescribedFalModel, FalImportError> {
    let model = model_id_of(model_id);
    if model.is_empty() {
        return Err(FalImportError::MissingId);
    }
    if model.chars().any(char::is_whitespace) {
        return Err(FalImportError::IdHasSpaces {
            input: model_id.to_string(),
        });
    }
    if !model.contains('/') {
        return Err(FalImportError::IdWithoutOwner { model });
    }

    let reader = FalSchemaReader::new(schemas_dir(models_path)).with_base_url(base);
    let mut found: Vec<(GenerationOperation, String)> = Vec::new();
    // Cached only after every schema has been read: a half-downloaded model
    // must not leave a folder that looks like it worked.
    let mut downloaded: Vec<(String, String)> = Vec::new();
    let mut tried: Vec<String> = Vec::new();
    for (_, suffix) in SUFFIXES {
        let endpoint = format!("{model}/{suffix}");
        tried.push(endpoint.clone());
        let (text, from_network) =
            match reader.cached_text(&endpoint) {
                Some(text) => (text, false),
                None => match reader.published_text(&endpoint).await.map_err(|error| {
                    FalImportError::Unreachable {
                        endpoint: endpoint.clone(),
                        error: error.to_string(),
                    }
                })? {
                    Some(text) => (text, true),
                    None => continue,
                },
            };
        let schema = FalSchemaReader::parse_schema_str(&text).map_err(|error| {
            FalImportError::Unreadable {
                endpoint: endpoint.clone(),
                error: error.to_string(),
            }
        })?;
        if schema.properties.is_empty() {
            return Err(FalImportError::NoParameters { endpoint });
        }
        let operation = operation_of(suffix, &schema).ok_or_else(|| {
            FalImportError::UnknownOperation {
                endpoint: endpoint.clone(),
            }
        })?;
        if from_network {
            downloaded.push((endpoint.clone(), text));
        }
        found.push((operation, endpoint));
    }

    if found.is_empty() {
        return Err(FalImportError::NothingPublished { model, tried });
    }

    // A model is one kind. If fal publishes both, the one with more endpoints
    // wins; the other operations are left out rather than mixed into a family
    // the generation tools would route wrongly.
    let images = found
        .iter()
        .filter(|(operation, _)| operation.kind() == GenerationKind::Image)
        .count();
    let kind = if images * 2 >= found.len() {
        GenerationKind::Image
    } else {
        GenerationKind::Video
    };
    let endpoints: BTreeMap<GenerationOperation, String> = found
        .into_iter()
        .filter(|(operation, _)| operation.kind() == kind)
        .collect();
    let short = model.rsplit('/').next().unwrap_or(&model).to_string();
    let family = ModelFamily {
        id: model.clone(),
        display_name: display_name_of(&model),
        provider: GenerationProvider::Fal,
        kind,
        endpoints,
        aliases: vec![short],
        price: None,
        price_by_quality: BTreeMap::new(),
    };
    if let Some(problem) = family.problem() {
        return Err(FalImportError::CannotDescribe { model, problem });
    }

    Ok(DescribedFalModel {
        family,
        schemas: downloaded,
    })
}

/// Write `family` into the catalog file at `path`, replacing a family with the
/// same id. Every top-level key the file already had is kept, and a file that
/// does not parse is refused instead of overwritten: it is the person's.
pub fn save_family(path: &Path, family: &ModelFamily) -> Result<(), String> {
    if let Some(problem) = family.problem() {
        return Err(tx!(
            "the family \"{}\" is not valid: {problem}",
            "la familia «{}» no vale: {problem}",
            family.id
        ));
    }
    let mut root: Value = match std::fs::read_to_string(path) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::json!({ "families": [] })
        }
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let family = serde_json::to_value(family).map_err(|error| error.to_string())?;
    match &mut root {
        Value::Array(items) => upsert(items, family),
        Value::Object(object) => {
            // The reader accepts both spellings; this keeps whichever the file
            // already uses instead of rewriting someone's shape.
            let key = if object.contains_key("families") {
                "families"
            } else if object.contains_key("models") {
                "models"
            } else {
                return Err(tx!(
                    "{}: there is no list of families (neither \"families\" nor \"models\")",
                    "{}: no hay una lista de familias (ni «families» ni «models»)",
                    path.display()
                ));
            };
            match object.get_mut(key) {
                Some(Value::Array(items)) => upsert(items, family),
                _ => {
                    return Err(tx!(
                        "{}: \"{key}\" is not a list of families",
                        "{}: «{key}» no es una lista de familias",
                        path.display()
                    ))
                }
            }
        }
        _ => {
            return Err(tx!(
                "{}: a list of families was expected",
                "{}: se esperaba una lista de familias",
                path.display()
            ))
        }
    }
    let text = serde_json::to_string_pretty(&root).map_err(|error| error.to_string())?;
    crate::atomic_write::write_atomically(path, &text)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Replace the family with the same id, or append it.
fn upsert(items: &mut Vec<Value>, family: Value) {
    let id = family
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let existing = items.iter().position(|item| {
        item.get("id")
            .and_then(Value::as_str)
            .is_some_and(|known| known.eq_ignore_ascii_case(&id))
    });
    match existing {
        Some(index) => items[index] = family,
        None => items.push(family),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::catalog::{GenerationCatalog, ModelFamily};
    use crate::generation::types::{GenerationKind, GenerationOperation};

    /// fal's OpenAPI endpoint, faked: it answers `?endpoint_id=<id>` with the
    /// schema in `routes` and 404s anything else, so no test touches the
    /// network. The bodies are real schemas copied from `fixtures/fal_schemas`.
    async fn fake_fal(routes: Vec<(&'static str, &'static str)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: Vec<(String, String)> = routes
            .into_iter()
            .map(|(id, body)| (id.to_string(), body.to_string()))
            .collect();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let read = sock.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]).to_string();
                let target = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or_default()
                    .to_string();
                let endpoint = target
                    .split_once("endpoint_id=")
                    .map(|(_, value)| {
                        urlencoding::decode(value)
                            .map(|decoded| decoded.into_owned())
                            .unwrap_or_else(|_| value.to_string())
                    })
                    .unwrap_or_default();
                let body = routes
                    .iter()
                    .find(|(id, _)| *id == endpoint)
                    .map(|(_, body)| body.clone());
                let reply = match body {
                    Some(body) => format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    ),
                    None => "HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnull".to_string(),
                };
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    fn a_catalog_file(dir: &Path) -> PathBuf {
        let path = dir.join("generation-models.json");
        std::fs::write(
            &path,
            r#"{"families": [{
                "id": "keep-me",
                "display_name": "Keep Me",
                "provider": "fal",
                "kind": "image",
                "endpoints": {"create_image": "fal-ai/keep-me/text-to-image"}
            }]}"#,
        )
        .unwrap();
        path
    }

    // Asked for on 23-11 with `microsoft/mai-image-2.7`: paste the
    // id, and the model appears with the operations and the qualities fal
    // publishes for it.
    #[tokio::test]
    async fn an_image_model_from_fal_arrives_with_its_operations_and_its_schemas() {
        let base = fake_fal(vec![
            (
                "microsoft/mai-image-2.7/text-to-image",
                include_str!(
                    "../../fixtures/fal_schemas/openai__gpt-image-2.6__flare__text-to-image.json"
                ),
            ),
            (
                "microsoft/mai-image-2.7/edit",
                include_str!("../../fixtures/fal_schemas/openai__gpt-image-2.6__flare__edit.json"),
            ),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = a_catalog_file(dir.path());

        let family = add_fal_model_at(&base, &path, "microsoft/mai-image-2.7")
            .await
            .expect("a model fal publishes is added");

        assert_eq!(family.id, "microsoft/mai-image-2.7");
        assert_eq!(family.display_name, "Mai Image 2.7");
        assert_eq!(family.kind, GenerationKind::Image);
        assert_eq!(
            family.endpoints[&GenerationOperation::CreateImage],
            "microsoft/mai-image-2.7/text-to-image"
        );
        assert_eq!(
            family.endpoints[&GenerationOperation::EditImage],
            "microsoft/mai-image-2.7/edit",
            "the edit endpoint is found too, without being named"
        );

        let cache = schemas_dir(&path);
        for file in [
            "microsoft__mai-image-2.7__text-to-image.json",
            "microsoft__mai-image-2.7__edit.json",
        ] {
            assert!(
                cache.join(file).exists(),
                "{file} is cached next to the JSON"
            );
        }

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("keep-me"), "the other family survives");
        let catalog = GenerationCatalog::load_from(&path);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert_eq!(
            catalog
                .resolve("microsoft/mai-image-2.7", GenerationOperation::CreateImage)
                .unwrap()
                .target,
            "microsoft/mai-image-2.7/text-to-image"
        );
        assert_eq!(
            catalog
                .resolve("microsoft/mai-image-2.7", GenerationOperation::EditImage)
                .unwrap()
                .target,
            "microsoft/mai-image-2.7/edit"
        );
    }

    // The other half of the report: video models. The kind and the operations
    // come from the endpoints, not from a table of names.
    #[tokio::test]
    async fn a_video_model_from_fal_is_a_video_family() {
        let base = fake_fal(vec![
            (
                "minimax/h3-max/text-to-video",
                include_str!("../../fixtures/fal_schemas/minimax__h3__text-to-video.json"),
            ),
            (
                "minimax/h3-max/reference-to-video",
                include_str!("../../fixtures/fal_schemas/minimax__h3__reference-to-video.json"),
            ),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");

        let family = add_fal_model_at(&base, &path, "minimax/h3-max")
            .await
            .unwrap();

        assert_eq!(family.kind, GenerationKind::Video);
        assert_eq!(
            family.operations(),
            vec![
                GenerationOperation::TextToVideo,
                GenerationOperation::ReferenceToVideo
            ]
        );
        assert_eq!(
            family.endpoints[&GenerationOperation::TextToVideo],
            "minimax/h3-max/text-to-video"
        );
    }

    /// Lote 219: the refusals of an import are read by a person — the TUI's
    /// `/model generation`, the web's Ajustes — so each one is said in the
    /// language of the interface it is being read in, and never in one only.
    #[tokio::test]
    async fn a_refusal_is_said_in_the_language_of_the_interface() {
        let base = fake_fal(vec![]).await;
        let dir = tempfile::tempdir().unwrap();
        let path = a_catalog_file(dir.path());

        let error = add_fal_model_at(&base, &path, "microsoft/mai-image-9.9")
            .await
            .expect_err("fal publishes no endpoint for that id");
        let es = error.text("es");
        let en = error.text("en");
        assert!(es.contains("no publica ningún endpoint"), "{es}");
        assert!(en.contains("publishes no endpoint"), "{en}");
        assert!(en.contains("microsoft/mai-image-9.9"), "{en}");
        assert!(
            en.contains("text-to-image"),
            "the English one says what it looked for too: {en}"
        );

        // The id's own checks travel the same way.
        let bad = super::describe_fal_model_at(&base, &path, "mai-image-2.7")
            .await
            .expect_err("an id without its vendor part is refused");
        assert!(bad.text("es").contains("lleva la parte del proveedor"), "{bad:?}");
        assert!(bad.text("en").contains("vendor part"), "{bad:?}");
    }

    #[tokio::test]
    async fn an_id_fal_does_not_publish_says_so_and_leaves_the_json_alone() {
        let base = fake_fal(vec![]).await;
        let dir = tempfile::tempdir().unwrap();
        let path = a_catalog_file(dir.path());
        let before = std::fs::read_to_string(&path).unwrap();

        let error = add_fal_model_at(&base, &path, "microsoft/mai-image-9.9")
            .await
            .expect_err("fal publishes no endpoint for that id");

        let said = error.text("es");
        assert!(said.contains("microsoft/mai-image-9.9"), "{said}");
        assert!(
            said.contains("text-to-image"),
            "the message says what it looked for: {said}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "a failed add does not touch the JSON"
        );
    }

    #[tokio::test]
    async fn a_schema_that_cannot_be_read_is_an_error_and_the_json_stays_alone() {
        for broken in ["{ this is not json", r#"{"openapi":"3.1.0"}"#] {
            let base = fake_fal(vec![("microsoft/broken/edit", broken)]).await;
            let dir = tempfile::tempdir().unwrap();
            let path = a_catalog_file(dir.path());
            let before = std::fs::read_to_string(&path).unwrap();

            let error = add_fal_model_at(&base, &path, "microsoft/broken")
                .await
                .expect_err("an unreadable schema is not silently skipped");

            let said = error.text("es");
            assert!(
                said.contains("microsoft/broken/edit"),
                "the message names the endpoint: {said}"
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                before,
                "a failed add does not touch the JSON"
            );
        }
    }

    #[tokio::test]
    async fn adding_the_same_model_twice_replaces_it_instead_of_duplicating() {
        let base = fake_fal(vec![(
            "microsoft/mai-image-2.7/text-to-image",
            include_str!(
                "../../fixtures/fal_schemas/openai__gpt-image-2.6__flare__text-to-image.json"
            ),
        )])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");

        add_fal_model_at(&base, &path, "microsoft/mai-image-2.7")
            .await
            .unwrap();
        let family = add_fal_model_at(&base, &path, "microsoft/mai-image-2.7")
            .await
            .unwrap();

        let catalog = GenerationCatalog::load_from(&path);
        assert_eq!(
            catalog
                .families
                .iter()
                .filter(|f| f.id == family.id)
                .count(),
            1,
            "replaced, not appended"
        );
    }

    /// Lote 135d: re-importing a model is how the person refreshes it, and the
    /// card prices from a cache of six hours. A price the cache already held —
    /// fal's rate before the refresh — must not survive the import, or the
    /// «refrescar» shows the number the person was trying to get rid of.
    #[tokio::test]
    async fn importing_a_model_forgets_the_price_cache() {
        let endpoint = "microsoft/mai-image-2.7/text-to-image";
        let base = fake_fal(vec![(
            endpoint,
            include_str!(
                "../../fixtures/fal_schemas/openai__gpt-image-2.6__flare__text-to-image.json"
            ),
        )])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");

        crate::generation::pricing::seed_fal_prices_for_tests(&std::collections::BTreeMap::from(
            [(
                endpoint.to_string(),
                crate::generation::pricing::FalPrice {
                    unit_price: 0.05,
                    unit: "image".to_string(),
                    currency: "USD".to_string(),
                },
            )],
        ));
        assert!(
            crate::generation::pricing::cached_fal_price(endpoint).is_some(),
            "the cache starts with a rate, or this test proves nothing"
        );

        add_fal_model_at(&base, &path, "microsoft/mai-image-2.7")
            .await
            .expect("the model is added");

        assert_eq!(
            crate::generation::pricing::cached_fal_price(endpoint),
            None,
            "the import asks fal again instead of trusting the old rate"
        );
    }

    /// 18-12: the import wiped EVERY cached rate, so refreshing one model made
    /// the card forget the price of all the others until fal was asked again
    /// (and the tests that read a seeded rate failed whenever an import test
    /// ran beside them). Only the imported model's endpoints are forgotten.
    #[tokio::test]
    async fn importing_a_model_keeps_the_price_of_the_others() {
        // The pricing tests empty the whole cache; this one must not run
        // beside them.
        let _guard = crate::generation::pricing::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let endpoint = "microsoft/mai-image-2.7/text-to-image";
        let other = "test-only/untouched-by-imports/text-to-image";
        let base = fake_fal(vec![(
            endpoint,
            include_str!(
                "../../fixtures/fal_schemas/openai__gpt-image-2.6__flare__text-to-image.json"
            ),
        )])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        crate::generation::pricing::seed_fal_prices_for_tests(&std::collections::BTreeMap::from(
            [(
                other.to_string(),
                crate::generation::pricing::FalPrice {
                    unit_price: 0.01,
                    unit: "image".to_string(),
                    currency: "USD".to_string(),
                },
            )],
        ));

        add_fal_model_at(&base, &path, "microsoft/mai-image-2.7")
            .await
            .expect("the model is added");

        assert!(
            crate::generation::pricing::cached_fal_price(other).is_some(),
            "importing one model must not forget the price of another"
        );
    }

    // Pasting the endpoint instead of the model is the same wish.
    #[tokio::test]
    async fn pasting_a_whole_endpoint_id_still_becomes_the_model() {
        let base = fake_fal(vec![
            (
                "microsoft/mai-image-2.7/text-to-image",
                include_str!(
                    "../../fixtures/fal_schemas/openai__gpt-image-2.6__flare__text-to-image.json"
                ),
            ),
            (
                "microsoft/mai-image-2.7/edit",
                include_str!("../../fixtures/fal_schemas/openai__gpt-image-2.6__flare__edit.json"),
            ),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");

        let family = add_fal_model_at(&base, &path, "microsoft/mai-image-2.7/edit")
            .await
            .unwrap();

        assert_eq!(family.id, "microsoft/mai-image-2.7");
        assert_eq!(family.operations().len(), 2);
    }

    fn a_family(id: &str) -> ModelFamily {
        ModelFamily {
            id: id.to_string(),
            display_name: id.to_string(),
            provider: crate::generation::types::GenerationProvider::Fal,
            kind: GenerationKind::Image,
            endpoints: [(
                GenerationOperation::CreateImage,
                format!("{id}/text-to-image"),
            )]
            .into_iter()
            .collect(),
            aliases: Vec::new(),
            price: None,
            price_by_quality: Default::default(),
        }
    }

    #[test]
    fn the_file_keeps_its_other_keys_and_its_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(&path, r#"{"what": "the person wrote", "families": []}"#).unwrap();

        save_family(&path, &a_family("banana")).unwrap();

        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["what"], "the person wrote");
        assert_eq!(value["families"].as_array().unwrap().len(), 1);
        assert_eq!(value["families"][0]["id"], "banana");
    }

    // A top-level list is a shape the reader accepts; saving must accept it too
    // instead of rewriting the person's file into another shape.
    #[test]
    fn a_top_level_list_stays_a_top_level_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(&path, r#"[]"#).unwrap();

        save_family(&path, &a_family("banana")).unwrap();

        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value.as_array().unwrap().len(), 1);
    }

    // Overwriting a file that does not parse would throw away whatever the
    // person was editing.
    #[test]
    fn a_file_that_does_not_parse_is_refused_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(&path, "{ oops").unwrap();

        let error = save_family(&path, &a_family("banana")).unwrap_err();

        assert!(error.contains("generation-models.json"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ oops");
    }

    #[test]
    fn the_refusals_of_a_catalog_file_are_said_in_the_persons_language() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(&path, r#"{"what": "the person wrote"}"#).unwrap();

        let english = crate::lang::with_spanish(false, || {
            save_family(&path, &a_family("banana")).unwrap_err()
        });
        assert!(english.contains("no list of families"), "{english}");
        let spanish = save_family(&path, &a_family("banana")).unwrap_err();
        assert!(spanish.contains("no hay una lista de familias"), "{spanish}");
    }
}
