use std::path::PathBuf;
use std::sync::Arc;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use tokio_util::sync::CancellationToken;

use crate::AppState;

use super::util::infill_url_from_base;
use super::{
    ChatInput, FimInfillRequest, ImageAttachment, LlmChatMessage, OcrPageOut, OcrRequest,
    OcrResponse, RemoteToolExecuteRequest, RemoteToolExecuteResponse, StreamEvent, ToolType,
};
use blazer_common::ClientSurface;

pub(crate) fn glmocr_base_url() -> String {
    std::env::var("BLAZER_OCR_FULL_URL").unwrap_or_else(|_| "http://glmocr:5002".to_string())
}

pub(crate) fn ocr_tmp_dir() -> String {
    std::env::var("BLAZER_OCR_TMP_DIR").unwrap_or_else(|_| "/ocr-tmp".to_string())
}

pub(crate) fn ocr_glmocr_url_prefix() -> String {
    std::env::var("BLAZER_OCR_GLMOCR_URL_PREFIX")
        .unwrap_or_else(|_| "file:///models/blazer-ocr-tmp".to_string())
}

pub(crate) fn glmocr_timeout() -> std::time::Duration {
    let seconds = std::env::var("BLAZER_OCR_FULL_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1800);
    std::time::Duration::from_secs(seconds)
}

pub(crate) fn is_pdf_data_url(s: &str) -> bool {
    s.trim_start().starts_with("data:application/pdf")
}

pub(crate) fn decode_data_url(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let comma = s.find(',')?;
    base64::engine::general_purpose::STANDARD
        .decode(s[comma + 1..].trim())
        .ok()
}

#[derive(serde::Deserialize)]
pub(crate) struct GlmOcrResponse {
    #[serde(default)]
    pub(crate) markdown_result: String,
    #[serde(default)]
    pub(crate) model: Option<String>,
}

pub(crate) async fn glmocr_parse(image_urls: Vec<String>) -> Result<GlmOcrResponse, String> {
    let client = reqwest::Client::builder()
        .timeout(glmocr_timeout())
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(format!("{}/glmocr/parse", glmocr_base_url()))
        .json(&serde_json::json!({ "images": image_urls }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<GlmOcrResponse>()
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn stage_pdf_for_glmocr(bytes: &[u8]) -> Result<(PathBuf, String), String> {
    if !bytes.starts_with(b"%PDF-") {
        return Err("invalid PDF payload".to_string());
    }

    let dir = PathBuf::from(ocr_tmp_dir());
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("cannot create OCR staging directory {}: {e}", dir.display()))?;

    let file_name = format!("{}.pdf", uuid::Uuid::new_v4());
    let path = dir.join(&file_name);
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|e| format!("cannot stage PDF for glmocr: {e}"))?;

    let url = format!(
        "{}/{}",
        ocr_glmocr_url_prefix().trim_end_matches('/'),
        file_name
    );
    Ok((path, url))
}

pub(crate) fn ocr_image_mime(data_url: &str) -> String {
    if data_url.starts_with("data:image/jpeg") || data_url.starts_with("data:image/jpg") {
        "image/jpeg".to_string()
    } else if data_url.starts_with("data:image/webp") {
        "image/webp".to_string()
    } else if data_url.starts_with("data:image/gif") {
        "image/gif".to_string()
    } else {
        "image/png".to_string()
    }
}

pub(crate) async fn ocr_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<OcrRequest>,
) -> impl IntoResponse {
    let mut images = request.images;
    if let Some(img) = request.image {
        images.push(img);
    }
    if images.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "no images provided" })),
        );
    }

    if images.iter().any(|s| is_pdf_data_url(s)) {
        let mut glm_inputs = Vec::with_capacity(images.len());
        let mut staged_paths = Vec::new();
        for inp in &images {
            if is_pdf_data_url(inp) {
                let Some(bytes) = decode_data_url(inp) else {
                    for path in &staged_paths {
                        let _ = tokio::fs::remove_file(path).await;
                    }
                    return (
                        StatusCode::BAD_REQUEST,
                        axum::Json(serde_json::json!({ "error": "invalid PDF data URL" })),
                    );
                };
                match stage_pdf_for_glmocr(&bytes).await {
                    Ok((path, url)) => {
                        staged_paths.push(path);
                        glm_inputs.push(url);
                    }
                    Err(e) => {
                        for path in &staged_paths {
                            let _ = tokio::fs::remove_file(path).await;
                        }
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            axum::Json(serde_json::json!({ "error": e })),
                        );
                    }
                }
            } else {
                glm_inputs.push(inp.clone());
            }
        }
        let result = glmocr_parse(glm_inputs).await;
        for path in &staged_paths {
            let _ = tokio::fs::remove_file(path).await;
        }
        return match result {
            Ok(r) => {
                let text = r.markdown_result.trim().to_string();
                if text.is_empty() {
                    return (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(serde_json::json!({
                            "error": "glmocr returned an empty result"
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    axum::Json(serde_json::json!(OcrResponse {
                        pages: vec![OcrPageOut { text: text.clone() }],
                        text,
                        provider_id: "glmocr".to_string(),
                        model: r.model,
                    })),
                )
            }

            Err(e) => (
                StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": format!("glmocr failed: {e}") })),
            ),
        };
    }

    let handle = match state.backend.ocr_provider_handle().await {
        Ok(handle) => handle,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": format!("ocr backend unavailable: {e}") })),
            );
        }
    };

    let provider = handle.client;
    let provider_id = handle.id.clone();
    let model = handle.config.model_name.clone();
    let temperature = request.temperature.unwrap_or(0.1);
    let user_prompt = request
        .prompt
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| OCR_USER_PROMPT.to_string());

    let mut pages = Vec::with_capacity(images.len());
    for data_url in &images {
        let input = ChatInput {
            system: String::new(),
            messages: vec![LlmChatMessage::with_images(
                "user",
                user_prompt.clone(),
                vec![ImageAttachment {
                    path: data_url.clone(),
                    mime_type: ocr_image_mime(data_url),
                }],
            )],
            temperature: Some(temperature),
            ..Default::default()
        };

        let mut rx = provider.stream_completion(input, CancellationToken::new());
        let mut text = String::new();
        loop {
            match rx.recv().await {
                Some(StreamEvent::Token { content }) => text.push_str(&content),
                Some(StreamEvent::Done { .. }) | None => break,
                Some(StreamEvent::Error { message }) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(
                            serde_json::json!({ "error": format!("ocr failed: {message}") }),
                        ),
                    );
                }
                // Text protocol here — OCR never requests native tool calls.
                Some(StreamEvent::ToolCalls(_)) | Some(StreamEvent::ToolCallDelta { .. }) => {}
                // One-shot helper: no next turn to replay reasoning into, and
                // OCR has no bar to update. The cache split rides the main
                // turn's bill.
                Some(StreamEvent::Reasoning(_))
                | Some(StreamEvent::Usage(_))
                | Some(StreamEvent::CacheUsage { .. })
                | Some(StreamEvent::CacheDiagnostics(_)) => {}
            }
        }
        pages.push(OcrPageOut {
            text: text.trim().to_string(),
        });
    }

    let combined = pages
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");

    (
        StatusCode::OK,
        axum::Json(serde_json::json!(OcrResponse {
            text: combined,
            pages,
            provider_id,
            model,
        })),
    )
}

pub(crate) async fn handle_put_attachment_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runner_base_url = args
        .get("runner_base_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runner_workspace_id = args
        .get("runner_workspace_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if session_id.is_empty() || attachment_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(
                    "workspace_put_attachment needs session_id and attachment_id".to_string(),
                ),
                sign_in_required: None,
            }),
        );
    }

    let ws = crate::runner::RunnerWorkspace {
        base_url: runner_base_url.to_string(),
        workspace_id: runner_workspace_id.to_string(),
    };

    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    match crate::files::load_session_file(
        &worktrees_dir,
        session_id,
        crate::runner::project_scope_for_session(&state.config, session_id).as_deref(),
        attachment_id,
    )
    .await
    {
        Ok(record) => {
            match crate::runner::put_attachment(
                &ws,
                std::path::Path::new(&record.absolute_path),
                &record.original_name,
            )
            .await
            {
                Ok(name) => (
                    StatusCode::OK,
                    axum::Json(RemoteToolExecuteResponse {
                        success: true,
                        output: format!("Copied '{name}' into the workspace at attachments/{name}"),
                        error: None,
                        sign_in_required: None,
                    }),
                ),
                Err(e) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(RemoteToolExecuteResponse {
                        success: false,
                        output: String::new(),
                        error: Some(format!("put_attachment failed: {e}")),
                        sign_in_required: None,
                    }),
                ),
            }
        }
        Err(e) => (
            StatusCode::NOT_FOUND,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!("attachment not found: {e}")),
                sign_in_required: None,
            }),
        ),
    }
}

pub(crate) async fn handle_ocr_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if session_id.is_empty() || attachment_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some("ocr needs session_id and attachment_id".to_string()),
                sign_in_required: None,
            }),
        );
    }
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let record = match crate::files::load_session_file(
        &worktrees_dir,
        session_id,
        crate::runner::project_scope_for_session(&state.config, session_id).as_deref(),
        attachment_id,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(RemoteToolExecuteResponse {
                    success: false,
                    output: String::new(),
                    error: Some(format!("attachment not found: {e}")),
                    sign_in_required: None,
                }),
            )
        }
    };
    let bytes = match std::fs::read(&record.absolute_path) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(RemoteToolExecuteResponse {
                    success: false,
                    output: String::new(),
                    error: Some(format!("cannot read attachment: {e}")),
                    sign_in_required: None,
                }),
            )
        }
    };
    let (staged, url) = match crate::stage_pdf_for_glmocr(&bytes).await {
        Ok(pair) => pair,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                axum::Json(RemoteToolExecuteResponse {
                    success: false,
                    output: String::new(),
                    error: Some(format!("could not stage for OCR: {e}")),
                    sign_in_required: None,
                }),
            )
        }
    };
    let result = crate::glmocr_parse(vec![url]).await;
    let _ = tokio::fs::remove_file(&staged).await;
    match result {
        Ok(ocr) if !ocr.markdown_result.trim().is_empty() => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output: ocr.markdown_result.trim().to_string(),
                error: None,
                sign_in_required: None,
            }),
        ),
        Ok(_) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some("OCR returned an empty result".to_string()),
                sign_in_required: None,
            }),
        ),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!("OCR failed: {e}")),
                sign_in_required: None,
            }),
        ),
    }
}

/// Read a page window of a session attachment as Markdown.
///
/// The conversion itself lives in `files::read_attachment_pages`, next to the
/// chunk cache and the file store. This validates the request and maps a
/// failure to something the model can read and act on.
pub(crate) async fn handle_read_attachment_pages_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let start = args.get("start").and_then(|v| v.as_u64()).unwrap_or(0);
    let end = args.get("end").and_then(|v| v.as_u64()).unwrap_or(0);
    if session_id.is_empty() || attachment_id.is_empty() || start == 0 || end < start {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(
                    "read_attachment_pages needs session_id, attachment_id and 1-based pages with start <= end"
                        .to_string(),
                ),
                sign_in_required: None,
            }),
        );
    }
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let pages = start as u32;
    let last = end.min(u32::MAX as u64) as u32;
    match crate::files::read_attachment_pages(
        &worktrees_dir,
        session_id,
        crate::runner::project_scope_for_session(&state.config, session_id).as_deref(),
        attachment_id,
        pages,
        last,
        &state.config.pdf,
    )
    .await
    {
        Ok(text) => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output: text,
                error: None,
                sign_in_required: None,
            }),
        ),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!("cannot read those pages: {error}")),
                sign_in_required: None,
            }),
        ),
    }
}

/// Sanitise an attachment's original file name into a shell- and
/// filesystem-safe basename (keep `[A-Za-z0-9._-]`, collapse everything else to
/// `_`). We pass this exact name to the runner's put-file endpoint AND reuse it
/// verbatim in the `pdftoppm` command, so the two always agree — and no user
/// input reaches the jailed shell unescaped.
fn safe_pdf_name(original: &str, fallback_id: &str) -> String {
    let base = std::path::Path::new(original)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    let name = if cleaned.is_empty() {
        let id: String = fallback_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .collect();
        format!(
            "render-src-{}.pdf",
            if id.is_empty() { "attachment" } else { &id }
        )
    } else {
        cleaned
    };
    if name.to_ascii_lowercase().ends_with(".pdf") {
        name
    } else {
        format!("{name}.pdf")
    }
}

/// Build the shell line that rasterises `pages` of `pdf_path` to `prefix-NN.png`.
///
/// Every path here is relative to the **workspace root**, which is why the caller
/// must run it with `cwd = "."`: the runner defaults an absent cwd to `scratch/`,
/// where `attachments/` does not exist.
///
/// Split out from the handler so the shape of the command is testable without a
/// runner — it is the part that silently produced no images when wrong.
fn build_render_command(pdf_path: &str, prefix: &str, pages: &[u32]) -> String {
    let mut cmds: Vec<String> = vec!["mkdir -p scratch".to_string()];
    for (first, last) in blazer_common::tools::contiguous_page_ranges(pages) {
        cmds.push(format!(
            "pdftoppm -png -r 150 -f {first} -l {last} '{pdf_path}' '{prefix}'"
        ));
    }
    // The glob must stay OUTSIDE quotes; the id is dash-free/ascii so it is safe.
    cmds.push(format!("ls -1 {prefix}-*.png"));
    cmds.join(" && ")
}

/// Render a page range of a PDF attachment to PNGs, IN THE RUNNER. poppler
/// (`pdftoppm`) lives in the runner image, never on the server, so this: (1)
/// pulls the session PDF into the runner workspace's `attachments/`, (2) runs
/// `pdftoppm -png -r 150 -f <first> -l <last>` per contiguous page run inside the
/// jail, and (3) enumerates the produced PNGs. Returns their workspace-relative
/// paths so the model can view them with `image_analysis` (Tier B) — or, for a
/// natively vision-capable chat model, next-turn (Tier A).
pub(crate) async fn handle_render_pdf_pages_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    fn fail(
        status: StatusCode,
        msg: impl Into<String>,
    ) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
        (
            status,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(msg.into()),
                sign_in_required: None,
            }),
        )
    }

    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pages_spec = args.get("pages").and_then(|v| v.as_str()).unwrap_or("");
    let runner_base_url = args
        .get("runner_base_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runner_workspace_id = args
        .get("runner_workspace_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if session_id.is_empty() || attachment_id.is_empty() || pages_spec.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            "render_pdf_pages needs session_id, attachment_id and pages",
        );
    }
    if runner_base_url.is_empty() || runner_workspace_id.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            "render_pdf_pages needs a runner-backed workspace (runner_base_url + runner_workspace_id)",
        );
    }

    let pages = match blazer_common::tools::parse_page_spec(
        pages_spec,
        blazer_common::tools::MAX_RENDER_PDF_PAGES,
    ) {
        Ok(p) => p,
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("invalid pages: {e}")),
    };

    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let record = match crate::files::load_session_file(
        &worktrees_dir,
        session_id,
        crate::runner::project_scope_for_session(&state.config, session_id).as_deref(),
        attachment_id,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => return fail(StatusCode::NOT_FOUND, format!("attachment not found: {e}")),
    };

    let looks_pdf = record.original_name.to_ascii_lowercase().ends_with(".pdf")
        || record.mime_type.to_ascii_lowercase().contains("pdf")
        || record.kind.eq_ignore_ascii_case("pdf");
    if !looks_pdf {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "attachment '{}' is not a PDF (render_pdf_pages only renders PDFs)",
                record.original_name
            ),
        );
    }

    let safe_name = safe_pdf_name(&record.original_name, &record.id);
    let ws = crate::runner::RunnerWorkspace {
        base_url: runner_base_url.to_string(),
        workspace_id: runner_workspace_id.to_string(),
    };

    // 1) Push the PDF into the runner workspace (lands at attachments/<safe_name>).
    if let Err(e) =
        crate::runner::put_attachment(&ws, std::path::Path::new(&record.absolute_path), &safe_name)
            .await
    {
        return fail(
            StatusCode::BAD_GATEWAY,
            format!("could not stage the PDF in the workspace: {e}"),
        );
    }

    // 2) Render each contiguous page run with pdftoppm, then list the PNGs.
    //    A unique dash-free id isolates this call's output from any prior render,
    //    and lets us recover each page number from the file's suffix.
    let prefix_id = uuid::Uuid::new_v4().simple().to_string();
    let prefix = format!("scratch/render-{prefix_id}");
    let pdf_path = format!("attachments/{safe_name}");
    let command = build_render_command(&pdf_path, &prefix, &pages);

    let stdout = match crate::runner::exec_in_workspace(
        runner_base_url,
        runner_workspace_id,
        // The exec profile, not the workspace profile id: `docs` is the template,
        // `docs_lab` is what the jail is told it is running as.
        "docs_lab",
        &command,
        // Workspace ROOT, not the runner's `scratch/` default — every path in
        // the command above is root-relative, so without this `pdftoppm` looks
        // for `scratch/attachments/...` and the whole tool fails with a 502.
        Some("."),
    )
    .await
    {
        Ok(out) => out,
        Err(e) => {
            return fail(
                StatusCode::BAD_GATEWAY,
                format!("rendering failed in the runner: {e}"),
            )
        }
    };

    // 3) Parse the produced paths (each `.../render-<id>-NN.png`), recovering the
    //    page number from the trailing suffix for a clearer result.
    let mut produced: Vec<(u32, String)> = Vec::new();
    for line in stdout.lines() {
        let path = line.trim();
        if path.is_empty() || !path.ends_with(".png") {
            continue;
        }
        let page = path
            .strip_suffix(".png")
            .and_then(|stem| stem.rsplit('-').next())
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(0);
        produced.push((page, path.to_string()));
    }
    produced.sort_by_key(|(page, _)| *page);

    if produced.is_empty() {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "pdftoppm produced no images (are the requested pages within the PDF?)",
        );
    }

    let output = render_pdf_pages_output(&record.original_name, &produced);

    (
        StatusCode::OK,
        axum::Json(RemoteToolExecuteResponse {
            success: true,
            output,
            error: None,
            sign_in_required: None,
        }),
    )
}

/// Refuse a runner workspace that no longer belongs to this session's project.
///
/// Returns `None` when the request carries no runner binding (nothing to check)
/// or when the binding is still legitimate. Returns the ready-made refusal
/// otherwise.
///
/// Fail-closed on purpose: if the runner cannot be reached to confirm ownership,
/// the tool does not run. An unverifiable binding is exactly the case this exists
/// for, and letting it through would defeat the check.
async fn deny_stale_runner_workspace(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> Option<(StatusCode, axum::Json<RemoteToolExecuteResponse>)> {
    let args = request.args.as_object()?;
    let str_arg = |key: &str| args.get(key).and_then(|v| v.as_str()).unwrap_or("").trim();

    let workspace_id = str_arg("runner_workspace_id");
    let base_url = str_arg("runner_base_url");
    let session_id = str_arg("session_id");
    if workspace_id.is_empty() || base_url.is_empty() || session_id.is_empty() {
        return None;
    }

    let scope = crate::runner::project_scope_for_session(&state.config, session_id);
    let refuse = |reason: String| {
        Some((
            StatusCode::FORBIDDEN,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(reason),
                sign_in_required: None,
            }),
        ))
    };

    let workspaces = match crate::runner::list_runner_workspaces(base_url).await {
        Ok((workspaces, _)) => workspaces,
        Err(e) => {
            return refuse(format!(
                "could not confirm this workspace still belongs to the session's project: {e}"
            ))
        }
    };

    let meta = workspaces
        .iter()
        .find(|ws| ws.get("id").and_then(|id| id.as_str()) == Some(workspace_id));
    let allowed = meta
        .map(|ws| crate::runner::workspace_usable_by_scope(ws, scope.as_deref()))
        .unwrap_or(false);

    crate::runner::record_workspace_access(
        &std::path::PathBuf::from(&state.config.storage.worktrees_dir),
        session_id,
        scope.as_deref(),
        workspace_id,
        &format!("use:{}", request.tool_name),
        allowed,
    );

    if allowed {
        return None;
    }
    refuse(format!(
        "workspace '{workspace_id}' does not belong to this session's project any more — \
         the session was moved. Start a new turn so the agent picks up its current workspace."
    ))
}

/// Build the tool result text for `render_pdf_pages`. Pure so tests can feed the
/// exact bytes the model receives back into the agent's image extractor.
///
/// Every rendered page must be emitted as a bare `path: <workspace-relative.png>`
/// line with nothing after the path. That is the exact shape
/// `blazer_core::agent::extract_tool_result_images` recognises (prefix at column
/// 0, extension = last dot of the remainder), so a natively vision-capable model
/// receives each page as an image on the next turn. The page number is not
/// repeated in text: it is already encoded in the filename (`render-<id>-NN.png`).
fn render_pdf_pages_output(original_name: &str, produced: &[(u32, String)]) -> String {
    let mut output = String::new();
    output.push_str(&format!(
        "Rendered {} page(s) of '{}' to PNG at 150 DPI in the workspace:\n",
        produced.len(),
        original_name
    ));
    for (_, path) in produced {
        output.push_str(&format!("path: {path}\n"));
    }
    output.push_str(
        "\nTo read the figures/diagrams/scans on these pages, view each PNG with \
         image_analysis(path=<path>, prompt=\"…what you want to know…\"). \
         If this chat model has native vision, the pages are also delivered directly on the next turn.",
    );
    output
}

pub(crate) async fn handle_runner_artifact_tool(
    state: &AppState,
    tool_type: super::ToolType,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    fn fail(
        status: StatusCode,
        msg: impl Into<String>,
    ) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
        (
            status,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(msg.into()),
                sign_in_required: None,
            }),
        )
    }

    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if session_id.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            "artifact runner tool needs session_id",
        );
    }
    let runner_base_url = args
        .get("runner_base_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runner_workspace_id = args
        .get("runner_workspace_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let base = std::path::PathBuf::from(&state.config.storage.worktrees_dir);

    let result: anyhow::Result<String> = match tool_type {
        ToolType::ArtifactPublish => {
            if runner_base_url.is_empty() || runner_workspace_id.is_empty() {
                Err(anyhow::anyhow!(
                    "artifact_publish (runner) needs runner_base_url and runner_workspace_id"
                ))
            } else {
                let source_path = blazer_core::tools::artifact::source_path_arg(args);
                let label = args
                    .get("label")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                match source_path {
                    None => Err(anyhow::anyhow!("Missing 'source_path' argument")),
                    Some(source_path) => {
                        let ws = crate::runner::RunnerWorkspace {
                            base_url: runner_base_url.to_string(),
                            workspace_id: runner_workspace_id.to_string(),
                        };
                        match crate::runner::get_file(&ws, &source_path).await {
                            Ok(bytes) => {
                                match crate::files::publish_artifact_from_bytes(
                                    &base,
                                    session_id,
                                    &source_path,
                                    &bytes,
                                    label.as_deref(),
                                )
                                .await
                                {
                                    Ok(record) => serde_json::to_string_pretty(&record)
                                        .map_err(anyhow::Error::from),
                                    Err(e) => Err(e),
                                }
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
            }
        }
        ToolType::ArtifactList => {
            match crate::files::list_session_artifacts(&base, session_id).await {
                Ok(artifacts) => {
                    let dir = crate::files::artifacts_dir(&base, session_id);
                    serde_json::to_string_pretty(&serde_json::json!({
                        "count": artifacts.len(),
                        "artifactsDir": dir.display().to_string(),
                        "artifacts": artifacts,
                    }))
                    .map_err(anyhow::Error::from)
                }
                Err(e) => Err(e),
            }
        }
        ToolType::ArtifactRead => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            crate::files::read_artifact_text(&base, session_id, path, offset, limit)
                .await
                .map_err(anyhow::Error::from)
        }
        _ => Err(anyhow::anyhow!("unsupported artifact tool")),
    };

    match result {
        Ok(output) => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output,
                error: None,
                sign_in_required: None,
            }),
        ),
        Err(e) => fail(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

pub(crate) async fn handle_workspace_manage_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    fn ok(output: String) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
        (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output,
                error: None,
                sign_in_required: None,
            }),
        )
    }
    fn fail(
        status: StatusCode,
        msg: impl Into<String>,
    ) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
        (
            status,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(msg.into()),
                sign_in_required: None,
            }),
        )
    }

    let args = &request.args;
    let session_id = args
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let base_url = args
        .get("runner_base_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let my_active = args
        .get("runner_workspace_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("list");
    if session_id.is_empty() || base_url.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            "workspace_manage needs session_id and runner_base_url",
        );
    }
    let dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let owner_scope = crate::runner::project_scope_for_session(&state.config, session_id);

    match action {
        "list" => {
            let (workspaces, busy) = match crate::runner::list_runner_workspaces(base_url).await {
                Ok(pair) => pair,
                Err(e) => return fail(StatusCode::BAD_GATEWAY, e.to_string()),
            };
            let (profiles, recipes) = crate::runner::list_runner_templates(base_url).await;
            let users = crate::runner::active_users(&dir);

            let attachable: Vec<serde_json::Value> = workspaces
                .iter()
                .filter(|ws| crate::runner::workspace_visible_to_scope(ws, owner_scope.as_deref()))
                .map(|ws| {
                    let id = ws.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let others: Vec<String> = users
                        .get(id)
                        .map(|sessions| {
                            sessions
                                .iter()
                                .filter(|s| s.as_str() != session_id)
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    let status = if busy.iter().any(|b| b == id) {
                        "executing"
                    } else if !others.is_empty() {
                        "in_use"
                    } else {
                        "idle"
                    };
                    serde_json::json!({
                        "id": id,
                        "name": ws.get("name"),
                        "profile": ws.get("profile"),
                        "status": status,
                        "inUseByOthers": others.len(),
                        "current": id == my_active,
                    })
                })
                .collect();

            let output = serde_json::json!({
                "current": my_active,
                "attachable": attachable,
                "templates": {
                    "profiles": profiles,
                    "recipes": recipes,
                },
                "hint": "attach with action=attach + template=<profile id> (new cooked workspace) or workspace_id=<id> (existing). action=reset returns to the session's basic workspace. A switch takes effect immediately, and its result hands you the new workspace's guide (WORKSPACE.md). Promote the current one with workspace_persist so others can see/attach it.",
            });
            ok(serde_json::to_string_pretty(&output).unwrap_or_else(|_| "{}".into()))
        }
        "attach" => {
            let template = args
                .get("template")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let workspace_id = args
                .get("workspace_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(template) = template {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(session_id);
                match crate::runner::create_workspace_with_profile_in_scope(
                    base_url,
                    name,
                    template,
                    owner_scope.as_deref(),
                )
                .await
                {
                    Ok(new_id) => {
                        crate::runner::attach_session(&dir, session_id, &new_id);
                        crate::runner::record_workspace_access(
                            &dir,
                            session_id,
                            owner_scope.as_deref(),
                            &new_id,
                            "create_attach",
                            true,
                        );
                        let toolchain = crate::runner::toolchain_line_for(base_url, &new_id).await;
                        ok(blazer_common::tools::with_active_workspace_marker(
                            &format!(
                                "Created a '{template}' workspace ({new_id}) and attached the session to it. It is active now: your next tool call already runs in it. Promote it with workspace_persist if you want to keep/share it.{toolchain}"
                            ),
                            &new_id,
                        ))
                    }
                    Err(e) => fail(
                        StatusCode::BAD_GATEWAY,
                        format!("could not create '{template}' workspace: {e}"),
                    ),
                }
            } else if let Some(workspace_id) = workspace_id {
                let (workspaces, _) = match crate::runner::list_runner_workspaces(base_url).await {
                    Ok(pair) => pair,
                    Err(e) => return fail(StatusCode::BAD_GATEWAY, e.to_string()),
                };
                let meta = workspaces
                    .iter()
                    .find(|ws| ws.get("id").and_then(|id| id.as_str()) == Some(workspace_id));
                let allowed = meta
                    .map(|ws| crate::runner::workspace_visible_to_scope(ws, owner_scope.as_deref()))
                    .unwrap_or(false);
                crate::runner::record_workspace_access(
                    &dir,
                    session_id,
                    owner_scope.as_deref(),
                    workspace_id,
                    "attach",
                    allowed,
                );
                if meta.is_none() {
                    return fail(
                        StatusCode::NOT_FOUND,
                        format!("workspace '{workspace_id}' was not found on the runner"),
                    );
                }
                if !allowed {
                    return fail(
                        StatusCode::FORBIDDEN,
                        format!("workspace '{workspace_id}' is not available from this project"),
                    );
                }
                let others: usize = crate::runner::active_users(&dir)
                    .get(workspace_id)
                    .map(|s| s.iter().filter(|x| x.as_str() != session_id).count())
                    .unwrap_or(0);
                crate::runner::attach_session(&dir, session_id, workspace_id);
                let note = if others > 0 {
                    format!("  Heads up: {others} other session(s) are also using this workspace right now.")
                } else {
                    String::new()
                };
                let toolchain = crate::runner::toolchain_line_for(base_url, workspace_id).await;
                ok(blazer_common::tools::with_active_workspace_marker(
                    &format!(
                        "Attached the session to workspace {workspace_id}. It is active now: your next tool call already runs in it.{note}{toolchain}"
                    ),
                    workspace_id,
                ))
            } else {
                fail(
                    StatusCode::BAD_REQUEST,
                    "attach needs either 'template' or 'workspace_id'",
                )
            }
        }
        "reset" => {
            let home = crate::runner::get_binding(&dir, session_id)
                .map(|b| b.home)
                .filter(|h| !h.is_empty());
            match home {
                Some(home) if crate::runner::workspace_is_live(base_url, &home).await => {
                    crate::runner::attach_session(&dir, session_id, &home);
                    let toolchain = crate::runner::toolchain_line_for(base_url, &home).await;
                    ok(blazer_common::tools::with_active_workspace_marker(
                        &format!(
                            "Reset to the session's basic workspace ({home}). It is active now: your next tool call already runs in it.{toolchain}"
                        ),
                        &home,
                    ))
                }
                _ => match crate::runner::create_workspace_with_profile_in_scope(
                    base_url,
                    session_id,
                    "repo_analysis",
                    owner_scope.as_deref(),
                )
                .await
                {
                    Ok(new_id) => {
                        crate::runner::rebind_home(&dir, session_id, &new_id);
                        let toolchain = crate::runner::toolchain_line_for(base_url, &new_id).await;
                        ok(blazer_common::tools::with_active_workspace_marker(
                            &format!("The basic workspace was gone; created a fresh one ({new_id}). It is active now: your next tool call already runs in it.{toolchain}"),
                            &new_id,
                        ))
                    }
                    Err(e) => fail(
                        StatusCode::BAD_GATEWAY,
                        format!("could not recreate the basic workspace: {e}"),
                    ),
                },
            }
        }
        "clone" => {
            let Some(repo_url) = args
                .get("url")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return fail(StatusCode::BAD_REQUEST, "action=clone needs url");
            };
            // The id in the manifest was frozen when the agent was built; a
            // reset or an attach since then moves the session somewhere else.
            // Cloning into the frozen one is how "already cloned" came back
            // for a directory the model could not see: `repo/<name>` was there
            // in the workspace it had left, and empty in the one it was in
            // (03-11). The binding is the live answer — the same one `reset`
            // reads.
            let bound = crate::runner::get_binding(&dir, session_id).map(|binding| binding.active);
            let live = match bound.as_deref().filter(|id| *id != my_active) {
                Some(id) => crate::runner::workspace_is_live(base_url, id).await,
                None => false,
            };
            let workspace =
                crate::runner::workspace_for_call(bound.as_deref(), my_active, live).to_string();
            let moved_to = (workspace != my_active).then(|| workspace.clone());
            if workspace.is_empty() {
                return fail(
                    StatusCode::BAD_REQUEST,
                    "action=clone needs an active runner workspace",
                );
            }
            let branch = args.get("branch").and_then(|v| v.as_str());
            // The token stays on this side: the runner injects it into the one
            // git command and never writes it into the workspace.
            let mut github = state.github.write().await;
            let account = github
                .account_for_repo(repo_url)
                .map(|a| (a.login.clone(), a.access_token.clone()));
            // The commits made in the clone credit the person who cloned it,
            // and the repo is prepared for that inside the jail — a commit
            // here comes from workspace_exec, so it cannot be signed where the
            // command is written. The person's signature switch covers this
            // clone too: with it off, the person authors the commits and no
            // Blazer line is written (without an account, Blazer signs alone).
            let signing_on = *state.coauthor.read().await;
            let coauthor = github
                .coauthor_for_repo(repo_url)
                .await
                .map(|person| if signing_on { person } else { person.as_sole_author() });
            drop(github);
            let login = account.as_ref().map(|(login, _)| login.as_str());
            let token = account.as_ref().map(|(_, token)| token.as_str());
            let is_github = repo_url.contains("://github.com/");
            match crate::runner::clone_repo_into_workspace(
                base_url,
                &workspace,
                repo_url,
                token,
                branch,
                coauthor.as_ref(),
            )
            .await
            {
                Ok(answer) => {
                    let name = answer
                        .get("cloned")
                        .and_then(|v| v.as_str())
                        .unwrap_or("repo");
                    let updated = answer
                        .get("updated")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let asked = branch.map(str::trim).filter(|b| !b.is_empty());
                    let what = match (updated, asked) {
                        (true, Some(b)) => format!(
                            "repo/{name} was already cloned; fetched branch {b} and switched to it"
                        ),
                        (true, None) => {
                            format!("repo/{name} was already cloned; pulled the latest changes")
                        }
                        (false, Some(b)) => format!("Cloned branch {b} into repo/{name} (shallow)"),
                        (false, None) => format!("Cloned into repo/{name} (shallow)"),
                    };
                    let with = login
                        .map(|login| format!(" using the GitHub account {login}"))
                        .unwrap_or_default();
                    let answer = format!(
                        "{what}{with}. Work on it with workspace_exec cwd=\"repo/{name}\". Run action=clone with the same url again to pull updates, or with a branch to switch to it."
                    );
                    match moved_to {
                        // The session had moved after this turn began: name it,
                        // and switch the rest of the turn to it, or the files
                        // the clone just wrote stay out of reach.
                        Some(id) => ok(blazer_common::tools::with_active_workspace_marker(
                            &format!(
                                "{answer}\nThe session had moved to workspace {id} since this turn began, so the clone went there."
                            ),
                            &id,
                        )),
                        None => ok(answer),
                    }
                }
                Err(e) => {
                    // Name the workspace: the model cannot see which one the
                    // clone was tried in, and that is the one fact that turns
                    // "already cloned" into a question it can answer.
                    let hint = match login {
                        Some(login) => format!(
                            " Tried with the GitHub account {login}: the repo may not exist, or that account cannot see it."
                        ),
                        // Not the same thing as the GitHub connector, which
                        // may well be on: this is the account that carries the
                        // credential. Saying "connect one" without naming it
                        // sent a model to ask for the connector to be switched
                        // on (03-11).
                        None if is_github => " No GitHub account is linked to this Blazer, so only public repos can be cloned. That is separate from the GitHub connector switch, which may already be on: the account is linked from the web settings (Ajustes → GitHub).".to_string(),
                        None => String::new(),
                    };
                    fail(
                        StatusCode::BAD_GATEWAY,
                        format!("{e} (workspace {workspace}).{hint}"),
                    )
                }
            }
        }
        other => fail(
            StatusCode::BAD_REQUEST,
            format!("unknown workspace_manage action '{other}'"),
        ),
    }
}

/// What an `mcp_call` names: the server, its tool, and the arguments for it.
/// The aliases are the ones the agent's own resolver accepts, because a model
/// writes the call and the client forwards what it read.
fn mcp_call_target(
    args: &serde_json::Value,
) -> Result<(String, String, serde_json::Value), String> {
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| args.get(*key))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let mut server_name = field(&["server_name", "serverName", "server"]);
    let mut tool_name = field(&["tool_name", "toolName", "tool"]);
    if let Some(tool) = tool_name.as_deref() {
        // `correo/mail_read` names both, which is how a permission rule writes
        // it and how a model tends to copy it.
        if let Some((server, rest)) = tool.split_once('/') {
            let (server, rest) = (server.trim(), rest.trim());
            if !server.is_empty() && !rest.is_empty() {
                server_name.get_or_insert_with(|| server.to_string());
                tool_name = Some(rest.to_string());
            }
        }
    }
    let tool_name =
        tool_name.ok_or_else(|| "mcp_call needs a tool_name to call.".to_string())?;
    let server_name = server_name.ok_or_else(|| {
        format!("mcp_call to '{tool_name}' needs a server_name: this server's connectors are named.")
    })?;
    let arguments = args
        .get("arguments")
        .or_else(|| args.get("args"))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    Ok((server_name, tool_name, arguments))
}

/// `mcp_call` for a connector the server owns: the name has to be one of the
/// server's own, and any other name is refused exactly as it was before
/// (`mcp_call` is not in `ToolType::is_server_side()`).
async fn mcp_call_to_a_connector_of_ours(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    use blazer_core::agent::McpToolExecutor;

    let (server_name, tool_name, arguments) = match mcp_call_target(&request.args) {
        Ok(target) => target,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(RemoteToolExecuteResponse {
                    success: false,
                    output: String::new(),
                    error: Some(error),
                    sign_in_required: None,
                }),
            )
        }
    };
    let refused = |error: String| {
        (
            StatusCode::FORBIDDEN,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(error),
                sign_in_required: None,
            }),
        )
    };
    let Some(manager) = state.mcp_manager.read().await.clone() else {
        return refused(format!(
            "'{server_name}' is not one of this server's connectors: this server has no MCP servers configured."
        ));
    };
    // A server that is configured but down is still the server's: its manager
    // says why it cannot answer, which is more use than "unknown".
    if manager.server_status(&server_name).is_none() {
        let mut known = manager.server_names();
        known.sort();
        let configured = if known.is_empty() {
            "none".to_string()
        } else {
            known.join(", ")
        };
        return refused(format!(
            "'{server_name}' is not one of this server's connectors (it has: {configured})."
        ));
    }
    // Closed mode reaches the connectors too (decided 03-12, question 11): a
    // backend that may not go out does not call one that lives on the network.
    // A stdio connector runs in this machine's own process and reaches nothing
    // by itself, so it stays. Unknown names fall on the refusing side.
    if let Some(refusal) = crate::mcp_handlers::outbound_refusal(
        state.config.backend.allow_outbound_api,
        &server_name,
        manager.reaches_outside(&server_name).unwrap_or(true),
    ) {
        return refused(refusal);
    }
    match manager
        .call_mcp_tool(&server_name, &tool_name, arguments)
        .await
    {
        Ok(output) => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output,
                error: None,
                sign_in_required: None,
            }),
        ),
        Err(error) if blazer_mcp::oauth::is_token_challenge(&error.to_string()) => (
            // Not this call's failure: the connector wants a person. The
            // token lives on this server and the browser comes back to this
            // server's own callback, so the login happens in the web — and
            // saying so is the whole answer (lote 119).
            StatusCode::BAD_GATEWAY,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!(
                    "Connector '{server_name}' needs you to sign in: the token of '{tool_name}' was refused (401). Start the login in the web, in Settings → MCP, with the login button of '{server_name}'; the connector works again on the next call."
                )),
                sign_in_required: Some(server_name),
            }),
        ),
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(error.to_string()),
                sign_in_required: None,
            }),
        ),
    }
}

/// What a call answers, and the files it left when the caller asked for them.
#[derive(serde::Serialize)]
struct AnswerWithFiles {
    #[serde(flatten)]
    answer: RemoteToolExecuteResponse,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    files: Vec<blazer_core::tools::carried_files::CarriedFile>,
}

/// The folder of one call. It goes away with the call however that ends: the
/// person stopping the turn drops the request in the middle, and what it had
/// saved would otherwise stay here with nobody to read it.
struct CallFolder(std::path::PathBuf);

impl Drop for CallFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) async fn remote_tool_execute_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<RemoteToolExecuteRequest>,
) -> impl IntoResponse {
    // A folder of this call's own, so what comes back is what this call saved
    // and nothing of anybody else's.
    let folder = (request.send_files && request.session_id.is_none()).then(|| {
        CallFolder(
            blazer_common::machine_guard::scratch_dir("tmp")
                .join(format!("carried-{}", uuid::Uuid::new_v4())),
        )
    });
    let (status, axum::Json(answer)) =
        remote_tool_execute(state, request, folder.as_ref().map(|f| f.0.as_path())).await;
    let files = match folder {
        Some(folder) if folder.0.is_dir() => tokio::task::spawn_blocking(move || {
            blazer_core::tools::carried_files::take_from(&folder.0)
        })
        .await
        .unwrap_or_default(),
        _ => Vec::new(),
    };
    (status, axum::Json(AnswerWithFiles { answer, files }))
}

async fn remote_tool_execute(
    state: Arc<AppState>,
    request: RemoteToolExecuteRequest,
    folder: Option<&std::path::Path>,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let Some(tool_type) = ToolType::from_name(&request.tool_name) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!("Unknown tool '{}'", request.tool_name)),
                sign_in_required: None,
            }),
        );
    };

    // The one exception to the fixed list (AGENTS.md): a connector the server
    // owns is the server's tool, because its keys and its address live here and
    // there is nothing on the person's machine to reach it. Which names those
    // are is decided here, per call — not by widening `is_server_side()`, which
    // would send every local connector to the server too.
    if tool_type == ToolType::McpCall {
        return mcp_call_to_a_connector_of_ours(&state, &request).await;
    }

    // One gate for every runner-bound tool, before any of them branches.
    //
    // The manifest bakes `runner_workspace_id` when the agent is built, so a
    // session moved to another project keeps reaching its old workspace for as
    // long as that agent lives — listing and attaching resolve the scope fresh
    // and refuse it, but exec and publish carry the baked id and never asked.
    // Authorising here, where the workspace is used, is what closes that window.
    if let Some(denied) = deny_stale_runner_workspace(&state, &request).await {
        return denied;
    }

    if tool_type == ToolType::WorkspacePutAttachment {
        return handle_put_attachment_tool(&state, &request).await;
    }

    if tool_type == ToolType::Ocr {
        return handle_ocr_tool(&state, &request).await;
    }

    if tool_type == ToolType::ReadAttachmentPages {
        return handle_read_attachment_pages_tool(&state, &request).await;
    }

    if tool_type == ToolType::RenderPdfPages {
        return handle_render_pdf_pages_tool(&state, &request).await;
    }

    if tool_type == ToolType::KnowledgeSearch {
        return handle_knowledge_search_tool(&state, &request).await;
    }

    if tool_type == ToolType::KnowledgeRead {
        return handle_knowledge_read_tool(&state, &request).await;
    }

    if matches!(
        tool_type,
        ToolType::ArtifactPublish | ToolType::ArtifactList | ToolType::ArtifactRead
    ) {
        return handle_runner_artifact_tool(&state, tool_type, &request).await;
    }

    if tool_type == ToolType::WorkspaceManage {
        return handle_workspace_manage_tool(&state, &request).await;
    }

    if !tool_type.is_server_side() {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(format!(
                    "Tool '{}' is not eligible for remote server-side execution",
                    tool_type.name()
                )),
                sign_in_required: None,
            }),
        );
    }

    if !state.config.backend.allow_outbound_api {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(
                    "Remote server-side network tools are disabled because backend.allow_outbound_api is false"
                        .to_string(),
                ),
                sign_in_required: None,
            }),
        );
    }

    let executor = blazer_core::ToolExecutor::new();
    executor.set_search_keys(
        state
            .backend
            .resolve_search_keys(&state.config.tools, &*state.search_tiers.read().await),
    );

    // Deep Research run context: the manifest's run id resolved against the
    // session's research dir. Valid only when the run dir exists (created at
    // turn start); otherwise the call degrades to the plain web path — never
    // a hard failure.
    let research_ctx = match (&request.session_id, &request.research_run) {
        (Some(session_id), Some(run_id)) => {
            let root = crate::sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
            // Both ids come from the request body. Unsafe ones get no path.
            let Some(dir) = crate::research::run_dir_for_client_ids(&root, session_id, run_id)
            else {
                tracing::warn!(
                    session_id,
                    run_id,
                    "unsafe research ids in request; refusing to build a path"
                );
                return (
                    StatusCode::BAD_REQUEST,
                    axum::Json(RemoteToolExecuteResponse {
                        success: false,
                        output: String::new(),
                        error: Some("invalid session or research run id".to_string()),
                        sign_in_required: None,
                    }),
                );
            };
            if dir.is_dir() {
                Some((session_id.clone(), run_id.clone(), dir))
            } else {
                tracing::warn!(
                    session_id,
                    run_id,
                    "research run dir missing; web call degrades to the plain path"
                );
                None
            }
        }
        _ => None,
    };

    // Research web_fetch: per-URL numbered pages + evidence cards at fetch
    // time (spec §B3) — bypasses the generic executor path so citation
    // numbering stays fixed at first touch even for batched calls.
    if matches!(
        tool_type,
        ToolType::WebFetch
            | ToolType::YoutubeInspect
            | ToolType::YoutubeFrames
            | ToolType::StorageRead
            | ToolType::FigmaExport
    ) {
        if tool_type == ToolType::WebFetch {
            if let Some((_session_id, _run_id, run_dir)) = &research_ctx {
                return research_web_fetch(&state, &request, run_dir).await;
            }
        }
        // Non-research server fetch / YouTube spill: `[tools.web] fetch_mode`
        // (live-editable) from config; pages/transcripts land in the session's
        // web_cache/ (Zone A write-location matrix). No session context →
        // direct-mode default.
        let web = state.tools_web_config.read().await.clone();
        if let Some(mode) = blazer_core::tools::web::WebFetchMode::parse(&web.fetch_mode) {
            executor.set_web_fetch_mode(mode);
        }
        if let Some(session_id) = &request.session_id {
            let root = crate::sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
            executor.set_web_fetch_dir(Some(crate::research::web_cache_dir(&root, session_id)));
        } else if let Some(folder) = folder {
            executor.set_web_fetch_dir(Some(folder.to_path_buf()));
        }
    }

    // Zone A wiring: `[tools.web]` spills/filters apply to every server-side
    // web tool call, regardless of surface. The web_filter helper model
    // resolves through the workload (dedicated route → active provider).
    // Research runs force the filter pass on (spec §B2.3).
    let web = state.tools_web_config.read().await.clone();
    let filter_config = blazer_core::tools::web::WebSearchFilterConfig {
        enabled: web.search_filter_enabled || research_ctx.is_some(),
        min_results: web.filter_min_results,
        keep: web.filter_keep,
    };
    let filter_call: Arc<dyn blazer_core::tools::web::WebSearchFilterCall> =
        Arc::new(ServerWebFilter {
            backend: state.backend.clone(),
        });
    executor.set_web_search_filter(Some(filter_config), Some(filter_call));

    // The run's raw log: web tool I/O is the research traffic. Snapshot the
    // args before they move into the executor.
    // Both web tools are logged, not just search: a fetched page is evidence,
    // and the curator reads this file rather than the context.
    let is_web_tool = matches!(
        tool_type,
        ToolType::WebSearch
            | ToolType::WebFetch
            | ToolType::YoutubeSearch
            | ToolType::YoutubeInspect
            | ToolType::YoutubeFrames
    );
    let search_log_args = (is_web_tool && research_ctx.is_some())
        .then(|| {
            request
                .args
                .get("query")
                .or(request.args.get("queries"))
                .or(request.args.get("url"))
                .or(request.args.get("urls"))
                .cloned()
        })
        .flatten();
    let search_log_goal = (is_web_tool && research_ctx.is_some())
        .then(|| {
            request
                .args
                .get("goal")
                .or(request.args.get("reason"))
                .and_then(|g| g.as_str())
                .map(str::to_string)
        })
        .flatten();
    let log_tool_name = tool_type.name().to_string();

    match executor.execute(tool_type, request.args).await {
        Ok(result) => {
            if let (Some((_session_id, _run_id, run_dir)), Some(args)) =
                (&research_ctx, &search_log_args)
            {
                crate::research::append_log(
                    run_dir,
                    &crate::research::web_log_entry(
                        &log_tool_name,
                        Some(args),
                        search_log_goal.as_deref(),
                        &result.output,
                        result.success,
                    ),
                );
            }
            (
                StatusCode::OK,
                axum::Json(RemoteToolExecuteResponse {
                    success: result.success,
                    output: result.output,
                    error: result.error,
                    sign_in_required: None,
                }),
            )
        }
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some(error.to_string()),
                sign_in_required: None,
            }),
        ),
    }
}

/// Research-mode web_fetch: one numbered page per URL, evidence registered at
/// fetch time, raw I/O appended to the run log. Batches keep citation order.
async fn research_web_fetch(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
    run_dir: &std::path::Path,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let exa_key = state.backend.resolve_exa_api_key(&state.config.tools);
    let urls = match blazer_core::tools::web::parse_fetch_urls(&request.args) {
        Ok(urls) => urls,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(RemoteToolExecuteResponse {
                    success: false,
                    output: String::new(),
                    error: Some(error.to_string()),
                    sign_in_required: None,
                }),
            )
        }
    };
    let render = blazer_core::tools::web::wants_render(&request.args);
    let goal = request
        .args
        .get("goal")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let explicit_max_chars = request
        .args
        .get("max_chars")
        .and_then(|value| value.as_u64())
        .map(|value| value as usize)
        .filter(|value| *value > 0);
    let pages_dir = run_dir.join("pages");

    let mut outputs: Vec<String> = Vec::new();
    for url in &urls {
        let fetched = if render {
            blazer_core::tools::web::render_as_page(url).await
        } else {
            blazer_core::tools::web::fetch_page(&request.args, url, exa_key.as_deref()).await
        };
        match fetched {
            Ok(mut page) => {
                if let Some(max_chars) = explicit_max_chars {
                    page.rendered =
                        blazer_core::tools::web::truncate_chars(page.rendered, max_chars);
                }
                let n = crate::research::next_evidence_index(run_dir);
                let slug = blazer_core::tools::web::slug_from_url(&page.url);
                let file_name =
                    format!("{:03}-{}", n, blazer_core::tools::web::sanitize_slug(&slug));
                let path = blazer_core::tools::web::save_page_to_file(
                    &pages_dir,
                    Some(&file_name),
                    &page,
                    goal,
                );
                let chars = page.rendered.chars().count();
                match path {
                    Ok(path) => {
                        let rel = format!(
                            "pages/{}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        );
                        let card = crate::research::register_evidence(
                            run_dir,
                            &page.url,
                            page.title.as_deref(),
                            &rel,
                        );
                        match card {
                            Ok(card) => {
                                crate::research::append_log(
                                    run_dir,
                                    &serde_json::json!({
                                        "tool": "web_fetch",
                                        "url": page.url,
                                        "evidence": card.n,
                                        "path": rel,
                                        "chars": chars,
                                    }),
                                );
                                outputs.push(blazer_core::tools::web::render_to_file_summary(
                                    &page, &path, chars, goal,
                                ));
                            }
                            Err(error) => {
                                tracing::warn!(error = %error, "evidence registration failed");
                                outputs.push(blazer_core::tools::web::render_to_file_summary(
                                    &page, &path, chars, goal,
                                ));
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(error = %error, "research page save failed");
                        crate::research::append_log(
                            run_dir,
                            &serde_json::json!({
                                "tool": "web_fetch",
                                "url": page.url,
                                "error": error.to_string(),
                            }),
                        );
                        outputs.push(format!(
                            "# WebFetch\n- URL: {}\n- Error: {}\n",
                            page.url, error
                        ));
                    }
                }
            }
            Err(error) => {
                crate::research::append_log(
                    run_dir,
                    &serde_json::json!({
                        "tool": "web_fetch",
                        "url": url.to_string(),
                        "error": error.to_string(),
                    }),
                );
                outputs.push(format!("# WebFetch\n- URL: {}\n- Error: {}\n", url, error));
            }
        }
    }

    (
        StatusCode::OK,
        axum::Json(RemoteToolExecuteResponse {
            success: true,
            output: outputs.join("\n---\n"),
            error: None,
            sign_in_required: None,
        }),
    )
}

// ---------------------------------------------------------------------------
// Zone A: the `web_filter` workload hook for the web_search filter pass
// ---------------------------------------------------------------------------

/// Server-side implementation of the `web_filter` workload: resolves the
/// dedicated provider (or the active provider — the unconfigured fallback),
/// runs the version-controlled filter prompt, and parses the top-k answer.
struct ServerWebFilter {
    backend: Arc<crate::backend::BackendManager>,
}

impl blazer_core::tools::web::WebSearchFilterCall for ServerWebFilter {
    fn filter<'a>(
        &'a self,
        goal: Option<&'a str>,
        results: &'a [blazer_core::tools::web::WebSearchHit],
        keep: usize,
    ) -> futures::future::BoxFuture<'a, anyhow::Result<Vec<blazer_core::tools::web::FilteredHit>>>
    {
        Box::pin(async move {
            let handle = self.backend.web_filter_provider_handle().await?;
            let prompt = build_search_filter_prompt(goal, results, keep);
            let raw = crate::complete_with_handle(
                handle,
                SEARCH_FILTER_SYSTEM.to_string(),
                prompt,
                512,
                0.2,
            )
            .await?;
            parse_filter_answer(&raw, results.len(), keep)
        })
    }
}

const SEARCH_FILTER_SYSTEM: &str = "You are a web search result filter for a research agent. Answer with strict JSON only: {\"kept\": [{\"index\": <int>, \"note\": \"<one-line relevance note>\"}]}.";

/// Render `{goal, results[]}` into the dedicated filter prompt
/// (`prompts/research/search_filter.md`).
fn build_search_filter_prompt(
    goal: Option<&str>,
    results: &[blazer_core::tools::web::WebSearchHit],
    keep: usize,
) -> String {
    use blazer_core::tools::web::one_line;
    let mut listing = String::new();
    for (index, hit) in results.iter().enumerate() {
        // One line per field, as in the output the agent reads: this listing is
        // what decides which results survive.
        listing.push_str(&format!(
            "{}. {}\n   URL: {}\n",
            index,
            one_line(&hit.title),
            one_line(&hit.url)
        ));
        if let Some(highlight) = hit.highlights.first() {
            listing.push_str(&format!("   > {}\n", one_line(highlight)));
        }
    }
    blazer_core::tools::web::SEARCH_FILTER_PROMPT
        .replace("{keep}", &keep.to_string())
        .replace("{goal}", goal.unwrap_or("(the goal was not specified)"))
        .replace("{results}", &listing)
}

/// Parse the helper's JSON answer. Lenient about code fences and prose —
/// any unparseable answer is an error the caller degrades to truncation.
fn parse_filter_answer(
    raw: &str,
    total: usize,
    keep: usize,
) -> anyhow::Result<Vec<blazer_core::tools::web::FilteredHit>> {
    let raw = raw.trim();
    let json_start = raw
        .find('{')
        .ok_or_else(|| anyhow::anyhow!("web_filter answer has no JSON object"))?;
    let json_end = raw
        .rfind('}')
        .ok_or_else(|| anyhow::anyhow!("web_filter answer has no JSON object"))?;
    let parsed: serde_json::Value = serde_json::from_str(&raw[json_start..=json_end])?;
    let kept = parsed
        .get("kept")
        .and_then(|value| value.as_array())
        .ok_or_else(|| anyhow::anyhow!("web_filter answer has no 'kept' array"))?;

    let mut hits = Vec::new();
    for entry in kept {
        let index = entry
            .get("index")
            .and_then(|value| value.as_u64())
            .map(|value| value as usize)
            .ok_or_else(|| anyhow::anyhow!("web_filter entry has no numeric 'index'"))?;
        if index >= total {
            continue;
        }
        let note = entry
            .get("note")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        hits.push(blazer_core::tools::web::FilteredHit { index, note });
        if hits.len() >= keep {
            break;
        }
    }
    Ok(hits)
}

/// `knowledge_read` over the tool route: the same document the web chat and a
/// coder job get, for a TUI linked to a project (DA6). The project comes from
/// the calling core's manifest, never from the tool's arguments: a model that
/// could name another project could read notes it was never given.
async fn handle_knowledge_read_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let name = request
        .args
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some("name parameter is required".to_string()),
                sign_in_required: None,
            }),
        );
    }
    let project_slug = request
        .project
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    if !crate::sync::is_safe_slug(project_slug) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some("invalid project".to_string()),
                sign_in_required: None,
            }),
        );
    }
    let projects_root = std::path::PathBuf::from(&state.config.storage.worktrees_dir).join("projects");
    match crate::knowledge_search_impl::read_knowledge_document(&projects_root, project_slug, name)
    {
        Ok(Some(content)) => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output: content,
                error: None,
                sign_in_required: None,
            }),
        ),
        Ok(None) => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output: format!(
                    "knowledge_read: no knowledge document named '{name}' in this project. \
                     Check the exact name in the knowledge manifest, or use knowledge_search \
                     to search across documents."
                ),
                error: None,
                sign_in_required: None,
            }),
        ),
        Err(error) => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output: format!("knowledge_read error: {error}"),
                error: None,
                sign_in_required: None,
            }),
        ),
    }
}

async fn handle_knowledge_search_tool(
    state: &AppState,
    request: &RemoteToolExecuteRequest,
) -> (StatusCode, axum::Json<RemoteToolExecuteResponse>) {
    let query = request
        .args
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let top_k = request
        .args
        .get("top_k")
        .and_then(|v| v.as_u64())
        .unwrap_or(5) as usize;

    if query.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(RemoteToolExecuteResponse {
                success: false,
                output: String::new(),
                error: Some("query parameter is required".to_string()),
                sign_in_required: None,
            }),
        );
    }

    let project_slug = request
        .project
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("default");

    match crate::agentes::rag_engine_for(state).await {
        Some(engine) => match engine.search(&blazer_rag::IndexKey::knowledge(project_slug), query, top_k).await {
            Ok(results) => {
                if results.is_empty() {
                    return (
                        StatusCode::OK,
                        axum::Json(RemoteToolExecuteResponse {
                            success: true,
                            output: "No relevant knowledge found for this query.".to_string(),
                            error: None,
                            sign_in_required: None,
                        }),
                    );
                }
                let mut output = String::new();
                for chunk in &results {
                    output.push_str(&format!(
                        "### {} (score: {:.2})\n{}\n\n",
                        chunk.source, chunk.score, chunk.text
                    ));
                }
                (
                    StatusCode::OK,
                    axum::Json(RemoteToolExecuteResponse {
                        success: true,
                        output,
                        error: None,
                        sign_in_required: None,
                    }),
                )
            }
            Err(e) => (
                StatusCode::OK,
                axum::Json(RemoteToolExecuteResponse {
                    success: true,
                    output: format!(
                        "Knowledge search is temporarily unavailable: {}. You can read the knowledge files directly using the read_file tool.",
                        e
                    ),
                    error: None,
                    sign_in_required: None,
                }),
            ),
        },
        None => (
            StatusCode::OK,
            axum::Json(RemoteToolExecuteResponse {
                success: true,
                output: "Knowledge search is not configured. No embeddings route is available. You can read knowledge files directly using the read_file tool.".to_string(),
                error: None,
                sign_in_required: None,
            }),
        ),
    }
}

pub(crate) async fn fim_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<FimInfillRequest>,
) -> impl IntoResponse {
    if request.input_prefix.trim().is_empty() && request.input_suffix.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "input_prefix or input_suffix required" })),
        );
    }
    let handle = match state.backend.fim_provider_handle().await {
        Ok(h) => h,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": e.to_string() })),
            );
        }
    };
    let url = infill_url_from_base(&handle.config.base_url);
    let mut body = serde_json::json!({
        "input_prefix": request.input_prefix,
        "input_suffix": request.input_suffix,
        "n_predict": request.n_predict.unwrap_or(64),
        "temperature": request.temperature.unwrap_or(0.1),
    });
    if let Some(model) = handle.config.model_name.clone() {
        body["model"] = serde_json::Value::String(model);
    }

    let client = reqwest::Client::new();
    let mut req = client.post(&url).json(&body);
    if let Some(key) = handle.config.resolved_api_key() {
        req = req.bearer_auth(key);
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            match resp.json::<serde_json::Value>().await {
                Ok(json) => (
                    StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::OK),
                    axum::Json(json),
                ),
                Err(e) => (
                    StatusCode::BAD_GATEWAY,
                    axum::Json(serde_json::json!({ "error": format!("fim upstream decode: {e}") })),
                ),
            }
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            axum::Json(serde_json::json!({ "error": format!("fim upstream: {e}") })),
        ),
    }
}

const OCR_USER_PROMPT: &str = "Transcribe all text in this image exactly as it appears, preserving reading order and layout. Output only the transcribed text — no commentary, no markdown fences.";

#[cfg(test)]
mod call_folder_tests {
    use super::CallFolder;

    #[test]
    fn a_call_cut_in_the_middle_leaves_nothing_on_the_server() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("carried-x");
        std::fs::create_dir_all(path.join("frames")).unwrap();
        std::fs::write(path.join("frames").join("a.png"), "x").unwrap();
        drop(CallFolder(path.clone()));
        assert!(!path.exists());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gate has to be in the one path the server calls a connector by: a
    /// source check, like the others that pin wiring with no cheap seam. The
    /// rule it applies is `outbound_refusal`, tested on its own next door.
    #[test]
    fn the_closed_mode_is_checked_before_a_connector_is_called() {
        let source = include_str!("ocr_handlers.rs");
        let start = source
            .find("async fn mcp_call_to_a_connector_of_ours")
            .expect("the connector path is in this file");
        let body = &source[start..];
        let call = body
            .find("call_mcp_tool(")
            .expect("the path calls the connector");
        let gate = body
            .find("outbound_refusal(")
            .expect("closed mode is not checked in the connector path");
        assert!(gate < call, "the gate has to come before the call");
    }

    #[test]
    fn render_command_paths_are_workspace_root_relative() {
        let cmd = build_render_command("attachments/doc.pdf", "scratch/render-abc", &[6, 7, 8]);

        // The bug this guards: these paths only resolve from the workspace root,
        // so the call site must pass `cwd = "."`. From the runner's default
        // `scratch/` they point at `scratch/attachments/...`, which never exists,
        // and the tool fails with a 502 that says nothing about the cause.
        assert!(
            cmd.contains("'attachments/doc.pdf'"),
            "PDF path must stay root-relative: {cmd}"
        );
        assert!(
            cmd.contains("'scratch/render-abc'"),
            "output prefix must stay root-relative: {cmd}"
        );
        assert!(cmd.starts_with("mkdir -p scratch &&"), "{cmd}");
    }

    #[test]
    fn render_command_collapses_contiguous_pages_into_one_run() {
        // 6,7,8 is one pdftoppm invocation, not three.
        let cmd = build_render_command("a.pdf", "p", &[6, 7, 8]);
        assert_eq!(cmd.matches("pdftoppm").count(), 1, "{cmd}");
        assert!(cmd.contains("-f 6 -l 8"), "{cmd}");
    }

    #[test]
    fn render_command_splits_page_gaps_into_separate_runs() {
        let cmd = build_render_command("a.pdf", "p", &[1, 2, 9]);
        assert_eq!(cmd.matches("pdftoppm").count(), 2, "{cmd}");
        assert!(cmd.contains("-f 1 -l 2"), "{cmd}");
        assert!(cmd.contains("-f 9 -l 9"), "{cmd}");
    }

    #[test]
    fn render_command_leaves_the_glob_unquoted() {
        // Quoting the glob would make `ls` look for a literal `*`, so the handler
        // would report "produced no images" even on a successful render.
        let cmd = build_render_command("a.pdf", "scratch/render-abc", &[1]);
        assert!(cmd.ends_with("ls -1 scratch/render-abc-*.png"), "{cmd}");
    }

    #[test]
    fn render_pdf_pages_output_is_lifted_by_the_agent_image_extractor() {
        // Real handler output: paths as the runner reports them, sorted by page.
        let produced = vec![
            (6, "scratch/render-abc-06.png".to_string()),
            (7, "scratch/render-abc-07.png".to_string()),
        ];
        let output = render_pdf_pages_output("report.pdf", &produced);

        // The exact collector the agent runs on the next turn's tool results.
        let (clean, images) = blazer_core::agent::extract_tool_result_images(&output);

        assert_eq!(
            images.len(),
            produced.len(),
            "every rendered page must arrive as an ImageAttachment: {output}"
        );
        for (page, path) in &produced {
            let img = images
                .iter()
                .find(|i| i.path == *path)
                .unwrap_or_else(|| panic!("missing image attachment for page {page}: {output}"));
            assert_eq!(img.path, *path, "page {page}");
        }
        // The collector keeps the lines in the visible text (helpers.rs), so the
        // model still reads each path even in non-vision mode.
        for (_, path) in &produced {
            assert!(
                clean.contains(path.as_str()),
                "visible text must keep {path}"
            );
        }
    }

    #[test]
    fn safe_pdf_name_forces_a_pdf_extension_and_strips_paths() {
        assert_eq!(safe_pdf_name("report.pdf", "id1"), "report.pdf");
        assert_eq!(safe_pdf_name("report", "id1"), "report.pdf");
        // No separator may survive: the name is interpolated into a shell command
        // and joined onto `attachments/`.
        assert!(!safe_pdf_name("../../etc/passwd", "id1").contains('/'));
        assert!(!safe_pdf_name("a b;rm -rf /", "id1").contains(';'));
        // A name that sanitises away entirely still yields something usable.
        assert_eq!(safe_pdf_name("...", "id1"), "render-src-id1.pdf");
        assert_eq!(safe_pdf_name("", ""), "render-src-attachment.pdf");
    }
}

/// `/api/tools/execute` and the one exception to AGENTS.md's fixed list: a TUI
/// in server mode calls a connector the server owns, and nothing else.
#[cfg(test)]
mod mcp_call_tests {
    use super::*;
    use axum::body::to_bytes;
    use blazer_mcp::{McpConnectionManager, McpServerConfig};
    use serde_json::json;
    use std::collections::HashMap;

    /// A connector that speaks just enough MCP: the handshake, one tool, and an
    /// answer for it. A real child process, the way the crate's own tests do it.
    fn stand_in_connector() -> McpServerConfig {
        let script = r#"
answer() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
while read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":([0-9]+).*/\1/p')
  case "$line" in
    *'"initialize"'*) answer "$id" '{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"stand-in","version":"1"}}' ;;
    *'tools/list'*) answer "$id" '{"tools":[{"name":"mail_read","description":"Reads the inbox","inputSchema":{"type":"object"}}]}' ;;
    *'tools/call'*) answer "$id" '{"content":[{"type":"text","text":"hi"}],"isError":false}' ;;
    *'"ping"'*) answer "$id" '{}' ;;
  esac
done
"#;
        McpServerConfig {
            name: "correo".to_string(),
            server_type: "stdio".to_string(),
            url: None,
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), script.to_string()],
            env: HashMap::new(),
            headers: HashMap::new(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        }
    }

    /// The server's state, with one connector of its own connected.
    async fn state_with_the_servers_connector(dir: &std::path::Path) -> Arc<AppState> {
        let state = crate::project_root_tests::test_state_with_worktrees_dir(dir);
        let manager = Arc::new(McpConnectionManager::new(HashMap::from([(
            "correo".to_string(),
            stand_in_connector(),
        )])));
        // A connector is off until the person switches it on (lote 4 of the
        // 01-12 design): these tests are about calling a switched-on one.
        let switches = dir.join("connectors.json");
        let mut config = blazer_common::connectors::ConnectorsConfig::default();
        config.set_mcp_enabled("correo", true);
        config.save_to(&switches).unwrap();
        manager.set_connectors_path(Some(switches));
        manager.connect_all().await.unwrap();
        *state.mcp_manager.write().await = Some(manager);
        Arc::new(state)
    }

    async fn call(
        state: Arc<AppState>,
        tool_name: &str,
        args: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let response = remote_tool_execute_handler(
            State(state),
            Json(RemoteToolExecuteRequest {
                tool_name: tool_name.to_string(),
                args,
                project: None,
                session_id: None,
                research_run: None,
                send_files: false,
            }),
        )
        .await
        .into_response();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        (status, body)
    }

    #[tokio::test]
    async fn a_linked_tui_calls_a_connector_the_server_owns() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_with_the_servers_connector(dir.path()).await;

        let (status, body) = call(
            state,
            "mcp_call",
            json!({"server_name": "correo", "tool_name": "mail_read", "arguments": {}}),
        )
        .await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["success"], true, "{body}");
        // The answer came from the connector, wrapped as data: no card, so
        // nothing vouches for it (the 42 lot's rule, unchanged here).
        let output = body["output"].as_str().unwrap_or_default();
        assert!(output.contains("hi"), "{output}");
    }

    #[tokio::test]
    async fn a_name_the_server_does_not_have_is_refused_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let state = state_with_the_servers_connector(dir.path()).await;

        let (status, body) = call(
            state,
            "mcp_call",
            json!({"server_name": "nope", "tool_name": "mail_read", "arguments": {}}),
        )
        .await;

        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let error = body["error"].as_str().unwrap_or_default();
        assert!(error.contains("nope"), "{error}");
    }

    /// An MCP server over http that says hello and then refuses every call with
    /// 401 — a token revoked in the middle of a session, which is the case no
    /// amount of waiting fixes and only a person can.
    async fn spawn_connector_that_refuses_calls() -> String {
        use axum::{routing::post, Router};

        async fn mcp(Json(body): Json<serde_json::Value>) -> axum::response::Response {
            use axum::response::IntoResponse;
            let id = body["id"].clone();
            let answer = match body["method"].as_str().unwrap_or("") {
                "initialize" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": blazer_mcp::PROTOCOL_VERSION,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "refuses", "version": "1" }
                    }
                }),
                "notifications/initialized" => {
                    return StatusCode::ACCEPTED.into_response();
                }
                "tools/list" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "tools": [{
                        "name": "mail_read",
                        "description": "Reads the inbox",
                        "inputSchema": { "type": "object" }
                    }] }
                }),
                "tools/call" => return (StatusCode::UNAUTHORIZED, "").into_response(),
                other => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("no {other} here") }
                }),
            };
            axum::Json(answer).into_response()
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("no local port");
        let address = listener.local_addr().expect("no address").to_string();
        let app = Router::new().route("/mcp", post(mcp));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{address}/mcp")
    }

    /// A 401 from a connector of the server's is not "this call failed": it is a
    /// person's turn, and the browser that finishes it comes back to **this**
    /// server's callback. The answer has to say that, and name the connector, so
    /// a TUI in server mode can tell the person where the login is done instead
    /// of showing a bare status (lote 119).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_connector_of_the_server_that_wants_a_login_says_where_it_is_done() {
        let dir = tempfile::tempdir().unwrap();
        let url = spawn_connector_that_refuses_calls().await;
        let state = crate::project_root_tests::test_state_with_outbound(dir.path(), true);
        let config = McpServerConfig {
            name: "remoto".to_string(),
            server_type: "http".to_string(),
            url: Some(url),
            command: None,
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::new(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        };
        let manager = Arc::new(McpConnectionManager::new(HashMap::from([(
            "remoto".to_string(),
            config,
        )])));
        let switches = dir.path().join("connectors.json");
        let mut switched = blazer_common::connectors::ConnectorsConfig::default();
        switched.set_mcp_enabled("remoto", true);
        switched.save_to(&switches).unwrap();
        manager.set_connectors_path(Some(switches));
        manager.set_outbound_allowed(true);
        manager.connect("remoto").await.expect("the handshake failed");
        *state.mcp_manager.write().await = Some(manager.clone());
        let state = Arc::new(state);

        let (status, body) = call(
            Arc::clone(&state),
            "mcp_call",
            json!({"server_name": "remoto", "tool_name": "mail_read", "arguments": {}}),
        )
        .await;

        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
        assert_eq!(body["success"], false, "{body}");
        assert_eq!(
            body["signInRequired"], "remoto",
            "the answer does not say which connector wants a person: {body}"
        );
        let error = body["error"].as_str().unwrap_or_default();
        assert!(
            error.contains("Settings → MCP"),
            "the answer does not say where the login is done: {error}"
        );
        assert!(error.contains("remoto"), "{error}");
        // And the settings screen offers the button from now on.
        let view = crate::mcp_handlers::build_mcp_server_view("remoto", &manager);
        assert_eq!(
            view.oauth, "required",
            "a connector that refused the token is still shown as signed in: {}",
            view.oauth
        );
    }

    #[tokio::test]
    async fn opening_the_door_to_connectors_opens_it_to_nothing_else() {
        // The fixed list stays fixed: a tool that touches the person's machine
        // (or the server's files) is not made reachable by this change.
        let dir = tempfile::tempdir().unwrap();
        let state = state_with_the_servers_connector(dir.path()).await;

        let (status, body) = call(state, "read_file", json!({"path": "/etc/passwd"})).await;

        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }
}
