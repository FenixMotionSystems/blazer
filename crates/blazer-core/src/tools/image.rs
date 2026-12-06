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

/// The tool's arguments. Spellings are named one by one on purpose: the struct
/// used to carry `rename_all = "camelCase"`, which turned `file_id` into
/// `fileId` and `image_path` into `imagePath` — neither of which is what the
/// tool schema (nor any model) sends. Every argument was unreadable, so the tool
/// only ever answered «requires either image_path or file_id».
#[derive(Debug, Deserialize)]
struct ImageAnalysisInput {
    /// Path of an image the agent generated itself, relative to the workspace
    /// root. The advertised spelling; `image_path` is the older one.
    #[serde(default)]
    path: Option<String>,
    #[serde(rename = "imagePath", alias = "image_path", default)]
    image_path: Option<String>,
    #[serde(rename = "fileId", alias = "file_id", default)]
    file_id: Option<String>,
    prompt: String,
}

impl ImageAnalysisInput {
    /// The workspace path the model asked for, `path` winning over the older
    /// `image_path` — same precedence as `artifact_publish` keeps between
    /// `path` and `source_path`.
    fn workspace_path(&self) -> Option<&str> {
        self.path
            .as_deref()
            .or(self.image_path.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }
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
    // Both sides or neither: `canonicalize` answers with a verbatim path
    // (`\\?\C:\…`) on Windows while the manifest carries the plain one
    // (`C:\…`), and a verbatim prefix is not the same component as a disk
    // prefix, so a file inside the workspace read as being outside it.
    match (std::fs::canonicalize(path), std::fs::canonicalize(root)) {
        (Ok(path), Ok(root)) => path.starts_with(&root),
        // One of them is not on disk (yet): the lexical check is all there is,
        // and it is the same spelling on both sides.
        _ => match (normalize_path(path), normalize_path(root)) {
            (Ok(normalized_path), Ok(normalized_root)) => {
                normalized_path.starts_with(&normalized_root)
            }
            _ => false,
        },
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
        .ok_or_else(|| {
            // Local surfaces advertise no workspace root, so a path cannot be
            // resolved there. Name the way out instead of leaving the model to
            // guess between three spellings of the same argument.
            anyhow::anyhow!(
                "image_analysis has no workspace root to resolve a path against in this \
                 runtime; use file_id with an image the user uploaded"
            )
        })?;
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

/// Same wall as an uploaded attachment: at 36 MiB the base64 the provider
/// receives is already past what an API accepts, so a workspace image that big
/// is refused here with the number in the message instead of a provider 400.
const MAX_IMAGE_ANALYSIS_BYTES: u64 = 36 * 1024 * 1024;

/// Mime type for the formats a workspace image may use. Deliberately narrower
/// than `is_image_mime`: a path is read off disk and re-encoded for the
/// provider, which takes raster formats only — an attachment keeps whatever
/// format it arrived in.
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

    let workspace_path = input.workspace_path().ok_or_else(|| {
        anyhow::anyhow!("image_analysis requires either path, image_path or file_id")
    })?;

    let candidate = PathBuf::from(workspace_path);
    let path = if candidate.is_absolute() {
        candidate
    } else {
        manifest.workspace_root.join(candidate)
    };
    // The format is checked before the file is touched: a PDF or a `.md` is a
    // model mistake, and saying so with the name beats a decode error.
    let mime_type = infer_mime_from_path(&path).ok_or_else(|| {
        anyhow::anyhow!(
            "image_analysis can only read an image (png, jpg, jpeg, webp, gif); '{}' is not one. \
             Render it first (e.g. `pdftoppm -png -r 150 in.pdf out`) and pass the PNG.",
            workspace_path
        )
    })?;
    let path = std::fs::canonicalize(&path)
        .with_context(|| format!("image file not found: {}", path.display()))?;
    if !path_is_within(&path, &manifest.workspace_root) {
        return Err(anyhow::anyhow!(
            "image_analysis path must stay within the current session workspace"
        ));
    }
    let size = tokio::fs::metadata(&path)
        .await
        .map(|meta| meta.len())
        .unwrap_or_default();
    if size > MAX_IMAGE_ANALYSIS_BYTES {
        return Err(anyhow::anyhow!(
            "image_analysis: '{}' is {:.1} MiB, over the {} MiB limit an image may \
             have here (the same as an attachment). Downscale it, or crop the page \
             you care about, before looking at it.",
            path.display(),
            size as f64 / 1_048_576.0,
            MAX_IMAGE_ANALYSIS_BYTES / 1_048_576
        ));
    }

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
        // One-shot, and it says so: a helper that describes an image is not
        // the conversation's next turn and must not take the slot its cache
        // lives in (lote 140).
        slot_call_kind: blazer_common::llm::CallKind::Aux,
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
            StreamEvent::ToolCalls(_) | StreamEvent::ToolCallDelta { .. } => {}
            // One-shot helper call: the description is the product, and there is
            // no next turn to replay reasoning into.
            // The cache split rides the main turn's bill, not this helper's.
            StreamEvent::Reasoning(_)
            | StreamEvent::Usage(_)
            | StreamEvent::CacheUsage { .. }
            | StreamEvent::CacheDiagnostics(_) => {}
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
    use blazer_common::llm::LlmHealth;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    /// Stands in for the vision provider: keeps the request it was handed and
    /// answers a fixed line, so the tests can assert what `image_analysis`
    /// actually sent without a model in the loop.
    struct RecordingVision {
        seen: Arc<Mutex<Option<ChatInput>>>,
        reply: &'static str,
    }

    impl LlmProvider for RecordingVision {
        fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".to_string(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            input: ChatInput,
            _cancel: CancellationToken,
        ) -> tokio::sync::mpsc::Receiver<StreamEvent> {
            *self.seen.lock().unwrap() = Some(input);
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let reply = self.reply;
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamEvent::Token {
                        content: reply.into(),
                    })
                    .await;
                let _ = tx
                    .send(StreamEvent::Done {
                        tokens_predicted: 0,
                        tokens_evaluated: 0,
                        duration_ms: 0,
                        finish_reason: None,
                    })
                    .await;
            });
            rx
        }
    }

    /// A workspace on disk plus the manifest the host advertises for it, shaped
    /// like the server's (the runner case is the same, rooted at
    /// `/workspaces/<id>`, which the server sees mounted).
    fn workspace() -> (tempfile::TempDir, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("session");
        std::fs::create_dir_all(root.join("scratch")).unwrap();
        std::fs::write(root.join("scratch/pagina-1.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        let manifest = serde_json::json!({
            "workspace": {
                "root": root,
                "attachmentsDir": root.join("attachments"),
            }
        })
        .to_string();
        (dir, root, manifest)
    }

    fn runtime() -> (Arc<Mutex<Option<ChatInput>>>, ImageAnalysisRuntime) {
        let seen = Arc::new(Mutex::new(None));
        let runtime = ImageAnalysisRuntime {
            provider: Arc::new(RecordingVision {
                seen: Arc::clone(&seen),
                reply: "Un gráfico de barras con cuatro series.",
            }),
            provider_label: "vision-test".to_string(),
            model_name: None,
        };
        (seen, runtime)
    }

    /// The images the provider was actually handed, so the assertions read as
    /// "the right picture reached the model" instead of digging through the
    /// request every time.
    fn sent_images(seen: &Arc<Mutex<Option<ChatInput>>>) -> Vec<ImageAttachment> {
        seen.lock()
            .unwrap()
            .clone()
            .expect("the provider was called")
            .messages
            .into_iter()
            .flat_map(|message| message.images)
            .collect()
    }

    /// Windows only: the two spellings of one file are the same file.
    ///
    /// `resolve_image` canonicalizes the picture and the manifest carries the
    /// plain root, so on Windows the check compared `\\?\C:\…` with `C:\…` and
    /// answered "outside the workspace" for every image the session owns —
    /// four tests red on the 06-12 run, and no way to look at a picture at all.
    #[cfg(windows)]
    #[test]
    fn a_canonical_picture_inside_a_plain_root_is_inside_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("session");
        std::fs::create_dir_all(root.join("scratch")).unwrap();
        let picture = root.join("scratch/pagina-1.png");
        std::fs::write(&picture, b"\x89PNG\r\n\x1a\n").unwrap();

        let canonical = std::fs::canonicalize(&picture).unwrap();
        assert_ne!(
            canonical, picture,
            "the fixture only means something when canonicalize adds its prefix"
        );
        assert!(
            path_is_within(&canonical, &root),
            "{} is inside {}",
            canonical.display(),
            root.display()
        );
    }

    #[test]
    fn path_within_rejects_escape() {
        let root = PathBuf::from("/tmp/workspace");
        let inside = PathBuf::from("/tmp/workspace/attachments/image.png");
        let outside = PathBuf::from("/tmp/workspace/../secret.png");

        assert!(path_is_within(&inside, &root));
        assert!(!path_is_within(&outside, &root));
    }

    #[tokio::test]
    async fn analyze_still_reads_an_image_the_user_uploaded_by_file_id() {
        // The spelling the schema has always advertised. It never reached the
        // struct: `rename_all = "camelCase"` wanted `fileId`, so this call ended
        // in «requires either image_path or file_id» with the id right there.
        let (_dir, root, manifest) = workspace();
        let attachments = root.join("attachments");
        std::fs::create_dir_all(&attachments).unwrap();
        let image = attachments.join("captura.png");
        std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(
            attachments.join("att-7.json"),
            // camelCase, exactly as the server writes the record.
            serde_json::json!({
                "id": "att-7",
                "originalName": "captura.png",
                "absolutePath": image,
                "mimeType": "image/png",
                "kind": "image",
            })
            .to_string(),
        )
        .unwrap();
        let (seen, runtime) = runtime();

        let out = analyze(
            &serde_json::json!({ "file_id": "att-7", "prompt": "lee" }),
            Some(&manifest),
            Some(&runtime),
        )
        .await
        .expect("an uploaded image must still be analysable by file_id");

        let images = sent_images(&seen);
        assert_eq!(images.len(), 1, "{out}");
        assert_eq!(images[0].mime_type, "image/png");
        assert!(out.contains("captura.png"), "{out}");
    }

    #[tokio::test]
    async fn analyze_looks_at_an_image_the_agent_generated_in_its_workspace() {
        // Session 551fc2a6: the model rendered its own PDF to PNG and had no way
        // to see the result — `file_id` only covers what the user uploaded.
        let (_dir, root, manifest) = workspace();
        let (seen, runtime) = runtime();

        let out = analyze(
            &serde_json::json!({ "path": "scratch/pagina-1.png", "prompt": "¿Qué se ve?" }),
            Some(&manifest),
            Some(&runtime),
        )
        .await
        .expect("a workspace image must be analysable");

        let images = sent_images(&seen);
        assert_eq!(images.len(), 1, "exactly the image under review: {out}");
        assert_eq!(images[0].mime_type, "image/png");
        assert_eq!(
            PathBuf::from(&images[0].path),
            std::fs::canonicalize(root.join("scratch/pagina-1.png")).unwrap(),
            "the provider must get the file itself, not the relative spelling"
        );
        assert!(out.contains("pagina-1.png"), "{out}");
        assert!(
            out.contains("Un gráfico de barras"),
            "the analysis must come back to the model: {out}"
        );
    }

    #[tokio::test]
    async fn analyze_accepts_the_older_image_path_spelling_too() {
        let (_dir, _root, manifest) = workspace();
        let (seen, runtime) = runtime();

        analyze(
            &serde_json::json!({ "image_path": "scratch/pagina-1.png", "prompt": "lee" }),
            Some(&manifest),
            Some(&runtime),
        )
        .await
        .expect("`image_path` keeps working");

        assert_eq!(sent_images(&seen).len(), 1);
    }

    #[tokio::test]
    async fn analyze_refuses_a_path_outside_the_workspace() {
        let (dir, root, manifest) = workspace();
        // A real file one level up: the jail, not a missing file, must stop it.
        std::fs::write(dir.path().join("secreto.png"), b"\x89PNG").unwrap();
        let (seen, runtime) = runtime();

        let err = analyze(
            &serde_json::json!({ "path": "../secreto.png", "prompt": "mira esto" }),
            Some(&manifest),
            Some(&runtime),
        )
        .await
        .expect_err("a path outside the workspace must be rejected");
        assert!(
            err.to_string().contains("workspace"),
            "the error must name the rule it broke: {err}"
        );
        assert!(seen.lock().unwrap().is_none(), "nothing may be sent: {err}");
        assert!(root.join("scratch/pagina-1.png").exists());
    }

    #[tokio::test]
    async fn analyze_refuses_a_workspace_file_that_is_not_an_image() {
        let (_dir, root, manifest) = workspace();
        std::fs::write(root.join("scratch/informe.pdf"), b"%PDF-1.7").unwrap();
        // Bitmap and SVG are what attachments still accept, but a workspace path
        // is read straight off disk and re-encoded for the provider, which only
        // takes raster formats.
        std::fs::write(root.join("scratch/grafico.bmp"), b"BM").unwrap();
        std::fs::write(root.join("scratch/logo.svg"), b"<svg/>").unwrap();
        let (seen, runtime) = runtime();

        for name in [
            "scratch/informe.pdf",
            "scratch/grafico.bmp",
            "scratch/logo.svg",
        ] {
            let err = analyze(
                &serde_json::json!({ "path": name, "prompt": "mira esto" }),
                Some(&manifest),
                Some(&runtime),
            )
            .await
            .expect_err("{name} is not an analysable image");
            let msg = err.to_string();
            assert!(msg.contains("image"), "{name}: {msg}");
            assert!(
                msg.contains(name),
                "{name}: the error must name the file it refused, so the model \
                 can render it to PNG and try again: {msg}"
            );
        }
        assert!(seen.lock().unwrap().is_none(), "nothing may be sent");
    }

    #[tokio::test]
    async fn analyze_refuses_an_image_over_the_attachment_size_cap() {
        // Same wall as an attachment: 36 MiB is where the base64 the provider
        // receives already blows past what an API accepts. Refuse here, with the
        // number in the message, instead of a provider-side 400.
        let (_dir, root, manifest) = workspace();
        let big = root.join("scratch/enorme.png");
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_IMAGE_ANALYSIS_BYTES + 1).unwrap();
        drop(file);
        let (_seen, runtime) = runtime();

        let err = analyze(
            &serde_json::json!({ "path": "scratch/enorme.png", "prompt": "mira esto" }),
            Some(&manifest),
            Some(&runtime),
        )
        .await
        .expect_err("an oversized image must be rejected");
        assert!(err.to_string().contains("36"), "{err}");
    }

    #[tokio::test]
    async fn analyze_says_so_when_there_is_no_workspace_to_read_from() {
        // Local surface: the manifest carries no workspace root, so a path
        // cannot be resolved. The model must learn that, and that an uploaded
        // image still works.
        let (seen, runtime) = runtime();
        let manifest = serde_json::json!({ "workspace": { "sessionBound": true } }).to_string();

        let err = analyze(
            &serde_json::json!({ "path": "scratch/pagina-1.png", "prompt": "mira esto" }),
            Some(&manifest),
            Some(&runtime),
        )
        .await
        .expect_err("no workspace root means no path to read");
        let msg = err.to_string();
        assert!(msg.contains("workspace root"), "{msg}");
        assert!(msg.contains("file_id"), "{msg}");
        assert!(seen.lock().unwrap().is_none(), "nothing may be sent");
    }
}
