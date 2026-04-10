use std::path::PathBuf;

use codex_common::{load_all_memory_files, ClientSurface, MemoryScope, PromptWorkload};
use serde_json::{json, Value};

use crate::backend::BackendProviderHandle;
use crate::config::Config;
use crate::files::{
    artifacts_dir, attachments_dir, current_workspace_id, logs_dir, scratch_dir,
    session_workspace_dir, workspace_memory_dir, workspace_root_dir,
};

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
    let workspace_id = current_workspace_id();
    let workspace = session_id.map(|sid| {
        let storage_root = PathBuf::from(&config.storage.worktrees_dir);
        let root = session_workspace_dir(&storage_root, sid);
        json!({
            "workspaceId": workspace_id,
            "sessionId": sid,
            "sessionBound": true,
            "workspaceRoot": workspace_root_dir(&storage_root).display().to_string(),
            "root": root.display().to_string(),
            "attachmentsDir": attachments_dir(&storage_root, sid).display().to_string(),
            "artifactsDir": artifacts_dir(&storage_root, sid).display().to_string(),
            "scratchDir": scratch_dir(&storage_root, sid).display().to_string(),
            "logsDir": logs_dir(&storage_root, sid).display().to_string(),
            "memoryDir": workspace_memory_dir(&storage_root).display().to_string(),
            "preferredGenerationDir": artifacts_dir(&storage_root, sid).display().to_string(),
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
        "summary": {
            "executionMode": "server",
            "surface": surface.as_str(),
            "workload": workload.as_str(),
            "provider": backend.config.display_name(&backend.id),
            "model": backend.config.model_name,
            "workspaceId": workspace_id,
            "hasSessionWorkspace": session_id.is_some(),
            "callForDetails": "Call host_capabilities(topic) with one of: workspace, attachments, artifacts, memory, multimodal, backend, policy, tool_profiles"
        },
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
            "workspaceId": workspace_id,
            "sessionId": Value::Null,
            "sessionBound": false,
            "workspaceRoot": workspace_root_dir(&PathBuf::from(&config.storage.worktrees_dir)).display().to_string(),
            "root": Value::Null,
            "attachmentsDir": Value::Null,
            "artifactsDir": Value::Null,
            "scratchDir": Value::Null,
            "logsDir": Value::Null,
            "memoryDir": workspace_memory_dir(&PathBuf::from(&config.storage.worktrees_dir)).display().to_string(),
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
        "multimodal": {
            "imageInput": backend.config.vision_supported,
            "audioInput": false,
            "videoInput": false,
            "notes": [
                "Image understanding depends on the active backend model supporting vision.",
                "Audio and video ingestion are not wired yet; files can still be stored in attachments for later host-side processing."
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
        "tool_profiles": {
            "summary": [
                "docs_lab: document inspection and conversion workflows",
                "python_lab: script-driven data/report generation",
                "cad_lab: reserved for future STEP/STL/3MF/CAD tooling",
            ],
            "notes": [
                "Profiles are conceptual server environments; they are not isolated containers yet.",
                "Today the host offers per-session workspace folders plus normal file and shell tools."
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
