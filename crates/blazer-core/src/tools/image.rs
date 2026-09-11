use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use blazer_common::llm::{ChatInput, ChatMessage, ImageAttachment, LlmProvider, StreamEvent};
use serde::Deserialize;
use serde_json::Value;
use tokio::fs;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct ImageAnalysisRuntime {
    pub provider: Arc<dyn LlmProvider>,
    pub provider_label: String,
    pub model_name: Option<String>,
}

#[derive(Debug, Clone)]
struct WorkspaceManifest {
    workspace_root: PathBuf,
    attachments_dir: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageAnalysisInput {
    #[serde(default)]
    image_path: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    prompt: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentRecord {
    original_name: String,
    absolute_path: String,
    mime_type: String,
    kind: String,
}

#[derive(Debug, Clone)]
struct ResolvedImage {
    display_name: String,
    absolute_path: PathBuf,
    mime_type: String,
}

fn normalize_path(path: &Path) -> anyhow::Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(anyhow::anyhow!(
                        "Path traversal detected: {} would escape the root",
                        path.display()
                    ));
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    match (normalize_path(path), normalize_path(root)) {
        (Ok(normalized_path), Ok(normalized_root)) => normalized_path.starts_with(&normalized_root),
        _ => false,
    }
}

fn parse_workspace_manifest(manifest: Option<&str>) -> Result<WorkspaceManifest> {
    let manifest = manifest
        .ok_or_else(|| anyhow::anyhow!("image_analysis requires a host capabilities manifest"))?;
    let value: Value =
        serde_json::from_str(manifest).context("parsing host capabilities manifest")?;
    let workspace = value
        .get("workspace")
        .ok_or_else(|| anyhow::anyhow!("host capabilities manifest is missing 'workspace'"))?;

    let workspace_root = workspace
        .get("root")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("image_analysis requires a session-bound workspace root"))?;
    let attachments_dir = workspace
        .get("attachmentsDir")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("workspace manifest is missing attachmentsDir"))?;

    Ok(WorkspaceManifest {
        workspace_root,
        attachments_dir,
    })
}

fn is_image_mime(mime: &str) -> bool {
    mime.trim().to_ascii_lowercase().starts_with("image/")
}

fn infer_mime_from_path(path: &Path) -> Option<String> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        _ => return None,
    };
    Some(mime.to_string())
}

async fn resolve_image(
    input: &ImageAnalysisInput,
    manifest: &WorkspaceManifest,
) -> Result<ResolvedImage> {
    if let Some(file_id) = input
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let meta_path = manifest.attachments_dir.join(format!("{}.json", file_id));
        let text = fs::read_to_string(&meta_path)
            .await
            .with_context(|| format!("reading attachment metadata {}", meta_path.display()))?;
        let record: AttachmentRecord =
            serde_json::from_str(&text).context("parsing attachment metadata json")?;
        if record.kind != "image" && !is_image_mime(&record.mime_type) {
            return Err(anyhow::anyhow!(
                "attachment '{}' is not an image (kind={}, mime={})",
                file_id,
                record.kind,
                record.mime_type
            ));
        }
        let path = std::fs::canonicalize(&record.absolute_path)
            .with_context(|| format!("image attachment not found: {}", record.absolute_path))?;
        if !path_is_within(&path, &manifest.workspace_root) {
            return Err(anyhow::anyhow!(
                "image attachment must stay within the current session workspace"
            ));
        }
        return Ok(ResolvedImage {
            display_name: record.original_name,
            absolute_path: path,
            mime_type: record.mime_type,
        });
    }

    let image_path = input
        .image_path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("image_analysis requires either image_path or file_id"))?;

    let candidate = PathBuf::from(image_path);
    let path = if candidate.is_absolute() {
        candidate
    } else {
        manifest.workspace_root.join(candidate)
    };
    let path = std::fs::canonicalize(&path)
        .with_context(|| format!("image file not found: {}", path.display()))?;
    if !path_is_within(&path, &manifest.workspace_root) {
        return Err(anyhow::anyhow!(
            "image_analysis path must stay within the current session workspace"
        ));
    }

    let mime_type = infer_mime_from_path(&path).ok_or_else(|| {
        anyhow::anyhow!(
            "image_analysis only supports image files; could not infer an image mime type for {}",
            path.display()
        )
    })?;

    Ok(ResolvedImage {
        display_name: path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("image")
            .to_string(),
        absolute_path: path,
        mime_type,
    })
}

pub async fn analyze(
    args: &Value,
    manifest: Option<&str>,
    runtime: Option<&ImageAnalysisRuntime>,
) -> Result<String> {
    let runtime = runtime.ok_or_else(|| {
        anyhow::anyhow!(
            "ImageAnalysis is unavailable in this runtime. Configure a vision-capable server backend first."
        )
    })?;
    let input: ImageAnalysisInput =
        serde_json::from_value(args.clone()).context("parsing image_analysis arguments")?;
    let prompt = input.prompt.trim();
    if prompt.is_empty() {
        return Err(anyhow::anyhow!("image_analysis prompt cannot be empty"));
    }

    let manifest = parse_workspace_manifest(manifest)?;
    let image = resolve_image(&input, &manifest).await?;

    let system = "You are a vision analysis helper tool for another language model. Analyze only what is visible in the provided image. Focus tightly on the caller's request, be concrete, and say when something is uncertain. Do not invent hidden details or claim capabilities you do not have.";
    let user = format!(
        "Analyze the attached image.\n\nCaller request:\n{}\n\nReturn a concise but information-dense observation report that another model can rely on.",
        prompt
    );

    let chat_input = ChatInput {
        system: system.to_string(),
        messages: vec![ChatMessage::with_images(
            "user",
            user,
            vec![ImageAttachment {
                path: image.absolute_path.display().to_string(),
                mime_type: image.mime_type.clone(),
            }],
        )],
        ..Default::default()
    };

    let mut rx = runtime
        .provider
        .stream_completion(chat_input, CancellationToken::new());
    let mut analysis = String::new();

    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content } => analysis.push_str(&content),
            StreamEvent::Done { .. } => break,
            StreamEvent::Error { message } => {
                return Err(anyhow::anyhow!("image_analysis failed: {}", message));
            }
            // Text protocol here — vision analysis never requests native tool calls.
            StreamEvent::ToolCalls(_) => {}
            // One-shot helper call: the description is the product, and there is
            // no next turn to replay reasoning into.
            StreamEvent::Reasoning(_) | StreamEvent::Usage(_) => {}
        }
    }

    let analysis = analysis.trim();
    if analysis.is_empty() {
        return Err(anyhow::anyhow!(
            "image_analysis completed without returning any text"
        ));
    }

    Ok(format!(
        "Vision analysis\nImage: {}\nMIME: {}\nModel: {}\n\n{}",
        image.display_name,
        image.mime_type,
        runtime
            .model_name
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(runtime.provider_label.as_str()),
        analysis
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_within_rejects_escape() {
        let root = PathBuf::from("/tmp/workspace");
        let inside = PathBuf::from("/tmp/workspace/attachments/image.png");
        let outside = PathBuf::from("/tmp/workspace/../secret.png");

        assert!(path_is_within(&inside, &root));
        assert!(!path_is_within(&outside, &root));
    }
}
