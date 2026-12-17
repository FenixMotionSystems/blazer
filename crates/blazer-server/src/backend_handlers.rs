use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use blazer_common::llm::{
    create_provider, load_provider_catalog_templates, ChatInput, ChatMessage as LlmChatMessage,
    StreamEvent,
};
use blazer_common::ToolType;
use tokio_util::sync::CancellationToken;

use crate::backend;
use crate::AppState;

use super::mcp_handlers::active_mcp_manager;
use super::util::fallback_session_title;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackendCompleteRequest {
    system: String,
    prompt: String,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    temperature: Option<f32>,
    /// The model the CALLER wants, resolved against the server's providers by
    /// `provider_handle_for_request`. Absent — every pre-2026-08 caller — keeps
    /// the configured route exactly as it was.
    #[serde(default)]
    model: Option<String>,
    /// The provider the session belongs to. Typed alongside `model`; a named
    /// pair that does not resolve is an error, not a silent fallback.
    #[serde(default)]
    provider_id: Option<String>,
    /// The conversation, and whether this is loose work. A `complete` call is
    /// one-shot by nature — a title, a summary — so the TUI says `aux` and it
    /// never takes a conversation's llama-server slot.
    #[serde(default)]
    blazer_session_id: Option<String>,
    #[serde(default)]
    blazer_call_kind: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackendCompleteResponse {
    content: String,
    provider_id: String,
    model: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackendTitleRequest {
    message: String,
    /// The model the CALLER wants, resolved against the server's providers by
    /// `provider_handle_for_request`. Absent — every pre-2026-08 caller — keeps
    /// the configured title route exactly as it was.
    #[serde(default)]
    model: Option<String>,
    /// The provider the session belongs to, paired with `model`.
    #[serde(default)]
    provider_id: Option<String>,
    // No slot fields here on purpose: a title is ALWAYS loose work, so the
    // generation path marks it `aux` itself instead of trusting the caller to.
}

/// A requested model, or `None` when the caller did not really ask for one.
/// Blank strings arrive from UIs that write an empty field; treating them as a
/// model name means one failed resolution per request, forever.
fn requested_model(model: Option<&str>) -> Option<&str> {
    model.map(str::trim).filter(|value| !value.is_empty())
}

#[derive(serde::Deserialize)]
pub(crate) struct RemoveProviderRequest {
    id: String,
}

/// The switch of Ajustes → Proveedores (lote 163): on or off, nothing else.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetProviderEnabledRequest {
    provider_id: String,
    enabled: bool,
}

#[derive(serde::Deserialize)]
pub(crate) struct SetExaKeyRequest {
    #[serde(rename = "apiKey", default)]
    api_key: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetModelContextRequest {
    provider_id: String,
    model: String,
    #[serde(default)]
    context_tokens: Option<u32>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetModelOutputTokensRequest {
    provider_id: String,
    model: String,
    #[serde(default)]
    output_tokens: Option<u32>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetModelReasoningEffortRequest {
    provider_id: String,
    model: String,
    #[serde(default)]
    reasoning_effort: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetModelToolModeRequest {
    provider_id: String,
    model: String,
    /// `"native"` | `"text"` | `"auto"`, or null to drop the preference and
    /// fall back to the provider default.
    #[serde(default)]
    mode: Option<String>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolSchemaQuery {
    provider: Option<String>,
    model: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ValidEffortsQuery {
    provider_id: String,
    model: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolCatalogItemView {
    id: String,
    description: String,
    parameters: serde_json::Value,
    guidance: serde_json::Value,
    read_only: bool,
    destructive: bool,
    network: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkloadCapability {
    pub(crate) provider_id: String,
    pub(crate) active_model: Option<String>,
    pub(crate) models: Vec<String>,
    pub(crate) vision_supported: bool,
    pub(crate) context_size: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) candidate_models: Option<Vec<CandidateModel>>,
    /// Present when the workload's dedicated route is configured but its
    /// provider handle cannot be resolved (e.g. the provider id no longer
    /// exists). Carries the reason — the workload is broken, not absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

#[derive(serde::Serialize)]
pub(crate) struct CandidateModel {
    pub(crate) id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) context: Option<u32>,
}

impl WorkloadCapability {
    pub(crate) fn from_handle(handle: &backend::BackendProviderHandle) -> Self {
        WorkloadCapability {
            provider_id: handle.id.clone(),
            active_model: handle.config.model_name.clone(),
            models: handle.config.advertised_models(),
            vision_supported: handle.config.vision_supported_for_active_model(),
            context_size: handle.config.context_size_for_active_model(),
            candidate_models: None,
            error: None,
        }
    }

    /// A workload whose route is configured but whose provider handle cannot
    /// be resolved. Deliberately NOT a `from_handle` of anything: the route is
    /// broken, and a UI must be able to tell this from "not configured" (which
    /// is simply: no entry at all).
    pub(crate) fn from_error(error: &str) -> Self {
        WorkloadCapability {
            provider_id: String::new(),
            active_model: None,
            models: Vec::new(),
            vision_supported: false,
            context_size: 0,
            candidate_models: None,
            error: Some(error.to_string()),
        }
    }

    pub(crate) fn with_candidate_models(mut self, models: Vec<CandidateModel>) -> Self {
        if !models.is_empty() {
            self.candidate_models = Some(models);
        }
        self
    }
}

pub(crate) fn build_candidate_models(
    provider_id: &str,
    base_url: &str,
    vision_only: bool,
) -> Vec<CandidateModel> {
    // The parsed catalogue, kept until the cache file changes. Parsing the two
    // layers here instead (~10 MB of JSON) cost about a second, and the
    // capabilities view asks for every workload it describes — seven times per
    // request.
    let candidates = blazer_common::models_dev::entries_shared();
    let Some(entry) =
        backend::select_catalog_enrichment(provider_id, base_url, candidates.as_slice())
    else {
        return Vec::new();
    };
    entry
        .models
        .iter()
        .filter(|model| {
            if vision_only {
                *entry.model_vision_support.get(*model).unwrap_or(&false)
            } else {
                true
            }
        })
        .map(|model| CandidateModel {
            id: model.clone(),
            vision: entry.model_vision_support.get(model).copied(),
            context: entry.model_context_sizes.get(model).copied(),
        })
        .collect()
}

pub(crate) async fn health_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let active = match state.backend.active_provider_handle().await {
        Ok(active) => active,
        Err(e) => {
            return axum::Json(serde_json::json!({
                "status": "error",
                "error": e.to_string(),
                "version": env!("CARGO_PKG_VERSION"),
            }));
        }
    };

    match active.client.health().await {
        Ok(h) => axum::Json(serde_json::json!({
            "status": "ok",
            "providerId": active.id,
            "provider": active.config.provider,
            "model": active.config.model_name,
            "llm": { "status": h.status, "slots_idle": h.slots_idle, "slots_processing": h.slots_processing },
            "version": env!("CARGO_PKG_VERSION"),
        })),
        Err(e) => axum::Json(serde_json::json!({
            "status": "degraded",
            "providerId": active.id,
            "provider": active.config.provider,
            "model": active.config.model_name,
            "error": e.to_string(),
            "version": env!("CARGO_PKG_VERSION"),
        })),
    }
}

pub(crate) async fn capabilities_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let routes = match state.backend.route_handles().await {
        Ok(routes) => routes,
        Err(e) => {
            return axum::Json(serde_json::json!({
                "chat": false,
                "coder": false,
                "fim": false,
                "vision": false,
                "webSearch": false,
                "oracleCall": false,
                "agentModel": "Unavailable",
                "error": e.to_string(),
                "version": env!("CARGO_PKG_VERSION"),
            }));
        }
    };
    let active = routes.agent;
    let fim = routes.fim;
    let vision = routes.vision;
    let oracle = routes.oracle;
    let has_oracle = routes.configured_oracle_provider_id.is_some();

    let agent_model = active
        .config
        .model_name
        .clone()
        .unwrap_or_else(|| active.config.provider.clone());
    let fim_model = fim
        .config
        .model_name
        .clone()
        .unwrap_or_else(|| fim.config.provider.clone());
    let vision_model = vision
        .config
        .model_name
        .clone()
        .unwrap_or_else(|| vision.config.provider.clone());
    let oracle_model = oracle.config.model_name.clone();

    // A workload handle that FAILS to resolve is a broken configuration, not
    // an absent route — surfacing the error keeps "configured but broken" from
    // masquerading as "not configured" (which is what `.ok()` used to do).
    let (ocr_handle, ocr_error) = match state.backend.ocr_provider_handle().await {
        Ok(handle) => (Some(handle), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let (title_handle, title_error) = match state.backend.title_provider_handle().await {
        Ok(handle) => (Some(handle), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let (web_filter_handle, web_filter_error) =
        match state.backend.web_filter_provider_handle().await {
            Ok(handle) => (Some(handle), None),
            Err(e) => (None, Some(e.to_string())),
        };
    // The decision route (the `auto`-mode reviewer, P4) has no fallback:
    // absent when unconfigured (not an error), an error when configured but
    // the provider no longer resolves.
    let decision_configured = state.backend.has_decision_provider().await;
    let (decision_handle, decision_error) = match state.backend.decision_provider_handle().await {
        Ok(handle) => (Some(handle), None),
        Err(e) if decision_configured => (None, Some(e.to_string())),
        Err(_) => (None, None),
    };
    let ocr_model = ocr_handle
        .as_ref()
        .and_then(|h| h.config.model_name.clone());
    let title_model = title_handle
        .as_ref()
        .and_then(|h| h.config.model_name.clone());
    let web_filter_model = web_filter_handle
        .as_ref()
        .and_then(|h| h.config.model_name.clone());
    let decision_model = decision_handle
        .as_ref()
        .and_then(|h| h.config.model_name.clone());

    let mut workloads = serde_json::Map::new();
    workloads.insert(
        "llm".into(),
        serde_json::to_value(
            WorkloadCapability::from_handle(&active).with_candidate_models(build_candidate_models(
                &active.id,
                &active.config.base_url,
                false,
            )),
        )
        .unwrap(),
    );
    workloads.insert(
        "fim".into(),
        serde_json::to_value(
            WorkloadCapability::from_handle(&fim).with_candidate_models(build_candidate_models(
                &fim.id,
                &fim.config.base_url,
                false,
            )),
        )
        .unwrap(),
    );
    workloads.insert(
        "vision".into(),
        serde_json::to_value(
            WorkloadCapability::from_handle(&vision).with_candidate_models(build_candidate_models(
                &vision.id,
                &vision.config.base_url,
                true,
            )),
        )
        .unwrap(),
    );
    match (ocr_handle.as_ref(), ocr_error.as_ref()) {
        (Some(handle), _) => {
            workloads.insert(
                "ocr".into(),
                serde_json::to_value(
                    WorkloadCapability::from_handle(handle).with_candidate_models(
                        build_candidate_models(&handle.id, &handle.config.base_url, false),
                    ),
                )
                .unwrap(),
            );
        }
        (None, Some(error)) => {
            workloads.insert(
                "ocr".into(),
                serde_json::to_value(WorkloadCapability::from_error(error)).unwrap(),
            );
        }
        (None, None) => {}
    }
    match (title_handle.as_ref(), title_error.as_ref()) {
        (Some(handle), _) => {
            workloads.insert(
                "title".into(),
                serde_json::to_value(
                    WorkloadCapability::from_handle(handle).with_candidate_models(
                        build_candidate_models(&handle.id, &handle.config.base_url, false),
                    ),
                )
                .unwrap(),
            );
        }
        (None, Some(error)) => {
            workloads.insert(
                "title".into(),
                serde_json::to_value(WorkloadCapability::from_error(error)).unwrap(),
            );
        }
        (None, None) => {}
    }
    match (web_filter_handle.as_ref(), web_filter_error.as_ref()) {
        (Some(handle), _) => {
            workloads.insert(
                "webFilter".into(),
                serde_json::to_value(
                    WorkloadCapability::from_handle(handle).with_candidate_models(
                        build_candidate_models(&handle.id, &handle.config.base_url, false),
                    ),
                )
                .unwrap(),
            );
        }
        (None, Some(error)) => {
            workloads.insert(
                "webFilter".into(),
                serde_json::to_value(WorkloadCapability::from_error(error)).unwrap(),
            );
        }
        (None, None) => {}
    }
    // The `auto`-mode reviewer's route (P4). Like embeddings it has no chat
    // fallback, so an unconfigured server simply has no `decision` workload —
    // which the web's Routing reads as "no reviewer".
    match (decision_handle.as_ref(), decision_error.as_ref()) {
        (Some(handle), _) => {
            workloads.insert(
                "decision".into(),
                serde_json::to_value(
                    WorkloadCapability::from_handle(handle).with_candidate_models(
                        build_candidate_models(&handle.id, &handle.config.base_url, false),
                    ),
                )
                .unwrap(),
            );
        }
        (None, Some(error)) => {
            workloads.insert(
                "decision".into(),
                serde_json::to_value(WorkloadCapability::from_error(error)).unwrap(),
            );
        }
        (None, None) => {}
    }

    axum::Json(serde_json::json!({
        "chat":        true,
        // The coder lane is the runner, and this old field is read from the
        // runner's own row (decision of 11-12, question 22.1): a runner that is
        // configured but does not answer is not a lane anybody can use, and
        // saying `true` beside a row that says «caída» offered a form that could
        // only fail. A build without a runner has no row on, so no lane.
        "coder":       state
            .pieces
            .snapshot()
            .iter()
            .find(|piece| piece.id == "runner")
            .is_some_and(|piece| piece.state == crate::pieces::PieceState::On),
        "fim":         true,
        "vision":      vision.config.vision_supported_for_active_model(),
        "webSearch":   state.backend.allow_outbound_api()
            && state.backend.exa_api_key_configured(&state.config.tools),
        "oracleCall":  has_oracle,
        "agentModel":  agent_model,
        "fimModel":    fim_model,
        "visionModel": vision_model,
        "oracleModel": oracle_model,
        "ocrModel": ocr_model,
        "titleModel": title_model,
        "ocrProviderId": ocr_handle.as_ref().map(|h| h.id.clone()),
        "ocrProviderLabel": ocr_handle.as_ref().map(|h| h.config.display_name(&h.id)),
        "ocrError": ocr_error,
        "titleProviderId": title_handle.as_ref().map(|h| h.id.clone()),
        "titleProviderLabel": title_handle.as_ref().map(|h| h.config.display_name(&h.id)),
        "titleError": title_error,
        "webFilterProviderId": web_filter_handle.as_ref().map(|h| h.id.clone()),
        "webFilterProviderLabel": web_filter_handle.as_ref().map(|h| h.config.display_name(&h.id)),
        "webFilterModel": web_filter_model,
        "webFilterError": web_filter_error,
        "decisionProviderId": decision_handle.as_ref().map(|h| h.id.clone()),
        "decisionProviderLabel": decision_handle.as_ref().map(|h| h.config.display_name(&h.id)),
        "decisionModel": decision_model,
        "decisionError": decision_error,
        "decisionConfigured": decision_configured,
        // True when a reviewer is actually wired into the agents — the
        // decision route resolves. Mirrors `decisionConfigured`, which only
        // says the route was set (it may name a provider that is gone).
        "decisionReviewer": decision_handle.is_some(),
        // The bar in force, so a client that judges with this route blocks at
        // the same probability the server does.
        "decisionThreshold": state.backend.decision_threshold().await,
        "providerId":  active.id,
        "providerLabel": active.config.display_name(&active.id),
        "fimProviderId": fim.id,
        "fimProviderLabel": fim.config.display_name(&fim.id),
        "visionProviderId": vision.id,
        "visionProviderLabel": vision.config.display_name(&vision.id),
        "oracleProviderId": if has_oracle { serde_json::Value::String(oracle.id.clone()) } else { serde_json::Value::Null },
        "oracleProviderLabel": if has_oracle { serde_json::Value::String(oracle.config.display_name(&oracle.id)) } else { serde_json::Value::Null },
        "assistantName": state.config.agent.assistant_name,
        "defaultSurface": state.config.agent.default_surface.as_str(),
        "defaultWorkload": state.config.agent.default_workload.as_str(),
        // Word export shells out to pandoc; say up front whether this host
        // has it, so the client greys the menu entry instead of offering a
        // download that 503s.
        "docxExport": crate::doc_convert::export::docx_export_available(),
        // What turns speech into text here, or null: the web offers dictation
        // only where there is an ear, and says when the voice leaves the house.
        "dictationEar": state.audio.engine().await.ok().map(crate::audio::Engine::word),
        "hostToolDiscovery": true,
        "serverToolFamilies": ["workspace", "attachments", "artifacts", "execution", "memory", "policy"],
        "attachments": {
            "image": vision.config.vision_supported_for_active_model(),
            "audio": false,
            "video": false,
            "document": true,
            "code": true,
        },
        "artifacts": {
            "list": true,
            "publish": true,
            "download": true,
        },
        // The services this server can reach, with the state the background
        // probe left them in (design 07-12, §5 step 1). Never in `/health`:
        // that endpoint is the deploy's, and "you have the OCR off" must not
        // read as "the deploy failed". The snapshot is read from memory, so a
        // piece that is slow cannot make this request slow.
        "pieces": state.pieces.snapshot(),
        "workloads": workloads,
        "version":     env!("CARGO_PKG_VERSION"),
    }))
}

pub(crate) async fn provider_catalog_handler() -> impl IntoResponse {
    let anchor = std::env::current_dir().ok();
    // Templates, not the merged catalog: this endpoint feeds the "add provider"
    // form, and a provider the user already configured belongs to "Mis
    // providers". Serving the merge here listed an id they had typed as a
    // second template next to the real one.
    let providers = load_provider_catalog_templates(anchor.as_deref());
    axum::Json(serde_json::json!({ "providers": providers }))
}

pub(crate) async fn provider_models_handler(
    State(state): State<Arc<AppState>>,
    Path(provider_id): Path<String>,
) -> impl IntoResponse {
    let handle = match state.backend.provider_handle_for(&provider_id, None).await {
        Ok(h) => h,
        Err(e) => {
            return axum::Json(serde_json::json!({
                "models": [],
                "error": e.to_string(),
            }));
        }
    };

    let url = match blazer_common::llm::openai_compat_models_url(&handle.config.base_url) {
        Ok(u) => u,
        Err(e) => {
            return axum::Json(serde_json::json!({
                "models": [],
                "error": e.to_string(),
            }));
        }
    };

    let http = reqwest::Client::new();
    let mut req = http.get(&url);
    if let Some(key) = handle
        .config
        .api_key
        .as_ref()
        .filter(|k| !k.trim().is_empty())
    {
        req = req.bearer_auth(key);
    }

    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return axum::Json(serde_json::json!({
                    "models": [],
                    "error": format!("HTTP {}", status.as_u16()),
                }));
            }
            match serde_json::from_str::<blazer_common::llm::OpenAiCompatModelsResponse>(&body) {
                Ok(parsed) => {
                    let models: Vec<String> = parsed
                        .data
                        .into_iter()
                        .map(|e| e.id)
                        .filter(|id| !id.is_empty())
                        .collect();
                    axum::Json(serde_json::json!({ "models": models }))
                }
                Err(e) => axum::Json(serde_json::json!({
                    "models": [],
                    "error": e.to_string(),
                })),
            }
        }
        Err(e) => axum::Json(serde_json::json!({
            "models": [],
            "error": e.to_string(),
        })),
    }
}

pub(crate) async fn available_server_tools(state: &AppState) -> Vec<ToolType> {
    let routes = state.backend.route_handles().await.ok();
    let dedicated_vision = routes
        .as_ref()
        .map(|r| r.configured_vision_provider_id.is_some())
        .unwrap_or(false);
    let agent_has_native_vision = routes
        .as_ref()
        .map(|r| r.agent.config.vision_supported_for_active_model())
        .unwrap_or(false);
    let vision_supported = routes
        .as_ref()
        .map(|r| r.vision.config.vision_supported_for_active_model())
        .unwrap_or(false);
    let image_analysis_available =
        vision_supported && (dedicated_vision || !agent_has_native_vision);
    let allow_outbound_api = state.backend.allow_outbound_api();
    // A closed backend keeps `mcp_call` for the connectors that run on this
    // machine; the remote ones are neither offered nor callable (03-12).
    let has_mcp = active_mcp_manager(state)
        .await
        .map(|manager| crate::mcp_handlers::connectors_this_backend_may_use(
            state.config.backend.allow_outbound_api,
            Some(&manager),
        ))
        .unwrap_or(false);

    [
        ToolType::ReadFile,
        ToolType::WriteFile,
        ToolType::EditFile,
        ToolType::NotebookEdit,
        ToolType::ListDir,
        ToolType::MoveFile,
        ToolType::CopyFile,
        ToolType::Grep,
        ToolType::Glob,
        ToolType::Bash,
        ToolType::Git,
        ToolType::WorkspaceExec,
        ToolType::WorkspacePutAttachment,
        ToolType::ArtifactList,
        ToolType::ArtifactRead,
        ToolType::ArtifactPublish,
        ToolType::Canvas,
        ToolType::CanvasEdit,
        ToolType::WebFetch,
        ToolType::WebSearch,
        ToolType::YoutubeSearch,
        ToolType::YoutubeInspect,
        ToolType::YoutubeFrames,
        ToolType::StorageRead,
        ToolType::StorageWrite,
        ToolType::ContactsRead,
        ToolType::ContactsWrite,
        ToolType::GithubRead,
        ToolType::GithubWrite,
        ToolType::FigmaInspect,
        ToolType::FigmaExport,
        ToolType::MailRead,
        ToolType::MailWrite,
        ToolType::ImageAnalysis,
        ToolType::HostCapabilities,
        ToolType::ToolSearch,
        ToolType::AskUser,
        ToolType::McpCall,
        ToolType::KnowledgeSearch,
        ToolType::Ocr,
        ToolType::ReadAttachmentPages,
        ToolType::RenderPdfPages,
    ]
    .iter()
    .filter(|tool| match *tool {
        ToolType::ImageAnalysis => image_analysis_available,
        // Rendering pages to images only helps if they can then be seen — expose
        // it when a vision path exists (dedicated route or a native-vision chat
        // model). Otherwise the model is steered to `ocr`.
        ToolType::RenderPdfPages => vision_supported || agent_has_native_vision,
        ToolType::WebFetch
        | ToolType::WebSearch
        | ToolType::YoutubeSearch
        | ToolType::YoutubeInspect
        | ToolType::GithubRead
        | ToolType::GithubWrite
        | ToolType::FigmaInspect => allow_outbound_api,
        ToolType::YoutubeFrames | ToolType::FigmaExport => {
            allow_outbound_api && (vision_supported || agent_has_native_vision)
        }
        ToolType::McpCall => has_mcp,
        _ => true,
    })
    .cloned()
    .collect()
}

/// `GET /api/agent-tools` — the families a person's agent can switch off.
///
/// One table, in `blazer_common::tools`, shared with the designer's `list_tools`
/// and with the form (DA4). The route exists now so the form has something to
/// read when it stops hard-coding `file_read` and friends (P10).
pub(crate) async fn agent_tools_handler() -> impl IntoResponse {
    let families = blazer_common::tools::agent_tool_families()
        .iter()
        .map(|family| {
            serde_json::json!({
                "key": family.key,
                "label": family.label,
                "label_es": family.label_es,
                "paid": family.paid,
                "reaches_outside": family.reaches_outside,
                "tools": family.tools.iter().map(|tool| tool.name()).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    axum::Json(serde_json::json!({ "families": families }))
}

pub(crate) async fn tools_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let tools = available_server_tools(&state).await;
    axum::Json(serde_json::json!({
        "tools": tools.iter().map(ToolType::name).collect::<Vec<_>>()
    }))
}

pub(crate) async fn tool_schema_handler(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ToolSchemaQuery>,
) -> impl IntoResponse {
    let tools = available_server_tools(&state).await;
    let active = state.backend.active_provider_handle().await.ok();
    let provider = query
        .provider
        .or_else(|| active.as_ref().map(|value| value.id.clone()));
    let model = query.model.or_else(|| {
        active
            .as_ref()
            .and_then(|value| value.config.model_name.clone())
    });

    let items = tools
        .into_iter()
        .map(|tool| ToolCatalogItemView {
            id: tool.name().to_string(),
            description: tool.description().to_string(),
            parameters: tool.parameters_schema(),
            guidance: tool.guidance(),
            read_only: tool.is_read_only(),
            destructive: tool.is_destructive(),
            network: tool.is_network(),
        })
        .collect::<Vec<_>>();

    axum::Json(serde_json::json!({
        "provider": provider,
        "model": model,
        "tools": items,
    }))
}

pub(crate) async fn backend_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.backend.snapshot().await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn select_backend_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::SelectBackendRequest>,
) -> impl IntoResponse {
    match state.backend.select_backend(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn refresh_models_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::RefreshModelsRequest>,
) -> impl IntoResponse {
    // The web asks for this every time the model picker opens and every time
    // a provider is clicked in it. Re-downloading the whole models.dev
    // catalogue (~6 MB) on each of those made the picker sit on «Refrescando»
    // for seconds; the catalogue barely changes, so a day-old copy is fine.
    // The provider's own model list below is still fetched live.
    let _ = blazer_common::models_dev::refresh_cache_if_stale().await;
    match state.backend.refresh_models(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn add_provider_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::AddProviderRequest>,
) -> impl IntoResponse {
    match state.backend.add_provider(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn remove_provider_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<RemoveProviderRequest>,
) -> impl IntoResponse {
    match state.backend.remove_provider(&request.id).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

/// Turn one provider off, or back on. The key and every setting stay in
/// `providers.json`; only the choice of using it changes (lote 163).
pub(crate) async fn set_provider_enabled_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<SetProviderEnabledRequest>,
) -> impl IntoResponse {
    match state
        .backend
        .set_provider_enabled(&request.provider_id, request.enabled)
        .await
    {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn set_local_slots_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::SetLocalSlotsRequest>,
) -> impl IntoResponse {
    match state.backend.set_local_slots(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn set_model_variant_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::SetModelVariantRequest>,
) -> impl IntoResponse {
    match state.backend.set_model_variant(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn remove_model_variant_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::RemoveModelVariantRequest>,
) -> impl IntoResponse {
    match state
        .backend
        .remove_model_variant(&request.provider_id, &request.id)
        .await
    {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

/// The LoRAs a llama-server has loaded. `known: false` means nobody could say,
/// which is not the same as having none.
pub(crate) async fn lora_adapters_handler(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LocalSlotsQuery>,
) -> impl IntoResponse {
    match state.backend.lora_adapters(&query.provider_id).await {
        Ok(adapters) => axum::Json(serde_json::json!({
            "known": adapters.is_some(),
            "adapters": adapters.unwrap_or_default(),
        })),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

/// What llama-server says about its own slots: `slots_n_ctx` per slot and how
/// many it serves. Asked live, because the answer is the server's
/// configuration, not something to keep a copy of.
pub(crate) async fn local_slots_props_handler(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LocalSlotsQuery>,
) -> impl IntoResponse {
    let provider_id = query.provider_id.trim().to_string();
    let config = {
        let providers = state.backend.providers_snapshot().await;
        match providers.get(&provider_id) {
            Some(config) => config.clone(),
            None => {
                return axum::Json(
                    serde_json::json!({ "error": format!("provider '{provider_id}' is not found") }),
                );
            }
        }
    };
    let url = blazer_common::reasoning::props_url_for_base(&config.base_url);
    let mut request = reqwest::Client::new().get(&url).timeout(std::time::Duration::from_secs(5));
    if let Some(key) = config.resolved_api_key().filter(|key| !key.trim().is_empty()) {
        request = request.bearer_auth(key);
    }
    match request.send().await {
        Ok(response) if response.status().is_success() => {
            let body: serde_json::Value =
                response.json().await.unwrap_or(serde_json::Value::Null);
            let slots_n_ctx: Vec<u64> = body
                .get("slots_n_ctx")
                .and_then(|value| value.as_array())
                .map(|slots| slots.iter().filter_map(serde_json::Value::as_u64).collect())
                .unwrap_or_default();
            let total_slots = body
                .get("total_slots")
                .and_then(serde_json::Value::as_u64)
                .or_else(|| {
                    // A single-slot build reports one context and no array.
                    body.get("default_generation_settings")
                        .and_then(|settings| settings.get("n_ctx"))
                        .and_then(serde_json::Value::as_u64)
                        .filter(|n_ctx| *n_ctx > 0)
                        .map(|_| 1)
                });
            axum::Json(serde_json::json!({
                "providerId": provider_id,
                "reachable": true,
                "slotsNctx": slots_n_ctx,
                "totalSlots": total_slots,
            }))
        }
        Ok(response) => axum::Json(serde_json::json!({
            "providerId": provider_id,
            "reachable": false,
            "error": format!("HTTP {}", response.status().as_u16()),
        })),
        Err(error) => axum::Json(serde_json::json!({
            "providerId": provider_id,
            "reachable": false,
            "error": error.to_string(),
        })),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocalSlotsQuery {
    provider_id: String,
}

pub(crate) async fn set_model_context_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SetModelContextRequest>,
) -> impl IntoResponse {
    match state
        .backend
        .set_model_context(&req.provider_id, &req.model, req.context_tokens)
        .await
    {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn set_model_output_tokens_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SetModelOutputTokensRequest>,
) -> impl IntoResponse {
    match state
        .backend
        .set_model_output_tokens(&req.provider_id, &req.model, req.output_tokens)
        .await
    {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn set_model_metadata_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::SetModelMetadataRequest>,
) -> impl IntoResponse {
    match state.backend.set_model_metadata(request).await {
        Ok(metadata) => axum::Json(serde_json::json!(metadata)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn model_metadata_handler(
    State(state): State<Arc<AppState>>,
    Query(query): Query<backend::ModelMetadataQuery>,
) -> impl IntoResponse {
    match state
        .backend
        .model_metadata(&query.provider_id, &query.model)
        .await
    {
        Ok(metadata) => axum::Json(serde_json::json!(metadata)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn set_model_reasoning_effort_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SetModelReasoningEffortRequest>,
) -> impl IntoResponse {
    match state
        .backend
        .set_model_reasoning_effort(&req.provider_id, &req.model, req.reasoning_effort)
        .await
    {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn set_model_tool_mode_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SetModelToolModeRequest>,
) -> impl IntoResponse {
    match state
        .backend
        .set_model_tool_mode(&req.provider_id, &req.model, req.mode)
        .await
    {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

/// Lets the web UI filter the reasoning-effort dropdown down to what the
/// given provider/model combination actually supports, instead of showing a
/// fixed list for every provider regardless of what the upstream API accepts
/// (mirrors the TUI's `filter_effort_options_for_provider`).
///
/// The caps come from the same cached `/props` probe the snapshot reads
/// (`BackendManager::probed_effort_caps`), so the two surfaces cannot answer
/// with different ladders (review of lot 66, B2).
pub(crate) async fn valid_efforts_handler(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ValidEffortsQuery>,
) -> impl IntoResponse {
    let caps = state.backend.probed_effort_caps(&query.provider_id).await;
    // A hand-written ladder (`modelOverrides.<model>.effortValues`) is the
    // person's own statement about this model, so it needs no probe and no
    // catalogue: it is read from the provider's config and wins.
    let manual = match state
        .backend
        .provider_handle_for(&query.provider_id, None)
        .await
    {
        Ok(handle) => handle.config.manual_effort_values_for(&query.model),
        Err(_) => None,
    };
    let (valid, provider_name) =
        backend::efforts_answer(manual, &query.provider_id, &query.model, &caps);
    axum::Json(serde_json::json!({
        "valid": valid,
        "providerName": provider_name,
    }))
}

#[cfg(test)]
mod valid_efforts_tests {
    use super::*;
    use crate::backend::efforts_answer;
    use blazer_common::reasoning::ReasoningCaps;

    /// Un endpoint local que anuncia su propia escalera (Qwen3.8: xhigh,
    /// medium, low). Sin override, esto es lo que la web ofrece.
    fn caps_with_own_ladder() -> ReasoningCaps {
        ReasoningCaps {
            is_llamacpp: true,
            supports_enable_thinking: true,
            effort_ladder: vec!["low".into(), "medium".into(), "xhigh".into()],
            supports_preserve_reasoning: false,
        }
    }

    /// Lo que la persona escribe a mano en `providers.json`
    /// (`modelOverrides.<model>.effortValues`) manda sobre lo que anuncia el
    /// servidor del modelo. Antes la web preguntaba y recibía la escalera del
    /// endpoint, ignorando el override.
    #[test]
    fn a_hand_written_ladder_beats_what_the_endpoint_announces() {
        let mut config = crate::config::LlmConfig::default();
        config.model_overrides.insert(
            "ornith-1.0-35b".to_string(),
            blazer_common::llm::ModelOverride {
                effort_values: Some(vec!["none".into(), "low".into(), "max".into()]),
                ..Default::default()
            },
        );
        let manual = config.manual_effort_values_for("ornith-1.0-35b");
        let (valid, name) = efforts_answer(
            manual,
            "local",
            "ornith-1.0-35b",
            &caps_with_own_ladder(),
        );
        assert_eq!(
            valid,
            vec!["none".to_string(), "low".to_string(), "max".to_string()],
            "the person's ladder is what the picker shows"
        );
        assert_eq!(name, "ornith-1.0-35b");
    }

    /// El modelo del override puede venir con prefijo de proveedor: la misma
    /// escalera vale para `local/ornith-1.0-35b` y `ornith-1.0-35b`.
    #[test]
    fn a_prefixed_model_name_finds_the_same_override() {
        let mut config = crate::config::LlmConfig::default();
        config.model_overrides.insert(
            "local/ornith-1.0-35b".to_string(),
            blazer_common::llm::ModelOverride {
                effort_values: Some(vec!["on".into(), "off".into()]),
                ..Default::default()
            },
        );
        assert_eq!(
            config.manual_effort_values_for("ornith-1.0-35b"),
            Some(vec!["on".to_string(), "off".to_string()])
        );
    }

    /// Sin nada a mano, la respuesta sigue siendo la del endpoint/catálogo:
    /// el override se suma delante, no sustituye a lo que ya funcionaba.
    #[test]
    fn without_an_override_the_endpoint_ladder_stays() {
        let config = crate::config::LlmConfig::default();
        assert_eq!(config.manual_effort_values_for("ornith-1.0-35b"), None);
        let (valid, name) = efforts_answer(
            config.manual_effort_values_for("ornith-1.0-35b"),
            "local",
            "ornith-1.0-35b",
            &caps_with_own_ladder(),
        );
        assert_eq!(
            valid,
            vec!["none".to_string(), "low".to_string(), "medium".to_string(), "xhigh".to_string()],
            "the endpoint's own ladder (plus `none`) is still the answer"
        );
        assert_eq!(name, "Local (escalera del modelo)");
    }

    /// Un `effortValues: []` no es una escalera: manda el endpoint.
    #[test]
    fn an_empty_override_is_not_a_ladder() {
        let mut config = crate::config::LlmConfig::default();
        config.model_overrides.insert(
            "ornith-1.0-35b".to_string(),
            blazer_common::llm::ModelOverride {
                effort_values: Some(Vec::new()),
                ..Default::default()
            },
        );
        assert_eq!(config.manual_effort_values_for("ornith-1.0-35b"), None);
    }
}

/// Every provider in the chain, in the order they will be spent, and whether
/// each one has a key. The order is part of the answer: it is what tells the
/// user which allowance is being used first.
pub(crate) async fn get_search_keys_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let tiers = state.search_tiers.read().await.clone();
    let providers: Vec<_> = state
        .config
        .tools
        .search_order()
        .into_iter()
        .map(|provider| {
            serde_json::json!({
                "id": provider.id(),
                "configured": state.backend.search_key_configured(&state.config.tools, provider),
                // What this provider sells, and which one is selected. Sent
                // together so the UI never has to guess a provider's vocabulary
                // — Tavily's "basic" and Parallel's "turbo" are not the same
                // ladder.
                "tiers": provider.tiers(),
                "tier": tiers
                    .get(provider.id())
                    .map(String::as_str)
                    .or_else(|| state.config.tools.search_tier(provider)),
            })
        })
        .collect();
    axum::Json(serde_json::json!({ "providers": providers }))
}

#[derive(serde::Deserialize)]
pub(crate) struct SetSearchTierRequest {
    pub tier: Option<String>,
}

/// Choose which tier to buy from a provider. An empty tier clears the override
/// and returns the adapter to its own default.
pub(crate) async fn set_search_tier_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(provider): axum::extract::Path<String>,
    Json(request): Json<SetSearchTierRequest>,
) -> impl IntoResponse {
    let Some(provider) = blazer_core::tools::web::SearchProvider::parse(&provider) else {
        return axum::Json(serde_json::json!({ "error": "unknown search provider" }));
    };
    let tier = request
        .tier
        .as_deref()
        .map(str::trim)
        .filter(|tier| !tier.is_empty());
    // Refuse a tier this provider does not sell rather than passing it through
    // to be rejected — or worse, silently charged at another rate.
    if let Some(tier) = tier {
        if !provider.tiers().contains(&tier) {
            return axum::Json(serde_json::json!({
                "error": format!("{} has no tier '{}'", provider.id(), tier)
            }));
        }
    }
    {
        let mut tiers = state.search_tiers.write().await;
        match tier {
            Some(tier) => {
                tiers.insert(provider.id().to_string(), tier.to_string());
            }
            None => {
                tiers.remove(provider.id());
            }
        }
        let mut store = crate::research::load_settings_store();
        store.search_tiers = tiers.clone();
        if let Err(error) = crate::research::save_settings_store(&store) {
            tracing::warn!(error = %error, "search tier store write failed");
        }
    }
    axum::Json(serde_json::json!({ "id": provider.id(), "tier": tier }))
}

pub(crate) async fn set_search_key_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(provider): axum::extract::Path<String>,
    Json(request): Json<SetExaKeyRequest>,
) -> impl IntoResponse {
    let Some(provider) = blazer_core::tools::web::SearchProvider::parse(&provider) else {
        return axum::Json(serde_json::json!({ "error": "unknown search provider" }));
    };
    let key = request.api_key.trim();
    if key.is_empty() {
        return axum::Json(serde_json::json!({ "error": "apiKey is required" }));
    }
    match state.backend.set_search_api_key(provider, key) {
        Ok(()) => axum::Json(serde_json::json!({ "configured": true })),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn delete_search_key_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(provider): axum::extract::Path<String>,
) -> impl IntoResponse {
    let Some(provider) = blazer_core::tools::web::SearchProvider::parse(&provider) else {
        return axum::Json(serde_json::json!({ "error": "unknown search provider" }));
    };
    match state.backend.clear_search_api_key(provider) {
        Ok(()) => axum::Json(serde_json::json!({ "configured": false })),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn get_exa_key_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "configured": state.backend.exa_api_key_configured(&state.config.tools),
    }))
}

pub(crate) async fn set_exa_key_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<SetExaKeyRequest>,
) -> impl IntoResponse {
    let key = request.api_key.trim();
    if key.is_empty() {
        return axum::Json(serde_json::json!({ "error": "apiKey is required" }));
    }
    match state.backend.set_exa_api_key(key) {
        Ok(()) => axum::Json(serde_json::json!({ "configured": true })),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn delete_exa_key_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.backend.clear_exa_api_key() {
        Ok(()) => axum::Json(serde_json::json!({ "configured": false })),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn update_backend_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::UpdateBackendRequest>,
) -> impl IntoResponse {
    match state.backend.update_backend(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn remove_model_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::RemoveModelRequest>,
) -> impl IntoResponse {
    match state.backend.remove_model(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

pub(crate) async fn update_backend_routes_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<backend::UpdateBackendRoutesRequest>,
) -> impl IntoResponse {
    match state.backend.update_routes(request).await {
        Ok(snapshot) => axum::Json(serde_json::json!(snapshot)),
        Err(e) => axum::Json(serde_json::json!({ "error": e.to_string() })),
    }
}

/// Deep Research settings (`[research]` + `[tools.web]`): live-editable via
/// the same backend-config update path, persisted to the writable store.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResearchSettingsUpdateRequest {
    #[serde(default)]
    pub research: Option<crate::config::ResearchConfig>,
    #[serde(default)]
    pub tools_web: Option<crate::config::ToolsWebConfig>,
}

pub(crate) async fn research_settings_get_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let research = state.research_config.read().await.clone();
    let tools_web = state.tools_web_config.read().await.clone();
    axum::Json(serde_json::json!({ "research": research, "toolsWeb": tools_web }))
}

pub(crate) async fn research_settings_update_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ResearchSettingsUpdateRequest>,
) -> impl IntoResponse {
    let mut store = crate::research::load_settings_store();
    if let Some(research) = request.research {
        *state.research_config.write().await = research.clone();
        store.research = Some(research);
    }
    if let Some(tools_web) = request.tools_web {
        *state.tools_web_config.write().await = tools_web.clone();
        store.tools_web = Some(tools_web);
    }
    if let Err(error) = crate::research::save_settings_store(&store) {
        tracing::warn!(error = %error, "research settings store write failed");
    }
    let research = state.research_config.read().await.clone();
    let tools_web = state.tools_web_config.read().await.clone();
    axum::Json(serde_json::json!({ "research": research, "toolsWeb": tools_web }))
}

pub(crate) async fn backend_complete_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<BackendCompleteRequest>,
) -> impl IntoResponse {
    if request.prompt.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "prompt cannot be empty" })),
        );
    }

    // One rule for the two doors: a program that names neither a provider nor a
    // model gets the chat's answer, not the active provider's. Falling back was
    // how a title or a summary was written by whatever model a sibling left
    // behind (22.3/22.4), and the relay already refuses it in
    // `relay::NO_PAIR_NOTICE`.
    if request
        .provider_id
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
        && requested_model(request.model.as_deref()).is_none()
    {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": crate::relay::NO_PAIR_NOTICE,
                "code": "no_pair",
            })),
        );
    }

    let active = match state
        .backend
        .provider_handle_for_request(
            request.provider_id.as_deref(),
            requested_model(request.model.as_deref()),
        )
        .await
    {
        Ok(handle) => handle,
        // A named provider/model that does not resolve is an error. Quietly
        // using the active provider would spend the caller's tokens on a
        // model it did not ask for. 400, as the relay answers: the caller named
        // something that is not here, and that is theirs to fix.
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({ "error": error.to_string(),
                    "code": "pair_not_found",
                })),
            );
        }
    };

    let mut config = active.config.to_provider_config_for(&active.id);
    if let Some(max_tokens) = request.max_tokens.filter(|value| *value > 0) {
        // Explicit per-request override from the caller — a declared value.
        config.max_tokens = Some(max_tokens);
    }
    if let Some(temperature) = request.temperature {
        config.temperature = Some(temperature);
    }

    let provider = create_provider(config);
    let provider_id = active.id.clone();
    let model = active.config.model_name.clone();
    let input = ChatInput {
        system: request.system,
        messages: vec![LlmChatMessage::text("user", request.prompt)],
        // Loose work: a title or a summary is never resumed, so it must not
        // take a conversation's llama-server slot. With no aux slot configured
        // the scheduler leaves it unpinned, as before.
        session_id: request
            .blazer_session_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
        slot_call_kind: blazer_common::llm::CallKind::parse(request.blazer_call_kind.as_deref()),
        ..Default::default()
    };
    // Through the manager's scheduler, so this one-shot goes to the aux slot
    // when the provider declared one (and nowhere otherwise).
    let scheduler = state
        .backend
        .slot_scheduler(&active.id, &active.config)
        .await;
    let provider: Arc<dyn blazer_common::llm::LlmProvider> = match scheduler {
        Some(scheduler) => crate::slots::pinned_provider(
            Arc::clone(&provider),
            scheduler,
            &active.config.base_url,
            active.config.resolved_api_key(),
        )
        .map(|pinned| pinned as Arc<dyn blazer_common::llm::LlmProvider>)
        .unwrap_or(provider),
        None => provider,
    };
    let cancel = CancellationToken::new();
    let mut rx = provider.stream_completion(input, cancel);
    let mut content = String::new();

    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content: chunk } => content.push_str(&chunk),
            StreamEvent::Done { .. } => {
                return (
                    StatusCode::OK,
                    axum::Json(serde_json::json!(BackendCompleteResponse {
                        content,
                        provider_id: provider_id.clone(),
                        model: model.clone(),
                    })),
                );
            }
            StreamEvent::Error { message } => {
                return (
                    StatusCode::BAD_GATEWAY,
                    axum::Json(serde_json::json!({ "error": message })),
                );
            }
            // Text protocol here — backend_complete never requests native tool calls.
            StreamEvent::ToolCalls(_) | StreamEvent::ToolCallDelta { .. } => {}
            // One-shot helper: no next turn to replay reasoning into, and no
            // surface on this path waiting for subscription windows. The cache
            // split is priced with the main turn, not with this call.
            StreamEvent::Reasoning(_)
            | StreamEvent::Usage(_)
            | StreamEvent::CacheUsage { .. }
            | StreamEvent::CacheDiagnostics(_) => {}
        }
    }

    (
        StatusCode::OK,
        axum::Json(serde_json::json!(BackendCompleteResponse {
            content,
            provider_id,
            model,
        })),
    )
}

pub(crate) async fn backend_title_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<BackendTitleRequest>,
) -> impl IntoResponse {
    let message = request.message.trim();
    if message.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "message cannot be empty" })),
        );
    }
    let requested = requested_model(request.model.as_deref());
    let requested_provider = request
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let names_a_pair = requested.is_some() || requested_provider.is_some();
    match super::generate_title(state.clone(), message, requested_provider, requested).await {
        Some(generated) if names_a_pair => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "title": generated.title,
                "providerId": generated.provider_id,
                "model": generated.model,
            })),
        ),
        Some(generated) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "title": generated.title })),
        ),
        None => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "title": fallback_session_title(message) })),
        ),
    }
}

/// How long one workload health probe may take before it is counted as a
/// failed probe. A probe result is a REPORT entry, never an error that aborts
/// the diagnostics response — the timeout exists so a wedged endpoint cannot
/// hang the endpoint instead.
pub(crate) const WORKLOAD_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WorkloadStatus {
    /// A dedicated route is configured and its endpoint answered the probe
    /// with a healthy status.
    Ok,
    /// A dedicated route is configured but cannot serve: resolution failed
    /// (misconfigured provider id), the probe errored, timed out, or the
    /// endpoint answered with a non-ok status (unauth, 5xx, …).
    Failing,
    /// No dedicated route is configured for this workload. Not a failure —
    /// there is simply nothing dedicated to probe. Never conflated with
    /// `Failing`: absent and broken are different values.
    NotConfigured,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkloadHealthReport {
    pub(crate) status: WorkloadStatus,
    /// The provider currently serving this workload (dedicated route, or the
    /// fallback when none is configured).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    /// Present only when `status == Failing`: what exactly went wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

impl WorkloadHealthReport {
    fn not_configured() -> Self {
        WorkloadHealthReport {
            status: WorkloadStatus::NotConfigured,
            provider_id: None,
            model: None,
            error: None,
        }
    }

    fn failing(error: String) -> Self {
        WorkloadHealthReport {
            status: WorkloadStatus::Failing,
            provider_id: None,
            model: None,
            error: Some(error),
        }
    }
}

/// Probe one provider handle. A probe failure is a RESULT — it downgrades the
/// report to `Failing` with the reason, it never aborts anything. The timeout
/// keeps a wedged endpoint (accepts, never answers) from hanging the caller:
/// the provider's own HTTP client has no total request timeout by design.
async fn probe_handle(
    handle: &backend::BackendProviderHandle,
    timeout: std::time::Duration,
    report: &mut WorkloadHealthReport,
) {
    match tokio::time::timeout(timeout, handle.client.health()).await {
        Ok(Ok(h)) if h.status == "ok" => {}
        Ok(Ok(h)) => {
            report.status = WorkloadStatus::Failing;
            report.error = Some(format!("endpoint answered the probe with '{}'", h.status));
        }
        Ok(Err(e)) => {
            report.status = WorkloadStatus::Failing;
            report.error = Some(format!("probe failed: {e}"));
        }
        Err(_) => {
            report.status = WorkloadStatus::Failing;
            report.error = Some(format!("probe timed out after {}ms", timeout.as_millis()));
        }
    }
}

/// Build the three-state health report for ONE workload route.
///
/// `dedicated_route_configured` says whether the operator has wired a
/// dedicated provider for this workload; `resolve` is the SAME resolver the
/// production handlers use (resolution semantics are untouched — only the
/// reporting is). A workload with no dedicated route reports `NotConfigured`
/// (recording which fallback provider would serve it, without probing it — the
/// active provider's health is `/health`'s contract). A configured route whose
/// handle cannot be resolved — a provider id that no longer exists — is
/// `Failing` with the resolution error, never "not configured".
pub(crate) async fn workload_health_report<F, Fut>(
    dedicated_route_configured: bool,
    probe_timeout: std::time::Duration,
    resolve: F,
) -> WorkloadHealthReport
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<backend::BackendProviderHandle>>,
{
    let resolved = resolve().await;
    if !dedicated_route_configured {
        let mut report = WorkloadHealthReport::not_configured();
        if let Ok(handle) = resolved {
            report.provider_id = Some(handle.id);
            report.model = handle.config.model_name;
        }
        return report;
    }

    let handle = match resolved {
        Ok(handle) => handle,
        Err(e) => return WorkloadHealthReport::failing(format!("route cannot be resolved: {e}")),
    };
    let mut report = WorkloadHealthReport {
        status: WorkloadStatus::Ok,
        provider_id: Some(handle.id.clone()),
        model: handle.config.model_name.clone(),
        error: None,
    };
    probe_handle(&handle, probe_timeout, &mut report).await;
    report
}

pub(crate) async fn diagnostics_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let backend = state.backend.as_ref();
    // All five probes run concurrently so a wedged endpoint costs one timeout,
    // not five, and every failure stays a per-workload result.
    let (title, ocr, vision, embeddings, web_filter, decision) = tokio::join!(
        workload_health_report(
            backend.has_title_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || backend.title_provider_handle(),
        ),
        workload_health_report(
            backend.has_ocr_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || backend.ocr_provider_handle(),
        ),
        workload_health_report(
            backend.has_vision_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || backend.vision_provider_handle(),
        ),
        workload_health_report(
            backend.has_embeddings_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || backend.embeddings_provider_handle(),
        ),
        workload_health_report(
            backend.has_web_filter_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || backend.web_filter_provider_handle(),
        ),
        workload_health_report(
            backend.has_decision_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || backend.decision_provider_handle(),
        ),
    );
    axum::Json(serde_json::json!({
        "workloads": {
            "title":      title,
            "ocr":        ocr,
            "vision":     vision,
            "embeddings": embeddings,
            "webFilter":  web_filter,
            "decision":   decision,
        },
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

#[cfg(test)]
mod candidate_model_tests {
    use super::*;

    /// The model picker is built from this. A provider nobody has heard of has
    /// nothing to offer — the important part being that it offers NOTHING
    /// rather than falling back to some other provider's model list, which is
    /// how a picker ends up showing models the endpoint cannot serve.
    #[test]
    fn an_unknown_provider_offers_no_models() {
        assert!(build_candidate_models(
            "not-a-real-provider-xyz",
            "https://nowhere.invalid/v1",
            false
        )
        .is_empty());
    }

    /// `vision_only` narrows, and every model it keeps really does declare
    /// vision. Derived from the catalog rather than hardcoded, so refreshing
    /// models.dev cannot quietly turn this into a test of nothing — the
    /// non-empty assertion is what keeps it honest.
    #[test]
    fn vision_only_keeps_a_subset_that_all_declare_vision() {
        let all = build_candidate_models("302ai", "", false);
        assert!(
            !all.is_empty(),
            "the fixture provider must exist in the catalog for this to test anything"
        );

        let vision = build_candidate_models("302ai", "", true);
        assert!(!vision.is_empty(), "the fixture provider has vision models");
        assert!(vision.len() < all.len(), "and also some without");

        for model in &vision {
            assert_eq!(
                model.vision,
                Some(true),
                "{} was kept by the vision filter without declaring vision",
                model.id
            );
            assert!(
                all.iter().any(|candidate| candidate.id == model.id),
                "{} is not even in the unfiltered list",
                model.id
            );
        }
    }

    /// A provider is found by id first, and by base URL when the id is unknown
    /// — that second path is what lets a user add a catalog provider under
    /// their own name and still get its metadata.
    #[test]
    fn a_provider_added_under_another_name_is_still_matched_by_its_url() {
        let by_id = build_candidate_models("302ai", "", false);
        let by_url = build_candidate_models(
            "my-own-name-for-it",
            &blazer_common::models_dev::baked_snapshot()
                .into_iter()
                .find(|entry| entry.id == "302ai")
                .expect("the fixture provider")
                .base_url,
            false,
        );
        assert_eq!(
            by_id.len(),
            by_url.len(),
            "the same provider reached two ways offers the same models"
        );
    }
}

#[cfg(test)]
mod request_model_tests {
    use super::*;

    #[test]
    fn a_title_request_without_a_model_still_parses() {
        // Every existing caller — the web, FenixPad, today's TUI — sends exactly
        // this. Adding a field must not make them a 422.
        let parsed: BackendTitleRequest =
            serde_json::from_value(serde_json::json!({ "message": "hola" })).unwrap();
        assert_eq!(parsed.message, "hola");
        assert!(parsed.model.is_none());
    }

    #[test]
    fn a_title_request_may_name_the_model_it_wants() {
        let parsed: BackendTitleRequest =
            serde_json::from_value(serde_json::json!({ "message": "hola", "model": "qwen3.6-4b" }))
                .unwrap();
        assert_eq!(parsed.model.as_deref(), Some("qwen3.6-4b"));
    }

    #[test]
    fn a_complete_request_may_name_the_model_it_wants() {
        let parsed: BackendCompleteRequest = serde_json::from_value(serde_json::json!({
            "system": "s",
            "prompt": "p",
            "model": "qwen3.6-4b"
        }))
        .unwrap();
        assert_eq!(parsed.model.as_deref(), Some("qwen3.6-4b"));
    }

    #[test]
    fn a_blank_requested_model_is_the_same_as_not_asking() {
        // A modal that writes an empty string must not be read as "the model named
        // empty string", which resolves to nothing and would fall back anyway —
        // but noisily, once per title.
        let parsed: BackendTitleRequest =
            serde_json::from_value(serde_json::json!({ "message": "hola", "model": "  " }))
                .unwrap();
        assert!(requested_model(parsed.model.as_deref()).is_none());
    }
}

#[cfg(test)]
mod diagnostics_tests {
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::time::Duration;

    use crate::backend::{BackendManager, UpdateBackendRoutesRequest};
    use crate::config::{Config, LlmConfig};

    use super::*;

    // ONE lock for the whole test binary (`crate::test_env`): these tests
    // redirect BLAZER_ROUTES_FILE / BLAZER_AUTH_FILE, and a lock per module
    // would leave them racing over the same process-global path.
    use crate::test_env::env_lock;

    struct EnvOverride {
        name: &'static str,
        previous: Option<OsString>,
    }

    impl EnvOverride {
        /// A plain value, not a path — and `None` removes the variable.
        fn value(name: &'static str, value: Option<&str>) -> Self {
            let previous = std::env::var_os(name);
            // SAFETY: diagnostics tests serialize env mutation with every other
            // blazer-server test through the shared `env_lock`.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
            Self { name, previous }
        }

        fn set(name: &'static str, value: &std::path::Path) -> Self {
            let previous = std::env::var_os(name);
            // SAFETY: diagnostics tests serialize env mutation with every other
            // blazer-server test through the shared `env_lock`.
            unsafe {
                std::env::set_var(name, value);
            }
            Self { name, previous }
        }
    }

    impl Drop for EnvOverride {
        fn drop(&mut self) {
            // SAFETY: see EnvOverride::set.
            unsafe {
                if let Some(previous) = self.previous.take() {
                    std::env::set_var(self.name, previous);
                } else {
                    std::env::remove_var(self.name);
                }
            }
        }
    }

    fn unique_temp_path(name: &str) -> PathBuf {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "blazer-diagnostics-test-{}-{}-{}",
            std::process::id(),
            now,
            name
        ))
    }

    fn local_provider(label: &str, model: &str) -> LlmConfig {
        LlmConfig {
            label: Some(label.into()),
            base_url: "http://127.0.0.1:9/v1".into(),
            model_name: Some(model.into()),
            models: vec![model.into()],
            ..LlmConfig::default()
        }
    }

    fn routes_request(
        ocr: Option<&str>,
        title: Option<&str>,
        vision: Option<&str>,
    ) -> UpdateBackendRoutesRequest {
        UpdateBackendRoutesRequest {
            active_provider_id: None,
            fim_provider_id: None,
            vision_provider_id: vision.map(ToOwned::to_owned),
            oracle_provider_id: None,
            ocr_provider_id: ocr.map(ToOwned::to_owned),
            title_provider_id: title.map(ToOwned::to_owned),
            web_filter_provider_id: None,
            decision_provider_id: None,
            designer_provider_id: None,
            fim_model: None,
            vision_model: None,
            oracle_model: None,
            ocr_model: None,
            title_model: None,
            web_filter_model: None,
            decision_model: None,
            designer_model: None,
            decision_threshold: None,
        }
    }

    /// A URL on a port we just closed: the next connect is refused, which makes
    /// the probe fail fast and deterministically.
    async fn dead_http_url() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        format!("http://{addr}/v1")
    }

    /// A real HTTP endpoint that answers every request (including the health
    /// probe's GET /v1/models) with 200 OK.
    async fn spawn_ok_server() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
                        )
                        .await;
                });
            }
        });
        format!("http://{addr}/v1")
    }

    /// An endpoint that accepts connections and then never answers — the case
    /// that used to hang a healthcheck forever (no total request timeout on the
    /// provider HTTP client). The diagnostics probe must time out instead.
    async fn spawn_hanging_server() -> String {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    std::future::pending::<()>().await;
                });
            }
        });
        format!("http://{addr}/v1")
    }

    /// Build a manager with `alpha` as the active provider plus the providers
    /// given, with all writable-store paths pointed at isolated temp files.
    /// The env overrides live in the fixture for the whole test — dropping them
    /// early would point the manager at the real ~/.blazer stores.
    struct ManagerFixture {
        manager: BackendManager,
        _providers_env: EnvOverride,
        _auth_env: EnvOverride,
        _routes_env: EnvOverride,
        providers_path: PathBuf,
        auth_path: PathBuf,
        routes_path: PathBuf,
    }

    async fn manager_with(extra: Vec<(&str, LlmConfig)>) -> ManagerFixture {
        let providers_path = unique_temp_path("providers.json");
        let auth_path = unique_temp_path("auth.json");
        let routes_path = unique_temp_path("routes.json");
        let providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        for (id, llm) in extra {
            config.providers.insert(id.into(), llm);
        }
        let manager = BackendManager::new(&config).unwrap();
        ManagerFixture {
            manager,
            _providers_env: providers_env,
            _auth_env: auth_env,
            _routes_env: routes_env,
            providers_path,
            auth_path,
            routes_path,
        }
    }

    fn cleanup(fixture: &ManagerFixture) {
        let _ = std::fs::remove_file(&fixture.providers_path);
        let _ = std::fs::remove_file(&fixture.auth_path);
        let _ = std::fs::remove_file(&fixture.routes_path);
    }

    /// A workload with no dedicated route must report `NotConfigured` — and the
    /// report records which fallback provider would serve it (except
    /// embeddings, which has no fallback at all).
    #[tokio::test]
    async fn unconfigured_workloads_report_not_configured() {
        let _guard = env_lock().lock().unwrap();
        let fixture = manager_with(vec![]).await;
        let manager = &fixture.manager;

        let title = workload_health_report(
            manager.has_title_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.title_provider_handle(),
        )
        .await;
        assert_eq!(title.status, WorkloadStatus::NotConfigured);
        assert_eq!(title.provider_id.as_deref(), Some("alpha"));

        let ocr = workload_health_report(
            manager.has_ocr_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.ocr_provider_handle(),
        )
        .await;
        assert_eq!(ocr.status, WorkloadStatus::NotConfigured);
        assert_eq!(ocr.provider_id.as_deref(), Some("alpha"));

        let web_filter = workload_health_report(
            manager.has_web_filter_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.web_filter_provider_handle(),
        )
        .await;
        assert_eq!(web_filter.status, WorkloadStatus::NotConfigured);
        assert_eq!(
            web_filter.provider_id.as_deref(),
            Some("alpha"),
            "an unconfigured web_filter workload records the active-provider fallback"
        );

        let vision = workload_health_report(
            manager.has_vision_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.vision_provider_handle(),
        )
        .await;
        assert_eq!(vision.status, WorkloadStatus::NotConfigured);

        let embeddings = workload_health_report(
            manager.has_embeddings_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.embeddings_provider_handle(),
        )
        .await;
        assert_eq!(embeddings.status, WorkloadStatus::NotConfigured);
        assert!(embeddings.provider_id.is_none());
        assert!(embeddings.error.is_none());

        // The auto-mode reviewer (P4) is the same family: no decision route
        // means no reviewer, and saying "not configured" is not saying "broken".
        let decision = workload_health_report(
            manager.has_decision_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.decision_provider_handle(),
        )
        .await;
        assert_eq!(decision.status, WorkloadStatus::NotConfigured);
        assert!(decision.provider_id.is_none());
        assert!(decision.error.is_none());

        cleanup(&fixture);
    }

    /// The core regression: a configured route whose endpoint is unreachable
    /// must be reported `Failing` — under no circumstances may it collapse into
    /// the same value as an unconfigured route. (The old `.ok()` swallow did
    /// exactly that.)
    #[tokio::test]
    async fn configured_but_unreachable_route_reports_failing_never_not_configured() {
        let _guard = env_lock().lock().unwrap();
        let mut ocr_provider = local_provider("Ocr", "ocr-model");
        ocr_provider.base_url = dead_http_url().await;
        let fixture = manager_with(vec![("ocr", ocr_provider)]).await;
        let manager = &fixture.manager;
        manager
            .update_routes(routes_request(Some("ocr"), None, None))
            .await
            .unwrap();

        let report = workload_health_report(
            manager.has_ocr_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.ocr_provider_handle(),
        )
        .await;

        assert_eq!(report.status, WorkloadStatus::Failing);
        assert_ne!(
            report.status,
            WorkloadStatus::NotConfigured,
            "a configured-but-unreachable route must never read as not-configured"
        );
        assert!(
            report.error.is_some(),
            "the failure must carry the probe error"
        );

        cleanup(&fixture);
    }

    /// A dedicated route pointing at a provider id that does not exist in the
    /// provider map is a misconfiguration, not an absence — resolution errors
    /// are reported, never swallowed into "not configured". This is the
    /// hand-edited-route-store path: `update_routes` validates ids, but the
    /// stored routes file is loaded unvalidated at construction (that is how a
    /// stale route survives a provider being removed).
    #[tokio::test]
    async fn misconfigured_provider_id_reports_failing_never_not_configured() {
        let _guard = env_lock().lock().unwrap();
        let providers_path = unique_temp_path("providers.json");
        let auth_path = unique_temp_path("auth.json");
        let routes_path = unique_temp_path("routes.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);
        blazer_common::routes_store::save_at(
            &routes_path,
            &blazer_common::routes_store::RoutesStoreFile {
                ocr_provider_id: Some("ghost".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        let manager = BackendManager::new(&config).unwrap();

        let report = workload_health_report(
            manager.has_ocr_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.ocr_provider_handle(),
        )
        .await;

        assert_eq!(report.status, WorkloadStatus::Failing);
        assert_ne!(report.status, WorkloadStatus::NotConfigured);
        assert!(
            report
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("ghost"),
            "the report must say which provider id failed to resolve: {:?}",
            report.error
        );

        let _ = std::fs::remove_file(&providers_path);
        let _ = std::fs::remove_file(&auth_path);
        let _ = std::fs::remove_file(&routes_path);
    }

    /// A configured route whose endpoint actually answers health is `Ok` —
    /// proving the probe path works end to end and is distinguishable from
    /// both other states.
    #[tokio::test]
    async fn configured_and_reachable_route_reports_ok() {
        let _guard = env_lock().lock().unwrap();
        let mut title_provider = local_provider("Title", "title-model");
        title_provider.base_url = spawn_ok_server().await;
        let fixture = manager_with(vec![("title", title_provider)]).await;
        let manager = &fixture.manager;
        manager
            .update_routes(routes_request(None, Some("title"), None))
            .await
            .unwrap();

        let report = workload_health_report(
            manager.has_title_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.title_provider_handle(),
        )
        .await;

        assert_eq!(report.status, WorkloadStatus::Ok);
        assert_eq!(report.provider_id.as_deref(), Some("title"));
        assert!(report.error.is_none());

        cleanup(&fixture);
    }

    /// The `web_filter` workload resolves like title: a dedicated route wins,
    /// and a reachable endpoint reports `Ok` — the Zone A filter pass can rely
    /// on this handle.
    #[tokio::test]
    async fn web_filter_route_reports_ok_when_configured_and_reachable() {
        let _guard = env_lock().lock().unwrap();
        let mut filter_provider = local_provider("Filter", "filter-model");
        filter_provider.base_url = spawn_ok_server().await;
        let fixture = manager_with(vec![("filter", filter_provider)]).await;
        let manager = &fixture.manager;
        manager
            .update_routes(UpdateBackendRoutesRequest {
                web_filter_provider_id: Some("filter".to_string()),
                web_filter_model: Some("tiny-filter".to_string()),
                ..UpdateBackendRoutesRequest::default()
            })
            .await
            .unwrap();

        let handle = manager.web_filter_provider_handle().await.unwrap();
        assert_eq!(handle.id, "filter");
        assert_eq!(handle.config.model_name.as_deref(), Some("tiny-filter"));

        let report = workload_health_report(
            manager.has_web_filter_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.web_filter_provider_handle(),
        )
        .await;

        assert_eq!(report.status, WorkloadStatus::Ok);
        assert_eq!(report.provider_id.as_deref(), Some("filter"));
        assert!(report.error.is_none());

        cleanup(&fixture);
    }

    /// The `decision` row (P4's auto-mode reviewer route) resolves like every
    /// other dedicated route: configured + reachable reads `Ok`, and the
    /// request carries the decision row of the routing view. The reviewer
    /// injection and `/api/decision` both lean on this handle.
    #[tokio::test]
    async fn decision_route_reports_ok_when_configured_and_reachable() {
        let _guard = env_lock().lock().unwrap();
        let mut decision_provider = local_provider("D1", "d1-2B");
        decision_provider.base_url = spawn_ok_server().await;
        let fixture = manager_with(vec![("decision", decision_provider)]).await;
        let manager = &fixture.manager;
        manager
            .update_routes(UpdateBackendRoutesRequest {
                decision_provider_id: Some("decision".to_string()),
                decision_model: Some("d1-2B".to_string()),
                decision_threshold: Some(0.5),
                ..UpdateBackendRoutesRequest::default()
            })
            .await
            .unwrap();

        let handle = manager.decision_provider_handle().await.unwrap();
        assert_eq!(handle.id, "decision");

        let report = workload_health_report(
            manager.has_decision_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.decision_provider_handle(),
        )
        .await;

        assert_eq!(report.status, WorkloadStatus::Ok);
        assert_eq!(report.provider_id.as_deref(), Some("decision"));
        assert!(report.error.is_none());

        cleanup(&fixture);
    }

    /// An endpoint that accepts connections but never answers must not hang
    /// the diagnostic — the probe timeout turns it into a `Failing` result.
    #[tokio::test]
    async fn a_wedged_endpoint_does_not_hang_the_report() {
        let _guard = env_lock().lock().unwrap();
        let mut ocr_provider = local_provider("Ocr", "ocr-model");
        ocr_provider.base_url = spawn_hanging_server().await;
        let fixture = manager_with(vec![("ocr", ocr_provider)]).await;
        let manager = &fixture.manager;
        manager
            .update_routes(routes_request(Some("ocr"), None, None))
            .await
            .unwrap();

        let report = workload_health_report(
            manager.has_ocr_provider().await,
            Duration::from_millis(300),
            || manager.ocr_provider_handle(),
        )
        .await;

        assert_eq!(report.status, WorkloadStatus::Failing);
        assert!(
            report
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("timed out"),
            "the wedge must surface as a timeout: {:?}",
            report.error
        );

        cleanup(&fixture);
    }

    /// Embeddings is where the conflation was worst: an unconfigured embedder
    /// returned the same `None` as a broken one (both made RAG silently degrade
    /// to the manifest). Configured-but-dead must read `Failing`, and the
    /// unconfigured mirror must read `NotConfigured` — two different values.
    #[tokio::test]
    async fn embeddings_configured_but_broken_is_failing_while_absent_is_not_configured() {
        let _guard = env_lock().lock().unwrap();
        let fixture = manager_with(vec![]).await;
        let manager = &fixture.manager;

        let absent = workload_health_report(
            manager.has_embeddings_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.embeddings_provider_handle(),
        )
        .await;
        assert_eq!(absent.status, WorkloadStatus::NotConfigured);
        cleanup(&fixture);

        // Fresh manager whose routes store names a dedicated — but dead —
        // embeddings provider. The routes file must exist BEFORE construction:
        // the embeddings route is loaded only from the writable store.
        let providers_path = unique_temp_path("providers.json");
        let auth_path = unique_temp_path("auth.json");
        let routes_path = unique_temp_path("routes.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);
        blazer_common::routes_store::save_at(
            &routes_path,
            &blazer_common::routes_store::RoutesStoreFile {
                embeddings_provider_id: Some("embed".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let mut config = Config::default();
        config.backend.active_provider = Some("alpha".into());
        config
            .providers
            .insert("alpha".into(), local_provider("Alpha", "alpha-model"));
        let mut embed = local_provider("Embed", "embed-model");
        embed.base_url = dead_http_url().await;
        config.providers.insert("embed".into(), embed);
        let manager = BackendManager::new(&config).unwrap();

        let broken = workload_health_report(
            manager.has_embeddings_provider().await,
            WORKLOAD_PROBE_TIMEOUT,
            || manager.embeddings_provider_handle(),
        )
        .await;
        assert_eq!(broken.status, WorkloadStatus::Failing);
        assert_ne!(
            broken.status,
            WorkloadStatus::NotConfigured,
            "a configured-but-dead embedder must never read as not-configured"
        );
        assert!(broken.error.is_some());

        let _ = std::fs::remove_file(&providers_path);
        let _ = std::fs::remove_file(&auth_path);
        let _ = std::fs::remove_file(&routes_path);
    }

    /// Decision of 11-12, question 22.1: the old `coder` field is read from the
    /// runner's row, so it cannot say «yes» while that row says «caída». A
    /// runner that is configured and does not answer is not a lane anybody can
    /// use, and a web chat that believes otherwise offers a form that can only
    /// fail.
    ///
    /// It takes over from `the_coder_lane_follows_the_runner_and_is_not_a_constant`
    /// (batch 125, item 6), which had already taken `coder` from a hard-coded
    /// `true` to `BLAZER_RUNNER_URL`. That was the same requirement measured by
    /// the wrong thing —an address that is set is not a runner that answers—,
    /// so the three states it could not tell apart are here: no address, an
    /// address that answers nothing, and one that answers.
    #[tokio::test]
    async fn the_old_coder_field_follows_the_runner_row() {
        use serde_json::json;

        let _guard = env_lock().lock().unwrap();
        let worktrees = unique_temp_path("capabilities-coder");
        std::fs::create_dir_all(&worktrees).unwrap();
        let providers_path = unique_temp_path("providers-capabilities-coder.json");
        let auth_path = unique_temp_path("auth-capabilities-coder.json");
        let routes_path = unique_temp_path("routes-capabilities-coder.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);
        let _runner_env = EnvOverride::value("BLAZER_RUNNER_URL", None);
        let state = crate::project_root_tests::test_state_with_worktrees_dir(&worktrees);

        // No address: nothing to use, and nobody has been asked yet.
        let body = capabilities_body(&state).await;
        assert_eq!(body["coder"], json!(false), "{body}");

        // An address that does not answer is a runner that is down. The row
        // says so, and the old field says the same.
        let _dead = EnvOverride::value("BLAZER_RUNNER_URL", Some("http://127.0.0.1:1"));
        state
            .pieces
            .refresh(&reqwest::Client::new(), tokio::time::Instant::now())
            .await;
        let body = capabilities_body(&state).await;
        let row = body["pieces"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == "runner"))
            .cloned()
            .unwrap_or_else(|| panic!("no runner row: {body}"));
        assert_eq!(row["state"], json!("broken"), "{body}");
        assert_eq!(
            body["coder"],
            json!(false),
            "the piece says caída and the old field says there is a coder lane: {body}"
        );

        // And a runner that answers is a lane in both places.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await;
                let body = r#"{"ok":true,"version":"9.9.9","api":1}"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let _alive = EnvOverride::value("BLAZER_RUNNER_URL", Some(address.as_str()));
        state
            .pieces
            .refresh(&reqwest::Client::new(), tokio::time::Instant::now())
            .await;
        let body = capabilities_body(&state).await;
        let row = body["pieces"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == "runner"))
            .cloned()
            .unwrap();
        assert_eq!(row["state"], json!("on"), "{body}");
        assert_eq!(body["coder"], json!(true), "{body}");

        drop(_alive);
        drop(_dead);
        let _ = std::fs::remove_dir_all(&worktrees);
        let _ = std::fs::remove_file(&providers_path);
        let _ = std::fs::remove_file(&auth_path);
        let _ = std::fs::remove_file(&routes_path);
    }

    /// Step 1 of the "server by pieces" design (07-12): the catalog's pieces
    /// reach `/api/capabilities` with the state the probe left them in — and
    /// they arrive as a row of their own, not folded into `coder` or `ocr`.
    #[tokio::test]
    async fn the_pieces_reach_capabilities_with_their_state() {
        let _guard = env_lock().lock().unwrap();
        let worktrees = unique_temp_path("capabilities-pieces");
        std::fs::create_dir_all(&worktrees).unwrap();
        let providers_path = unique_temp_path("providers-capabilities-pieces.json");
        let auth_path = unique_temp_path("auth-capabilities-pieces.json");
        let routes_path = unique_temp_path("routes-capabilities-pieces.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);
        let _runner_env = EnvOverride::value("BLAZER_RUNNER_URL", None);
        let state = crate::project_root_tests::test_state_with_worktrees_dir(&worktrees);

        // Before anything is asked, every piece is still listed: a row that
        // appears and disappears would be worse than one that says "not yet".
        let body = capabilities_body(&state).await;
        let rows = body["pieces"].as_array().unwrap_or_else(|| panic!("{body}"));
        assert_eq!(rows.len(), crate::pieces::PIECES.len(), "{body}");
        let runner = rows
            .iter()
            .find(|row| row["id"] == "runner")
            .unwrap_or_else(|| panic!("no runner row: {body}"));
        assert_eq!(runner["state"], serde_json::json!("off"), "{body}");
        assert_eq!(
            runner["urlEnv"],
            serde_json::json!("BLAZER_RUNNER_URL"),
            "{body}"
        );
        assert!(
            runner["reason"].as_str().unwrap_or_default().contains("BLAZER_RUNNER_URL"),
            "the off row says which line to write: {body}"
        );

        // A piece that answers on its address is on, and its own version
        // travels with it.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await;
                let body = r#"{"ok":true,"version":"9.9.9","api":1}"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let _runner_url = EnvOverride::value("BLAZER_RUNNER_URL", Some(address.as_str()));
        let client = reqwest::Client::new();
        state
            .pieces
            .refresh(&client, tokio::time::Instant::now())
            .await;

        let body = capabilities_body(&state).await;
        let runner = body["pieces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "runner")
            .cloned()
            .unwrap();
        assert_eq!(runner["state"], serde_json::json!("on"), "{body}");
        assert_eq!(runner["version"], serde_json::json!("9.9.9"), "{body}");
        assert_eq!(runner["name"]["es"], serde_json::json!("Ejecutor en jaula"));
        assert_eq!(runner["capabilities"], serde_json::json!(["coder", "exec"]));
        assert!(runner["reason"].is_null(), "{body}");

        drop(_runner_url);
        let _ = std::fs::remove_dir_all(&worktrees);
        let _ = std::fs::remove_file(&providers_path);
        let _ = std::fs::remove_file(&auth_path);
        let _ = std::fs::remove_file(&routes_path);
    }

    async fn capabilities_body(state: &crate::AppState) -> serde_json::Value {
        use axum::response::IntoResponse;
        let response = capabilities_handler(axum::extract::State(std::sync::Arc::new(
            state.clone(),
        )))
        .await
        .into_response();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// The backend view carried by `/api/capabilities` names the decision row
    /// (the P4 auto-mode reviewer's route) with the same keys as title's, and
    /// both this view and the capabilities flag say whether a reviewer is
    /// actually wired in. Unconfigured: absent row, no reviewer.
    #[tokio::test]
    async fn the_backend_view_carries_the_decision_row_and_the_reviewer() {
        let _guard = env_lock().lock().unwrap();
        let worktrees = unique_temp_path("capabilities-decision");
        std::fs::create_dir_all(&worktrees).unwrap();
        let providers_path = unique_temp_path("providers-capabilities-decision.json");
        let auth_path = unique_temp_path("auth-capabilities-decision.json");
        let routes_path = unique_temp_path("routes-capabilities-decision.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let state = crate::project_root_tests::test_state_with_worktrees_dir(&worktrees);
        let body = capabilities_body(&state).await;
        assert!(body["decisionProviderId"].is_null(), "{body}");
        assert!(body["decisionProviderLabel"].is_null(), "{body}");
        assert!(body["decisionModel"].is_null(), "{body}");
        assert!(body["decisionError"].is_null(), "{body}");
        assert_eq!(body["decisionConfigured"], serde_json::json!(false), "{body}");
        assert_eq!(body["decisionReviewer"], serde_json::json!(false), "{body}");

        state
            .backend
            .update_routes(UpdateBackendRoutesRequest {
                decision_provider_id: Some("default".into()),
                decision_model: Some("d1-2B".into()),
                ..UpdateBackendRoutesRequest::default()
            })
            .await
            .unwrap();
        let body = capabilities_body(&state).await;
        assert_eq!(
            body["decisionProviderId"],
            serde_json::json!("default"),
            "{body}"
        );
        assert!(body["decisionProviderLabel"].is_string(), "{body}");
        assert_eq!(body["decisionModel"], serde_json::json!("d1-2B"), "{body}");
        assert!(body["decisionError"].is_null(), "{body}");
        assert_eq!(body["decisionConfigured"], serde_json::json!(true), "{body}");
        assert_eq!(body["decisionReviewer"], serde_json::json!(true), "{body}");

        let _ = std::fs::remove_file(&providers_path);
        let _ = std::fs::remove_file(&auth_path);
        let _ = std::fs::remove_file(&routes_path);
        let _ = std::fs::remove_dir_all(&worktrees);
    }
}

#[cfg(test)]
mod complete_pair_tests {
    //! «Completar» is the door a terminal uses for loose work. It used to fall
    //! back to the active provider when a request named neither a provider nor a
    //! model, which is the one rule the chat's door removed: no turn is answered
    //! by a model nobody asked for.

    use super::*;

    fn state(worktrees: &std::path::Path) -> Arc<AppState> {
        Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            worktrees,
        ))
    }

    fn request(provider: Option<&str>, model: Option<&str>) -> BackendCompleteRequest {
        BackendCompleteRequest {
            system: "eres un asistente".into(),
            prompt: "resume esto".into(),
            max_tokens: None,
            temperature: None,
            model: model.map(str::to_string),
            provider_id: provider.map(str::to_string),
            blazer_session_id: None,
            blazer_call_kind: None,
        }
    }

    async fn answer(
        state: Arc<AppState>,
        request: BackendCompleteRequest,
    ) -> (StatusCode, serde_json::Value) {
        let response = backend_complete_handler(State(state), Json(request))
            .await
            .into_response();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// No pair named: the same refusal the chat gives, before any provider is
    /// touched (no network in this test, and it would have gone out).
    #[tokio::test]
    async fn without_a_pair_it_says_what_is_missing() {
        let worktrees = tempfile::tempdir().unwrap();
        let (status, body) = answer(state(worktrees.path()), request(None, None)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["code"], "no_pair");
        let sentence = body["error"].as_str().unwrap_or_default();
        assert!(
            sentence.contains("relay"),
            "the refusal has to say it is not the server's place to choose: {sentence}"
        );
        assert!(sentence.contains("proveedor"), "in Spanish too: {sentence}");
    }

    /// Blank strings are the same as absent: a title call that sent `""` used to
    /// read as a named pair.
    #[tokio::test]
    async fn blank_names_are_not_a_pair() {
        let worktrees = tempfile::tempdir().unwrap();
        let (status, body) = answer(state(worktrees.path()), request(Some("  "), Some(""))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["code"], "no_pair");
    }

    /// A pair that names something the server does not have is the caller's
    /// mistake, and it is answered as such — never by the active provider.
    #[tokio::test]
    async fn a_pair_that_does_not_resolve_is_refused() {
        let worktrees = tempfile::tempdir().unwrap();
        let (status, body) = answer(
            state(worktrees.path()),
            request(Some("no-existe"), Some("tampoco")),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["code"], "pair_not_found");
    }
}
