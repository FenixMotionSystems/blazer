use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Information about a single property in a fal endpoint input schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FalPropertyInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enum_values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    /// The bounds of a number that has no list of values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(default)]
    pub required: bool,
}

/// Extracted metadata and supported input options from a fal OpenAPI schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedFalSchema {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub durations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolutions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aspect_ratios: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub properties: BTreeMap<String, FalPropertyInfo>,
}

/// Reader for fal.ai OpenAPI schemas with disk cache support.
#[derive(Debug, Clone)]
pub struct FalSchemaReader {
    cache_dir: PathBuf,
    cache_ttl: Duration,
    offline_only: bool,
    http_client: Option<reqwest::Client>,
    /// Where the schemas are published. fal itself, or a stand-in: a test
    /// server (and anyone mirroring the API) reach the same reader.
    base_url: String,
}

impl FalSchemaReader {
    pub const DEFAULT_TTL_SECS: u64 = 7 * 24 * 3600; // 7 days

    /// Create a new reader with custom cache directory.
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            cache_ttl: Duration::from_secs(Self::DEFAULT_TTL_SECS),
            offline_only: false,
            http_client: Some(
                crate::llm::provider_client_builder()
                    .timeout(Duration::from_secs(15))
                    .build()
                    .unwrap_or_default(),
            ),
            base_url: "https://fal.ai".to_string(),
        }
    }

    /// Create an offline-only reader for tests or air-gapped environments.
    pub fn new_offline(cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            cache_ttl: Duration::from_secs(u64::MAX / 2),
            offline_only: true,
            http_client: None,
            base_url: "https://fal.ai".to_string(),
        }
    }

    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.cache_ttl = ttl;
        self
    }

    /// Point the reader at another host: a local stand-in in tests, a mirror in
    /// production. Trailing slashes are dropped so the path joins cleanly.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Default cache directory for fal schemas: next to `generation-models.json`
    /// (`~/.blazer/generation-schemas`), so an imported model and the schemas
    /// that give it qualities travel together.
    pub fn default_cache_dir() -> PathBuf {
        super::catalog::GenerationCatalog::home_path()
            .map(|path| super::import::schemas_dir(&path))
            .unwrap_or_else(|| {
                crate::machine_guard::blazer_dir().join("generation-schemas")
            })
    }

    /// Helper to convert endpoint ID to a safe filename (e.g. "minimax/h3-max" -> "minimax__h3-max.json").
    pub fn cache_file_path(&self, endpoint_id: &str) -> PathBuf {
        let safe_name = endpoint_id.replace('/', "__").replace(':', "_");
        self.cache_dir.join(format!("{}.json", safe_name))
    }

    /// Parse OpenAPI JSON string directly into ExtractedFalSchema.
    pub fn parse_schema_str(json_str: &str) -> Result<ExtractedFalSchema> {
        let root: serde_json::Value =
            serde_json::from_str(json_str).context("failed to parse schema JSON")?;

        let mut endpoint_id = None;
        let mut title = None;
        let mut description = None;
        let mut category = None;

        if let Some(info) = root.get("info") {
            title = info
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            description = info
                .get("description")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());

            if let Some(meta) = info.get("x-fal-metadata") {
                endpoint_id = meta
                    .get("endpointId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                category = meta
                    .get("category")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
            }
        }

        // Find the input schema.
        // Option A: Look in paths -> post -> requestBody -> content -> application/json -> schema -> $ref
        let mut input_schema_ref = None;
        if let Some(paths) = root.get("paths").and_then(|p| p.as_object()) {
            for (_path_str, path_val) in paths {
                if let Some(post) = path_val.get("post") {
                    if let Some(rb) = post.get("requestBody") {
                        if let Some(content) = rb.get("content") {
                            if let Some(app_json) = content.get("application/json") {
                                if let Some(schema) = app_json.get("schema") {
                                    if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
                                        input_schema_ref = Some(r.to_string());
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Option B: Look in components.schemas
        let schemas = root
            .get("components")
            .and_then(|c| c.get("schemas"))
            .and_then(|s| s.as_object());

        let input_schema_obj = if let Some(ref_str) = input_schema_ref {
            let schema_name = ref_str.trim_start_matches("#/components/schemas/");
            schemas.and_then(|s| s.get(schema_name))
        } else {
            // Find a schema that ends with "Input" or "Request"
            schemas.and_then(|s| {
                s.iter()
                    .find(|(k, _)| k.ends_with("Input") || k.ends_with("Request"))
                    .map(|(_, v)| v)
            })
        };

        let mut durations = Vec::new();
        let mut resolutions = Vec::new();
        let mut aspect_ratios = Vec::new();
        let mut efforts = Vec::new();
        let mut properties = BTreeMap::new();

        if let Some(input_obj) = input_schema_obj {
            let required_list: Vec<String> = input_obj
                .get("required")
                .and_then(|r| r.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            if let Some(props) = input_obj.get("properties").and_then(|p| p.as_object()) {
                for (prop_name, prop_val) in props {
                    let prop_title = prop_val
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let prop_desc = prop_val
                        .get("description")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    // `anyOf: [{type: integer}, {type: null}]` is how fal says
                    // "optional integer"; without this its type read as none
                    // and a duration could not tell a number from a string.
                    let prop_type = prop_val
                        .get("type")
                        .and_then(|v| v.as_str())
                        .or_else(|| {
                            prop_val
                                .get("anyOf")
                                .and_then(|v| v.as_array())?
                                .iter()
                                .filter_map(|alt| alt.get("type").and_then(|t| t.as_str()))
                                .find(|t| *t != "null")
                        })
                        .map(|s| s.to_string());
                    // Like the type, the bounds can sit inside an `anyOf`.
                    let bound = |name: &str| {
                        prop_val.get(name).and_then(|v| v.as_f64()).or_else(|| {
                            prop_val
                                .get("anyOf")
                                .and_then(|v| v.as_array())?
                                .iter()
                                .find_map(|alt| alt.get(name).and_then(|v| v.as_f64()))
                        })
                    };
                    let default_val = prop_val.get("default").cloned();
                    let is_req = required_list.iter().any(|r| r == prop_name);

                    let enum_vals = Self::extract_enum_values(prop_val);

                    match prop_name.as_str() {
                        "duration" => {
                            for e in &enum_vals {
                                if !durations.contains(e) {
                                    durations.push(e.clone());
                                }
                            }
                        }
                        "resolution" => {
                            for e in &enum_vals {
                                if !resolutions.contains(e) {
                                    resolutions.push(e.clone());
                                }
                            }
                        }
                        "aspect_ratio" | "image_size" | "format" => {
                            for e in &enum_vals {
                                if !aspect_ratios.contains(e) {
                                    aspect_ratios.push(e.clone());
                                }
                            }
                        }
                        "quality" | "effort" | "num_inference_steps" => {
                            for e in &enum_vals {
                                if !efforts.contains(e) {
                                    efforts.push(e.clone());
                                }
                            }
                        }
                        _ => {}
                    }

                    properties.insert(
                        prop_name.clone(),
                        FalPropertyInfo {
                            title: prop_title,
                            description: prop_desc,
                            type_name: prop_type,
                            enum_values: enum_vals,
                            default_value: default_val,
                            minimum: bound("minimum"),
                            maximum: bound("maximum"),
                            required: is_req,
                        },
                    );
                }
            }
        }

        Ok(ExtractedFalSchema {
            endpoint_id,
            title,
            description,
            category,
            durations,
            resolutions,
            aspect_ratios,
            efforts,
            properties,
        })
    }

    /// Extract enum string options from a JSON schema node (supports direct enum or anyOf/oneOf enums).
    fn extract_enum_values(node: &serde_json::Value) -> Vec<String> {
        let mut results = Vec::new();

        if let Some(arr) = node.get("enum").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    results.push(s.to_string());
                } else if item.is_number() {
                    results.push(item.to_string());
                }
            }
        }

        if let Some(any_of) = node.get("anyOf").and_then(|v| v.as_array()) {
            for sub in any_of {
                for e in Self::extract_enum_values(sub) {
                    if !results.contains(&e) {
                        results.push(e);
                    }
                }
            }
        }

        if let Some(one_of) = node.get("oneOf").and_then(|v| v.as_array()) {
            for sub in one_of {
                for e in Self::extract_enum_values(sub) {
                    if !results.contains(&e) {
                        results.push(e);
                    }
                }
            }
        }

        results
    }

    /// Read schema for an endpoint from disk cache, or download and cache it if absent/expired.
    pub async fn get_schema(&self, endpoint_id: &str) -> Result<ExtractedFalSchema> {
        let cache_file = self.cache_file_path(endpoint_id);

        if cache_file.exists() {
            let is_fresh = match fs::metadata(&cache_file).and_then(|m| m.modified()) {
                Ok(mod_time) => SystemTime::now()
                    .duration_since(mod_time)
                    .map(|elapsed| elapsed <= self.cache_ttl)
                    .unwrap_or(false),
                Err(_) => false,
            };

            if is_fresh || self.offline_only {
                if let Ok(content) = fs::read_to_string(&cache_file) {
                    if let Ok(extracted) = Self::parse_schema_str(&content) {
                        return Ok(extracted);
                    }
                }
            }
        }

        if self.offline_only {
            // If offline and file is present (even if stale), try reading it anyway
            if cache_file.exists() {
                let content = fs::read_to_string(&cache_file)?;
                return Self::parse_schema_str(&content);
            }
            return Err(anyhow!(
                "schema for '{}' not cached and offline mode is enabled",
                endpoint_id
            ));
        }

        // Fetch schema from fal API
        let url = format!(
            "{}/api/openapi/queue/openapi.json?endpoint_id={}",
            self.base_url,
            urlencoding::encode(endpoint_id)
        );

        let client = self
            .http_client
            .as_ref()
            .ok_or_else(|| anyhow!("no HTTP client available"))?;

        let res = client.get(&url).send().await;

        match res {
            Ok(resp) if resp.status().is_success() => {
                let body = resp.text().await?;
                // Save to cache atomically
                let _ = self.save_to_cache(endpoint_id, &body);
                Self::parse_schema_str(&body)
            }
            Err(e) => {
                // If network fetch fails, fall back to cached schema if present
                if cache_file.exists() {
                    if let Ok(content) = fs::read_to_string(&cache_file) {
                        if let Ok(extracted) = Self::parse_schema_str(&content) {
                            return Ok(extracted);
                        }
                    }
                }
                Err(anyhow!(
                    "failed to fetch fal schema for '{}': {}",
                    endpoint_id,
                    e
                ))
            }
            Ok(resp) => {
                if cache_file.exists() {
                    if let Ok(content) = fs::read_to_string(&cache_file) {
                        if let Ok(extracted) = Self::parse_schema_str(&content) {
                            return Ok(extracted);
                        }
                    }
                }
                Err(anyhow!(
                    "fal schema API returned HTTP {} for '{}'",
                    resp.status(),
                    endpoint_id
                ))
            }
        }
    }

    /// Save raw schema text to disk cache.
    pub fn save_to_cache(&self, endpoint_id: &str, content: &str) -> Result<()> {
        if !self.cache_dir.exists() {
            fs::create_dir_all(&self.cache_dir)?;
        }
        let target_path = self.cache_file_path(endpoint_id);
        let tmp_path = target_path.with_extension("tmp");
        fs::write(&tmp_path, content)?;
        fs::rename(tmp_path, target_path)?;
        Ok(())
    }

    /// The schema text already on disk for `endpoint`, without the network.
    /// Callers that only want to know what a model accepts (the tier modal,
    /// the prompt) read this instead of paying a download.
    pub fn cached_text(&self, endpoint_id: &str) -> Option<String> {
        let path = self.cache_file_path(endpoint_id);
        fs::read_to_string(path).ok()
    }

    /// The schema text fal publishes for `endpoint`, and deliberately only the
    /// text: `Ok(None)` means fal has no such endpoint (404), which is how a
    /// model id is turned into the list of operations it can do. Nothing is
    /// cached here; the caller decides after every schema has been read.
    pub async fn published_text(&self, endpoint_id: &str) -> Result<Option<String>> {
        if self.offline_only {
            return Err(anyhow!("offline mode is enabled"));
        }
        let client = self
            .http_client
            .as_ref()
            .ok_or_else(|| anyhow!("no HTTP client available"))?;
        let url = format!(
            "{}/api/openapi/queue/openapi.json?endpoint_id={}",
            self.base_url,
            urlencoding::encode(endpoint_id)
        );
        let response = client.get(&url).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(anyhow!(
                "fal schema API returned HTTP {} for '{}'",
                response.status(),
                endpoint_id
            ));
        }
        Ok(Some(response.text().await?))
    }
}

/// An endpoint's input schema without touching the network: the one that
/// ships inside Blazer, or the one an imported model cached next to
/// `generation-models.json`. `None` when neither has it — callers that need
/// to know what an endpoint takes then fall back to what they already know.
pub fn endpoint_schema(endpoint: &str) -> Option<ExtractedFalSchema> {
    super::bundled::bundled_parsed(endpoint).or_else(|| {
        FalSchemaReader::new(FalSchemaReader::default_cache_dir())
            .cached_text(endpoint)
            .and_then(|text| FalSchemaReader::parse_schema_str(&text).ok())
    })
}
