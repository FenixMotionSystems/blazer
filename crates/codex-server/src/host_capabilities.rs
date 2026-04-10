use std::path::PathBuf;

use codex_common::{load_all_memory_files, ClientSurface, MemoryScope, PromptWorkload};
use serde_json::{json, Value};

use crate::backend::BackendProviderHandle;
use crate::config::Config;
use crate::files::{artifacts_dir, attachments_dir, session_workspace_dir};

fn memory_scope_label(scope: MemoryScope) -> &'static str {
    match scope {
        MemoryScope::Managed => "managed",
        MemoryScope::User => "user",
        MemoryScope::Project => "project",
        MemoryScope::Local => "local",
    }
}

fn memory_title(content: &str, path: &std::path::Path) -> String {
    content
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("# ")
                .or_else(|| trimmed.strip_prefix("## "))
                .or_else(|| trimmed.strip_prefix("### "))
                .map(|title| title.trim().to_string())
                .filter(|title| !title.is_empty())
        })
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("memory")
                .replace(['_', '-'], " ")
        })
}

pub fn build_host_capabilities_manifest(
    config: &Config,
    backend: &BackendProviderHandle,
    surface: ClientSurface,
    workload: PromptWorkload,
    session_id: Option<&str>,
) -> Value {
    let cwd = std::env::current_dir().ok();
    let workspace = session_id.map(|sid| {
        let worktrees_dir = PathBuf::from(&config.storage.worktrees_dir);
        let root = session_workspace_dir(&worktrees_dir, sid);
        json!({
            "sessionId": sid,
            "sessionBound": true,
            "root": root.display().to_string(),
            "attachmentsDir": attachments_dir(&worktrees_dir, sid).display().to_string(),
            "artifactsDir": artifacts_dir(&worktrees_dir, sid).display().to_string(),
            "preferredGenerationDir": artifacts_dir(&worktrees_dir, sid).display().to_string(),
            "projectRoot": cwd.as_ref().map(|path| path.display().to_string()),
        })
    });

    let memory_files = load_all_memory_files(cwd.as_deref())
        .into_iter()
        .map(|file| {
            json!({
                "title": memory_title(&file.content, &file.path),
                "path": file.path.display().to_string(),
                "scope": memory_scope_label(file.scope),
                "memoryType": file.frontmatter.memory_type,
                "priority": file.frontmatter.priority,
            })
        })
        .collect::<Vec<_>>();

    json!({
        "schema": "blazer.host_capabilities/v1",
        "runtime": {
            "executionMode": "server",
            "surface": surface.as_str(),
            "workload": workload.as_str(),
            "assistantName": config.agent.assistant_name,
            "isolationMode": "advisory_workspace",
        },
        "backend": {
            "providerId": backend.id,
            "providerKind": backend.config.provider,
            "providerLabel": backend.config.display_name(&backend.id),
            "baseUrl": backend.config.base_url,
            "model": backend.config.model_name,
            "contextSize": backend.config.context_size,
            "visionSupported": backend.config.vision_supported,
            "allowOutboundApi": config.backend.allow_outbound_api,
        },
        "workspace": workspace.unwrap_or_else(|| json!({
            "sessionId": Value::Null,
            "sessionBound": false,
            "root": Value::Null,
            "attachmentsDir": Value::Null,
            "artifactsDir": Value::Null,
            "preferredGenerationDir": Value::Null,
            "projectRoot": cwd.as_ref().map(|path| path.display().to_string()),
        })),
        "attachments": {
            "supported": {
                "text": true,
                "code": true,
                "markdown": true,
                "spreadsheet": true,
                "docx": true,
                "pdf": true,
                "image": backend.config.vision_supported,
                "audio": false,
                "video": false,
            },
            "parsers": {
                "text": "inline preview",
                "code": "inline preview",
                "markdown": "inline preview",
                "spreadsheet": "text preview for text-like inputs",
                "docx": "basic text extraction",
                "pdf": "stored only; no native text extraction yet",
                "image": if backend.config.vision_supported { "can be sent to vision-capable models" } else { "stored only; active model is not vision-capable" },
                "audio": "not supported yet",
                "video": "not supported yet",
            },
            "notes": [
                "Uploaded files are stored per session and can be inspected with normal file tools using their absolute paths.",
                "When a message references uploaded attachments, the host injects attachment context automatically."
            ]
        },
        "artifacts": {
            "generationSupported": true,
            "downloadSupported": true,
            "notes": [
                "Generate outputs inside the session artifacts directory when creating files for the user.",
                "This host does not provide a VM or microVM yet; treat the session workspace as the preferred scratch area, not as hard isolation."
            ]
        },
        "memory": {
            "indexOnly": true,
            "strategy": "Titles and paths are discoverable here; read the underlying file on demand instead of assuming its contents.",
            "files": memory_files,
        },
        "policy": {
            "preferredScratchArea": "session artifacts directory",
            "hardIsolation": false,
            "notes": [
                "Do not claim sandbox or VM isolation unless the host_capabilities manifest says so.",
                "Prefer host_capabilities over assumptions whenever the task depends on uploads, artifacts, memory, multimodality, or server-only functions."
            ]
        }
    })
}

pub fn build_host_capabilities_prompt_hint(manifest: &Value) -> String {
    let workspace = manifest.get("workspace").unwrap_or(&Value::Null);
    let artifacts_dir = workspace
        .get("artifactsDir")
        .and_then(|value| value.as_str())
        .unwrap_or("not yet assigned");
    let attachments_dir = workspace
        .get("attachmentsDir")
        .and_then(|value| value.as_str())
        .unwrap_or("not yet assigned");
    let provider = manifest
        .get("backend")
        .and_then(|value| value.get("providerLabel"))
        .and_then(|value| value.as_str())
        .unwrap_or("server backend");
    let model = manifest
        .get("backend")
        .and_then(|value| value.get("model"))
        .and_then(|value| value.as_str())
        .unwrap_or("unspecified");

    format!(
        "This run is server-managed. If you need exact host details, call host_capabilities(topic?: str).\nActive backend: {} / {}.\nPreferred generated-file area: {}.\nUploaded inputs for this session live under: {}.\nDo not assume VM-grade isolation unless host_capabilities explicitly says so.",
        provider, model, artifacts_dir, attachments_dir
    )
}
