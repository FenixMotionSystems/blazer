use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use axum::extract::multipart::Field;
use axum::extract::Multipart;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use blazer_core::workspace_id_from_path;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;
use zip::ZipArchive;

/// Upper bound (in chars) on how much extracted document text we inline directly
/// into the attachment context note for the model. Beyond this we truncate and
/// point the model at `workspace_put_attachment` to pull the full file.
const ATTACHMENT_TEXT_INJECTION_CAP: usize = 12_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionFileKind {
    Image,
    Audio,
    Video,
    Pdf,
    Docx,
    Spreadsheet,
    Presentation,
    Markdown,
    Code,
    Text,
    Binary,
}

impl SessionFileKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Spreadsheet => "spreadsheet",
            Self::Presentation => "presentation",
            Self::Markdown => "markdown",
            Self::Code => "code",
            Self::Text => "text",
            Self::Binary => "binary",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFileRecord {
    pub id: String,
    pub session_id: String,
    pub original_name: String,
    pub stored_name: String,
    pub relative_path: String,
    pub absolute_path: String,
    pub mime_type: String,
    pub kind: String,
    pub size_bytes: u64,
    pub created_at: String,
    pub text_preview: Option<String>,
    pub parse_status: String,
    /// SHA-256 of the file's bytes, used to recognise a re-upload of the same
    /// content within a session and reuse the existing record instead of storing
    /// (and re-extracting) a duplicate. Absent on records written before this
    /// existed — those simply never dedupe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionArtifactRecord {
    pub id: String,
    #[serde(default)]
    pub session_id: String,
    pub original_name: String,
    pub stored_name: String,
    pub relative_path: String,
    pub absolute_path: String,
    pub mime_type: String,
    pub kind: String,
    pub size_bytes: u64,
    pub created_at: String,
    pub text_preview: Option<String>,
    pub parse_status: String,
    pub label: Option<String>,
    pub source_path: Option<String>,
    pub publication_mode: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadResponse {
    pub files: Vec<SessionFileRecord>,
    pub workspace_id: String,
    pub workspace_root: String,
    pub workspace_dir: String,
    pub attachments_dir: String,
    pub artifacts_dir: String,
    pub scratch_dir: String,
    pub logs_dir: String,
}

pub fn current_workspace_id() -> String {
    std::env::current_dir()
        .ok()
        .map(|path| workspace_id_from_path(&path))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "server".to_string())
}

pub fn workspace_root_dir(base_dir: &Path) -> PathBuf {
    base_dir.join("workspaces").join(current_workspace_id())
}

/// Where a session's uploads live.
///
/// A session that belongs to a project gets its own pile under that project,
/// beside its `memory/`; a loose session keeps the shared workspace-level pile.
///
/// The isolation is real, not a view. The same document uploaded into two
/// projects is stored twice, on purpose: deleting a project then takes its
/// uploads with it without having to ask which other project still points at
/// them, and no project can lose a file because another one deleted it. A few
/// duplicated MB is a cheap price for that.
///
/// This used to be one global bucket for every session on the server, which
/// meant two projects listed each other's uploads through the attachment
/// catalogue.
pub fn project_assets_dir(base_dir: &Path, project: Option<&str>) -> PathBuf {
    match project.map(str::trim).filter(|slug| !slug.is_empty()) {
        // Same parent as `projects/<slug>/memory` (agentes::projects_root), so a
        // project keeps everything it owns under one root.
        Some(slug) => project_root_dir(base_dir, slug).join("assets"),
        None => workspace_root_dir(base_dir).join("assets"),
    }
}

/// One project's folder, caller-validated slug. The layout lives here only:
/// everything that needs a project path comes through this.
pub fn project_root_dir(base_dir: &Path, slug: &str) -> PathBuf {
    base_dir.join("projects").join(slug)
}

pub fn workspace_sessions_dir(base_dir: &Path) -> PathBuf {
    workspace_root_dir(base_dir).join("sessions")
}

pub fn session_workspace_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    workspace_sessions_dir(base_dir).join(session_id)
}

pub fn attachments_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_workspace_dir(base_dir, session_id).join("attachments")
}

pub fn artifacts_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_workspace_dir(base_dir, session_id).join("artifacts")
}

pub fn scratch_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_workspace_dir(base_dir, session_id).join("scratch")
}

pub fn logs_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_workspace_dir(base_dir, session_id).join("logs")
}

pub fn repo_worktree_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_workspace_dir(base_dir, session_id).join("repo")
}

pub fn workspace_memory_dir(base_dir: &Path) -> PathBuf {
    workspace_root_dir(base_dir).join("memory")
}

pub fn platform_memory_dir(base_dir: &Path, platform: &str) -> PathBuf {
    base_dir.join("memory").join("platforms").join(platform)
}

pub fn global_memory_dir(base_dir: &Path) -> PathBuf {
    base_dir.join("memory").join("global")
}

/// The path a client uses to fetch a stored asset, relative to the worktrees
/// root.
///
/// Derived from the directory the bytes actually went to — never rebuilt from a
/// literal. This used to be hardcoded as `workspaces/<id>/assets/<name>` in two
/// separate places; once uploads became project-scoped those strings pointed at
/// a file that is not there, and touching one site without the other would have
/// broken downloads silently for half the callers.
fn asset_relative_path(base_dir: &Path, file_path: &Path) -> String {
    let name = file_path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    file_path
        .parent()
        .and_then(|dir| dir.strip_prefix(base_dir).ok())
        .map(|dir| format!("{}/{}", dir.display(), name).replace('\\', "/"))
        .unwrap_or_else(|| format!("workspaces/{}/assets/{}", current_workspace_id(), name))
}

/// How many assets a migration pass moved, and how many it could not.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AssetMigrationReport {
    pub copied: usize,
    pub already_present: usize,
    pub left_shared: usize,
    pub failed: usize,
}

/// Give every pre-scoping upload a home in its project's pile.
///
/// Before uploads were scoped (cf609aff) everything landed in one shared pile.
/// A session that belongs to a project now lists only its project's pile, so
/// without this pass a user's existing attachments would silently vanish from
/// the catalogue on the first run after the upgrade — still openable by id
/// through the read fallback, but invisible, which is the same thing as gone
/// for anyone using the UI.
///
/// COPIES; never deletes. The shared pile keeps every record, because loose
/// sessions may still reference the same ids and because a migration that
/// destroys the only copy of a user's document has no acceptable failure mode.
/// The duplicated bytes are the price of the isolation decision, and they are
/// exactly what the design already accepted: a file used by two projects is
/// stored twice.
///
/// Idempotent: a record already present in the target pile is counted and
/// skipped, so this can run on every boot.
pub async fn migrate_shared_assets_into_projects(
    base_dir: &Path,
    sessions_dir: &Path,
) -> Result<AssetMigrationReport> {
    let mut report = AssetMigrationReport::default();

    let shared = project_assets_dir(base_dir, None);
    if !shared.exists() {
        return Ok(report);
    }

    let project_of: std::collections::HashMap<String, String> =
        blazer_core::load_session_index_in_dir(sessions_dir)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| {
                let slug = entry.project_dir?;
                let slug = slug.trim().to_string();
                // `project_dir` has three historical shapes: a real slug, an
                // empty/"." sentinel, and — from before projects existed — a
                // full filesystem path. Only the first is a project. Mirroring
                // what `project_scope_for_session` already does keeps a legacy
                // value meaning "no project" here too, instead of arriving at
                // the slug check and being counted as a failure: `failed` has to
                // mean something went wrong, or nobody will look at it when it
                // does.
                (!slug.is_empty() && crate::sync::is_safe_slug(&slug)).then_some((entry.id, slug))
            })
            .collect();

    let mut entries = fs::read_dir(&shared).await?;
    while let Some(entry) = entries.next_entry().await? {
        let meta_path = entry.path();
        if meta_path.extension().and_then(|v| v.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&meta_path).await else {
            report.failed += 1;
            continue;
        };
        let Ok(record) = serde_json::from_str::<SessionFileRecord>(&text) else {
            report.failed += 1;
            continue;
        };

        // No project means the shared pile is already the right home.
        let Some(slug) = project_of.get(&record.session_id) else {
            report.left_shared += 1;
            continue;
        };
        // A slug reaching a path join is validated first, whatever wrote the index.
        if !crate::sync::is_safe_slug(slug) {
            report.failed += 1;
            continue;
        }

        let target_dir = project_assets_dir(base_dir, Some(slug));
        let target_meta = target_dir.join(format!("{}.json", record.id));
        if target_meta.exists() {
            report.already_present += 1;
            continue;
        }
        if fs::create_dir_all(&target_dir).await.is_err() {
            report.failed += 1;
            continue;
        }

        // Bytes first: a record pointing at a file that is not there yet is a
        // broken attachment, while an orphan blob is only wasted space.
        let source_blob = shared.join(&record.stored_name);
        let target_blob = target_dir.join(&record.stored_name);
        if source_blob.exists() && fs::copy(&source_blob, &target_blob).await.is_err() {
            report.failed += 1;
            continue;
        }

        // The OCR sidecar rides along, or the next read re-runs OCR for nothing.
        let source_sidecar = source_blob.with_extension("ocr.md");
        if source_sidecar.exists() {
            let _ = fs::copy(&source_sidecar, target_blob.with_extension("ocr.md")).await;
        }

        let moved = SessionFileRecord {
            relative_path: asset_relative_path(base_dir, &target_blob),
            absolute_path: target_blob.display().to_string(),
            ..record
        };
        let written = match serde_json::to_string_pretty(&moved) {
            Ok(json) => fs::write(&target_meta, json).await.is_ok(),
            Err(_) => false,
        };
        if written {
            report.copied += 1;
        } else {
            report.failed += 1;
        }
    }

    Ok(report)
}

/// What the manager shows for one project without expanding it.
///
/// Size, not just counts. The screen exists so someone can free disk, and
/// "10 artefactos" says nothing about that — ten can be 500 MB and forty can be
/// 2 MB. Counts stay as the secondary breakdown.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAssetSummary {
    pub slug: String,
    pub file_count: usize,
    pub artifact_count: usize,
    pub size_bytes: u64,
    /// Newest `created_at` in the group, so the row can compete for position in
    /// a list sorted by recency instead of sinking to the bottom forever.
    pub newest_at: Option<String>,
}

/// Every session that belongs to a project, from the session index.
fn sessions_of_project(sessions_dir: &Path, slug: &str) -> Vec<String> {
    blazer_core::load_session_index_in_dir(sessions_dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.project_dir.as_deref().map(str::trim) == Some(slug))
        .map(|entry| entry.id)
        .collect()
}

/// Uploads live in one pile per scope; artifacts live per session. Collecting a
/// project's artifacts therefore means walking its sessions — there is no
/// per-project artifact directory, and inventing one would be a fourth tree for
/// the same slug.
pub async fn collect_project_assets(
    base_dir: &Path,
    sessions_dir: &Path,
    slug: &str,
) -> Result<(Vec<SessionFileRecord>, Vec<SessionArtifactRecord>)> {
    if !crate::sync::is_safe_slug(slug) {
        anyhow::bail!("invalid project slug: {slug}");
    }

    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let pile = project_assets_dir(base_dir, Some(slug));
    if pile.exists() {
        let mut entries = fs::read_dir(&pile).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path.extension().and_then(|v| v.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path).await {
                if let Ok(record) = serde_json::from_str::<SessionFileRecord>(&text) {
                    if seen.insert(record.id.clone()) {
                        files.push(record);
                    }
                }
            }
        }
    }

    let mut artifacts = Vec::new();
    for session_id in sessions_of_project(sessions_dir, slug) {
        if let Ok(mut found) = list_session_artifacts(base_dir, &session_id).await {
            artifacts.append(&mut found);
        }
    }

    Ok((files, artifacts))
}

/// One collapsed row per project, for the global view.
pub async fn summarise_projects(
    base_dir: &Path,
    sessions_dir: &Path,
) -> Result<Vec<ProjectAssetSummary>> {
    let projects_root = base_dir.join("projects");
    if !projects_root.exists() {
        return Ok(Vec::new());
    }

    let mut summaries = Vec::new();
    let mut entries = fs::read_dir(&projects_root).await?;
    while let Some(entry) = entries.next_entry().await? {
        if !entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(slug) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !crate::sync::is_safe_slug(&slug) {
            continue;
        }

        let (files, artifacts) = collect_project_assets(base_dir, sessions_dir, &slug).await?;
        let size_bytes = files.iter().map(|f| f.size_bytes).sum::<u64>()
            + artifacts.iter().map(|a| a.size_bytes).sum::<u64>();
        let newest_at = files
            .iter()
            .map(|f| f.created_at.clone())
            .chain(artifacts.iter().map(|a| a.created_at.clone()))
            .max();

        // A project with nothing in it is not a row worth showing.
        if files.is_empty() && artifacts.is_empty() {
            continue;
        }
        summaries.push(ProjectAssetSummary {
            slug,
            file_count: files.len(),
            artifact_count: artifacts.len(),
            size_bytes,
            newest_at,
        });
    }

    summaries.sort_by(|a, b| b.newest_at.cmp(&a.newest_at));
    Ok(summaries)
}

/// The loose pile: uploads from sessions with no project.
pub async fn collect_shared_assets(base_dir: &Path) -> Result<Vec<SessionFileRecord>> {
    collect_pile(base_dir, None).await
}

/// Every upload in one scope's pile: the loose one (`None`) or a project's.
pub async fn collect_pile(
    base_dir: &Path,
    project: Option<&str>,
) -> Result<Vec<SessionFileRecord>> {
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let pile = project_assets_dir(base_dir, project);
    if !pile.exists() {
        return Ok(files);
    }
    let mut entries = fs::read_dir(&pile).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path.extension().and_then(|v| v.to_str()) != Some("json") {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&path).await {
            if let Ok(record) = serde_json::from_str::<SessionFileRecord>(&text) {
                if seen.insert(record.id.clone()) {
                    files.push(record);
                }
            }
        }
    }
    files.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(files)
}

/// One file in a chat's trail: a published artifact or an upload.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatAssetItem {
    pub id: String,
    pub session_id: String,
    pub name: String,
    pub stored_name: String,
    pub mime_type: String,
    pub kind: String,
    pub size_bytes: u64,
    pub created_at: String,
    /// `model` for what the agent published (`artifact_publish`), `user` for
    /// something the person uploaded. The web badges the two differently:
    /// ChatGPT shows one list and does not tell them apart.
    pub origin: &'static str,
}

/// One conversation, with everything it has published or received.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatAssetGroup {
    pub session_id: String,
    pub title: String,
    /// The project the chat lives in, when it lives in one. The whole-library
    /// view lists loose chats and project chats in one list, and this is what
    /// tells the person which is which (03-12).
    #[serde(default)]
    pub project: Option<String>,
    pub size_bytes: u64,
    pub newest_at: Option<String>,
    pub items: Vec<ChatAssetItem>,
}

/// The loose chats' file trails, grouped by conversation.
///
/// `/api/assets` knew the shared pile and the projects but not the chats in
/// between: a chat with no project published artifacts and received uploads
/// that only showed up — the uploads — as anonymous rows, if at all. A project
/// is one row because drilling in is a click; a chat is one row because the
/// title is the only thing that tells two conversations apart.
pub async fn collect_chat_assets(
    base_dir: &Path,
    sessions_dir: &Path,
) -> Result<Vec<ChatAssetGroup>> {
    chat_asset_groups(base_dir, sessions_dir, Scope::Loose).await
}

/// Which conversations a listing walks.
#[derive(Clone, Copy)]
pub enum Scope<'a> {
    /// Every chat, whichever pile it draws from. The library view and the `@`
    /// picker want this one.
    All,
    /// Chats with no project, plus the shared pile.
    Loose,
    /// The chats of one project, plus that project's pile.
    Project(&'a str),
}

/// The same grouping for the chats that live inside one project (02-12).
///
/// Drilling into a project listed its uploads and its artifacts flat: every
/// conversation mixed, with no title in sight. A chat inside a project reads
/// like a loose one — a group with its own files — and the pile it draws its
/// uploads from is the project's.
pub async fn collect_project_chat_assets(
    base_dir: &Path,
    sessions_dir: &Path,
    slug: &str,
) -> Result<Vec<ChatAssetGroup>> {
    if !crate::sync::is_safe_slug(slug) {
        anyhow::bail!("invalid project slug: {slug}");
    }
    chat_asset_groups(base_dir, sessions_dir, Scope::Project(slug.trim())).await
}

/// Every conversation on this server that has something to its name, whatever
/// scope it lives in.
///
/// The library page asks for `Scope::All`: one library, not a pile per project,
/// a person picks by conversation and each group says which project it belongs
/// to. The `@` picker asks for the project the conversation is in (or
/// `Scope::Loose` when it is in none), because a mention is about the work in
/// front of you and what the other harnesses offer is exactly the project you
/// are in — «other projects» were a door nobody asked for (the maintainer, 04-12).
/// Reading is the only thing `Scope::All` crosses; picking something still
/// adopts it into the chat's own scope (see [`adopt_asset_as_attachment`]).
pub async fn collect_library_chats(
    base_dir: &Path,
    sessions_dir: &Path,
    scope: Scope<'_>,
) -> Result<Vec<ChatAssetGroup>> {
    chat_asset_groups(base_dir, sessions_dir, scope).await
}

/// Make an existing asset of the library a real attachment of `target_session`,
/// without uploading it again.
///
/// `origin` is `user` (an upload, found in the pile of its own scope) or
/// `model` (something an agent published, found in its chat's `artifacts/`).
/// The bytes are copied into the target chat's scope when they are not already
/// there, and deduplicated by content when they are, so picking the same thing
/// twice leaves one blob.
pub async fn adopt_asset_as_attachment(
    base_dir: &Path,
    sessions_dir: &Path,
    target_session: &str,
    target_project: Option<&str>,
    origin: &str,
    source_session: &str,
    item_id: &str,
) -> Result<SessionFileRecord> {
    for id in [target_session, source_session, item_id] {
        if !blazer_core::is_safe_session_id(id) {
            anyhow::bail!("invalid id: {id}");
        }
    }
    // The source's own scope, read from the index: an upload lives in the pile
    // of the project its chat belongs to, and guessing `None` would look in the
    // shared pile and call a real file missing.
    let source_project = project_of_session(sessions_dir, source_session);
    let (bytes, name, mime_type) = match origin {
        "user" => {
            let record =
                load_session_file(base_dir, source_session, source_project.as_deref(), item_id)
                    .await?;
            let bytes = fs::read(&record.absolute_path)
                .await
                .with_context(|| format!("cannot read {}", record.absolute_path))?;
            (bytes, record.original_name, record.mime_type)
        }
        "model" => {
            let record = load_session_artifact(base_dir, source_session, item_id).await?;
            let bytes = fs::read(&record.absolute_path)
                .await
                .with_context(|| format!("cannot read {}", record.absolute_path))?;
            let name = record
                .label
                .filter(|label| !label.trim().is_empty())
                .unwrap_or(record.original_name);
            (bytes, name, record.mime_type)
        }
        other => anyhow::bail!("unknown origin `{other}`: expected `user` or `model`"),
    };
    store_attachment_bytes(
        base_dir,
        target_session,
        target_project,
        &name,
        &mime_type,
        &bytes,
    )
    .await
}

/// The project a chat belongs to, according to the session index — never
/// inferred from a path.
fn project_of_session(sessions_dir: &Path, session_id: &str) -> Option<String> {
    blazer_core::load_session_index_in_dir(sessions_dir)
        .unwrap_or_default()
        .into_iter()
        .find(|entry| entry.id == session_id)
        .and_then(|entry| entry.project_dir)
        .map(|slug| slug.trim().to_string())
        .filter(|slug| !slug.is_empty() && crate::sync::is_safe_slug(slug))
}

/// Store `bytes` as an attachment of `session_id`, in the pile of its scope.
///
/// Content-addressed like an upload: the same bytes already in this pile become
/// a record for this session, not a second blob — which is what makes picking
/// the same library item twice free.
async fn store_attachment_bytes(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
    original_name: &str,
    mime_type: &str,
    bytes: &[u8],
) -> Result<SessionFileRecord> {
    let pile = project_assets_dir(base_dir, project);
    fs::create_dir_all(&pile).await?;
    let sha256 = sha256_hex(bytes);
    if let Some(existing) = find_by_content(&pile, &sha256, bytes.len() as u64).await {
        if existing.session_id == session_id {
            return Ok(existing);
        }
        let record = SessionFileRecord {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            created_at: Utc::now().to_rfc3339(),
            ..existing
        };
        fs::write(
            pile.join(format!("{}.json", record.id)),
            serde_json::to_string_pretty(&record)?,
        )
        .await?;
        return Ok(record);
    }

    let kind = classify_file_kind(original_name, mime_type);
    let file_id = Uuid::new_v4().to_string();
    let stored_name = format!("{}-{}", file_id, sanitize_filename(original_name));
    let file_path = pile.join(&stored_name);
    fs::write(&file_path, bytes).await?;
    let (text_preview, parse_status) = extract_preview(bytes, original_name, mime_type, &kind);
    let record = SessionFileRecord {
        id: file_id,
        session_id: session_id.to_string(),
        original_name: original_name.to_string(),
        stored_name,
        relative_path: asset_relative_path(base_dir, &file_path),
        absolute_path: file_path.display().to_string(),
        mime_type: mime_type.to_string(),
        kind: kind.as_str().to_string(),
        size_bytes: bytes.len() as u64,
        created_at: Utc::now().to_rfc3339(),
        text_preview,
        parse_status,
        content_sha256: Some(sha256),
    };
    fs::write(
        pile.join(format!("{}.json", record.id)),
        serde_json::to_string_pretty(&record)?,
    )
    .await?;
    Ok(record)
}

/// One group per conversation of this scope: the loose chats, the chats of one
/// project, or all of them. Each group carries the project it belongs to, so a
/// caller that walks every scope still knows where a chat lives.
///
/// Only top-level sessions: a subagent's artifacts belong to the chat that
/// spawned it, and a session with no files is not a row.
async fn chat_asset_groups(
    base_dir: &Path,
    sessions_dir: &Path,
    scope: Scope<'_>,
) -> Result<Vec<ChatAssetGroup>> {
    let index = blazer_core::load_session_index_in_dir(sessions_dir).unwrap_or_default();
    // One pile read per scope, cached: `Scope::All` touches every project, and
    // re-reading a pile per chat would walk the same folder once per row.
    let mut piles: std::collections::HashMap<Option<String>, Vec<SessionFileRecord>> =
        std::collections::HashMap::new();

    let mut groups = Vec::new();
    for entry in index {
        let entry_project = entry
            .project_dir
            .as_deref()
            .map(str::trim)
            .filter(|slug| !slug.is_empty());
        // The conversation belongs to this scope or it does not.
        let belongs = match scope {
            Scope::All => true,
            Scope::Loose => entry_project.is_none(),
            Scope::Project(slug) => entry_project == Some(slug),
        };
        if !belongs {
            continue;
        }
        if entry.parent_session_id.is_some() || !blazer_core::is_safe_session_id(&entry.id) {
            continue;
        }
        let key = entry_project.map(ToOwned::to_owned);
        if !piles.contains_key(&key) {
            let loaded = collect_pile(base_dir, key.as_deref()).await.unwrap_or_default();
            piles.insert(key.clone(), loaded);
        }
        let uploads = &piles[&key];

        let mut items: Vec<ChatAssetItem> = Vec::new();
        for artifact in list_session_artifacts(base_dir, &entry.id)
            .await
            .unwrap_or_default()
        {
            items.push(ChatAssetItem {
                id: artifact.id,
                session_id: entry.id.clone(),
                // The same name the chat chip downloads under — the label with
                // exactly one extension at the end — because the web feeds this
                // straight into `a.download` (06-12).
                name: blazer_common::artifact_download_name(
                    artifact.label.as_deref(),
                    &artifact.original_name,
                ),
                stored_name: artifact.stored_name,
                mime_type: artifact.mime_type,
                kind: artifact.kind,
                size_bytes: artifact.size_bytes,
                created_at: artifact.created_at,
                origin: "model",
            });
        }
        for upload in uploads.iter().filter(|file| file.session_id == entry.id) {
            items.push(ChatAssetItem {
                id: upload.id.clone(),
                session_id: entry.id.clone(),
                name: upload.original_name.clone(),
                stored_name: upload.stored_name.clone(),
                mime_type: upload.mime_type.clone(),
                kind: upload.kind.clone(),
                size_bytes: upload.size_bytes,
                created_at: upload.created_at.clone(),
                origin: "user",
            });
        }

        if items.is_empty() {
            continue;
        }
        items.sort_by(|left, right| right.created_at.cmp(&left.created_at));
        let size_bytes = items.iter().map(|item| item.size_bytes).sum();
        let newest_at = items.first().map(|item| item.created_at.clone());
        groups.push(ChatAssetGroup {
            session_id: entry.id,
            title: entry.title.unwrap_or_default(),
            project: entry_project.map(ToOwned::to_owned),
            size_bytes,
            newest_at,
            items,
        });
    }

    groups.sort_by(|left, right| right.newest_at.cmp(&left.newest_at));
    Ok(groups)
}

/// What happened when a reference was dropped.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeleteOutcome {
    /// Sessions still pointing at the bytes after this delete.
    pub remaining_references: usize,
    /// Whether the bytes themselves were removed.
    pub blob_removed: bool,
}

/// Every record in a scope that points at the same bytes as `file_id`.
///
/// Deduplication gives each session its own record over one shared blob, so
/// "delete this file" is ambiguous until you know who else is holding it. This
/// is what the manager shows before asking for confirmation — a delete you
/// cannot see the consequences of is one people either avoid or regret.
pub async fn references_to_asset(
    base_dir: &Path,
    project: Option<&str>,
    file_id: &str,
) -> Result<Vec<SessionFileRecord>> {
    if !blazer_core::is_safe_session_id(file_id) {
        anyhow::bail!("invalid attachment id: {file_id}");
    }
    let pile = project_assets_dir(base_dir, project);
    let target = pile.join(format!("{}.json", file_id));
    let text = fs::read_to_string(&target)
        .await
        .with_context(|| format!("attachment not found: {}", target.display()))?;
    let record: SessionFileRecord = serde_json::from_str(&text)?;

    let mut sharing = Vec::new();
    let mut entries = fs::read_dir(&pile).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path.extension().and_then(|v| v.to_str()) != Some("json") {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&path).await {
            if let Ok(other) = serde_json::from_str::<SessionFileRecord>(&text) {
                if other.absolute_path == record.absolute_path {
                    sharing.push(other);
                }
            }
        }
    }
    Ok(sharing)
}

/// Drop one reference; remove the bytes only when it was the last one.
///
/// Without the last-reference rule, deleting from one session silently breaks
/// every other session still pointing at that blob — which is precisely why the
/// references were made explicit when dedup went cross-session.
pub async fn delete_asset_reference(
    base_dir: &Path,
    project: Option<&str>,
    file_id: &str,
) -> Result<DeleteOutcome> {
    let sharing = references_to_asset(base_dir, project, file_id).await?;
    let pile = project_assets_dir(base_dir, project);
    let meta_path = pile.join(format!("{}.json", file_id));

    let record: SessionFileRecord = serde_json::from_str(&fs::read_to_string(&meta_path).await?)?;
    fs::remove_file(&meta_path).await?;

    let remaining = sharing.iter().filter(|r| r.id != file_id).count();
    let mut blob_removed = false;
    if remaining == 0 {
        // The OCR sidecar goes with the bytes it describes, or it lingers as a
        // file nothing can ever open. The per-chunk cache is part of the same
        // document and goes with it.
        let blob = Path::new(&record.absolute_path);
        let _ = fs::remove_file(blob.with_extension("ocr.md")).await;
        remove_chunk_sidecars(blob).await;
        blob_removed = fs::remove_file(blob).await.is_ok();
    }

    Ok(DeleteOutcome {
        remaining_references: remaining,
        blob_removed,
    })
}

/// Remove every `<blob>.chunk-<start>-<end>.md` beside `blob`.
///
/// Best effort by design: a cache that outlives its document costs disk, and
/// failing the user's delete over it would be worse. `sweep_orphan_assets`
/// catches whatever is missed here.
async fn remove_chunk_sidecars(blob: &Path) {
    let (Some(dir), Some(name)) = (
        blob.parent(),
        blob.file_name().and_then(|name| name.to_str()),
    ) else {
        return;
    };
    let prefix = format!("{name}.chunk-");
    let Ok(mut entries) = fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Some(entry_name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if entry_name.starts_with(&prefix) && entry_name.ends_with(".md") {
            let _ = fs::remove_file(entry.path()).await;
        }
    }
}

/// Bytes in a pile that no record points at any more.
///
/// A content-addressed store without a sweep accumulates invisible rubbish: if
/// the last reference is dropped and removing the blob fails halfway, nothing
/// else will ever look at that file again. Returns what it removed rather than
/// logging quietly, so the manager can say so.
///
/// Test-only: nothing in the server calls the sweep yet.
#[cfg(test)]
pub async fn sweep_orphan_assets(base_dir: &Path, project: Option<&str>) -> Result<Vec<String>> {
    let pile = project_assets_dir(base_dir, project);
    if !pile.exists() {
        return Ok(Vec::new());
    }

    let mut referenced = std::collections::HashSet::new();
    let mut entries = fs::read_dir(&pile).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path.extension().and_then(|v| v.to_str()) != Some("json") {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&path).await {
            if let Ok(record) = serde_json::from_str::<SessionFileRecord>(&text) {
                referenced.insert(record.stored_name);
            }
        }
    }

    let mut removed = Vec::new();
    let mut entries = fs::read_dir(&pile).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
            continue;
        };
        // Records and their sidecars are not orphans; only the bytes are swept.
        if name.ends_with(".json") || name.ends_with(".ocr.md") {
            continue;
        }
        // A chunk cache belongs to the blob its name starts with
        // (`<blob>.chunk-<start>-<end>.md`). Taking the whole name as the owner
        // made every chunk look orphaned, so the sweep deleted the very thing
        // that makes a second upload instant.
        let owner = name.split_once(".chunk-").map(|(owner, _)| owner).unwrap_or(name);
        if !referenced.contains(owner) && fs::remove_file(&path).await.is_ok() {
            removed.push(name.to_string());
        }
    }
    Ok(removed)
}

pub async fn ensure_session_workspace(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
) -> Result<PathBuf> {
    // session_id reaches here from the upload endpoint's URL path param; reject
    // traversal before it is joined onto base_dir and used for file writes.
    if !blazer_core::is_safe_session_id(session_id) {
        anyhow::bail!("invalid session id: {session_id}");
    }
    let root = session_workspace_dir(base_dir, session_id);
    fs::create_dir_all(root.join("attachments")).await?;
    fs::create_dir_all(root.join("artifacts")).await?;
    fs::create_dir_all(root.join("scratch")).await?;
    fs::create_dir_all(root.join("logs")).await?;
    fs::create_dir_all(workspace_memory_dir(base_dir)).await?;
    fs::create_dir_all(global_memory_dir(base_dir)).await?;
    fs::create_dir_all(project_assets_dir(base_dir, project)).await?;
    Ok(root)
}

pub async fn save_uploads(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
    mut multipart: Multipart,
) -> Result<UploadResponse> {
    let workspace_dir = ensure_session_workspace(base_dir, session_id, project).await?;
    let attach_dir = project_assets_dir(base_dir, project);
    let mut files = Vec::new();

    while let Some(field) = multipart.next_field().await? {
        if field.name() != Some("file") {
            continue;
        }
        files.push(save_field(base_dir, &attach_dir, session_id, field).await?);
    }

    Ok(UploadResponse {
        files,
        workspace_id: current_workspace_id(),
        workspace_root: workspace_root_dir(base_dir).display().to_string(),
        workspace_dir: workspace_dir.display().to_string(),
        attachments_dir: attach_dir.display().to_string(),
        artifacts_dir: artifacts_dir(base_dir, session_id).display().to_string(),
        scratch_dir: scratch_dir(base_dir, session_id).display().to_string(),
        logs_dir: logs_dir(base_dir, session_id).display().to_string(),
    })
}

pub async fn save_base64_uploads(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
    attachments: Vec<String>,
) -> Result<UploadResponse> {
    let workspace_dir = ensure_session_workspace(base_dir, session_id, project).await?;
    let attach_dir = project_assets_dir(base_dir, project);
    let mut files = Vec::new();

    for data_url in attachments {
        files.push(save_base64_item(base_dir, &attach_dir, session_id, &data_url).await?);
    }

    Ok(UploadResponse {
        files,
        workspace_id: current_workspace_id(),
        workspace_root: workspace_root_dir(base_dir).display().to_string(),
        workspace_dir: workspace_dir.display().to_string(),
        attachments_dir: attach_dir.display().to_string(),
        artifacts_dir: artifacts_dir(base_dir, session_id).display().to_string(),
        scratch_dir: scratch_dir(base_dir, session_id).display().to_string(),
        logs_dir: logs_dir(base_dir, session_id).display().to_string(),
    })
}

async fn save_base64_item(
    base_dir: &Path,
    attachments_dir: &Path,
    session_id: &str,
    data_url: &str,
) -> Result<SessionFileRecord> {
    // Expected format: "data:<mime>;name=<filename>;base64,<data>"
    // Simplified regex-less parsing:
    let parts: Vec<&str> = data_url.splitn(2, ',').collect();
    if parts.len() < 2 {
        return Err(anyhow::anyhow!("Invalid data URL format"));
    }

    let header = parts[0];
    let base64_data = parts[1];

    let mime_type = header
        .split(';')
        .find(|s| s.starts_with("data:"))
        .map(|s| &s[5..])
        .unwrap_or("application/octet-stream");

    let original_name = header
        .split(';')
        .find(|s| s.starts_with("name="))
        .map(|s| &s[5..])
        .unwrap_or("upload.bin")
        .to_string();

    let bytes = B64.decode(base64_data)?;
    let kind = classify_file_kind(&original_name, mime_type);
    let file_id = Uuid::new_v4().to_string();
    let stored_name = format!("{}-{}", file_id, sanitize_filename(&original_name));
    let file_path = attachments_dir.join(&stored_name);

    let mut file = fs::File::create(&file_path).await?;
    file.write_all(&bytes).await?;
    file.flush().await?;

    let (text_preview, parse_status) = extract_preview(&bytes, &original_name, mime_type, &kind);
    let record = SessionFileRecord {
        id: file_id.clone(),
        session_id: session_id.to_string(),
        original_name,
        stored_name,
        relative_path: asset_relative_path(base_dir, &file_path),
        absolute_path: file_path.display().to_string(),
        mime_type: mime_type.to_string(),
        kind: kind.as_str().to_string(),
        size_bytes: bytes.len() as u64,
        created_at: Utc::now().to_rfc3339(),
        text_preview,
        parse_status,
        content_sha256: Some(sha256_hex(&bytes)),
    };

    let meta_path = attachments_dir.join(format!("{}.json", file_id));
    fs::write(&meta_path, serde_json::to_string_pretty(&record)?).await?;
    Ok(record)
}

pub async fn load_session_file(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
    file_id: &str,
) -> Result<SessionFileRecord> {
    // Both reach here from client input (attachment ids in WS messages / the
    // put-attachment tool). Reject traversal before joining onto the path —
    // attachments_dir does no sanitization.
    if !blazer_core::is_safe_session_id(session_id) {
        anyhow::bail!("invalid session id: {session_id}");
    }
    if !blazer_core::is_safe_session_id(file_id) {
        anyhow::bail!("invalid attachment id: {file_id}");
    }
    // Scope pile first, then the shared pile, then the session's own dir.
    //
    // The shared step is a READ fallback, deliberately not mirrored in
    // `list_session_files`. Everything uploaded before assets were scoped lives
    // in the shared pile, and sessions already reference those ids — opening one
    // must keep working. Listing is the opposite case: if a project's catalogue
    // also advertised the shared pile, every project would go on seeing every
    // other one's uploads, which is the leak this scoping exists to close. So a
    // file you already have a reference to still opens; nobody discovers new
    // ones across the boundary.
    let candidates = [
        project_assets_dir(base_dir, project).join(format!("{}.json", file_id)),
        project_assets_dir(base_dir, None).join(format!("{}.json", file_id)),
        attachments_dir(base_dir, session_id).join(format!("{}.json", file_id)),
    ];
    let path = candidates
        .iter()
        .find(|candidate| candidate.exists())
        .cloned()
        .unwrap_or_else(|| candidates[candidates.len() - 1].clone());
    let content = fs::read_to_string(&path)
        .await
        .with_context(|| format!("Attachment metadata not found: {}", path.display()))?;
    Ok(serde_json::from_str(&content)?)
}

/// The media a turn can produce and the web can show, by extension.
///
/// This is an allow-list on purpose: the route below hands bytes to a browser,
/// so a new extension has to be a decision taken here, never a pass-through.
pub fn generated_media_mime(path: &Path) -> Option<&'static str> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)?;
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "avif" => "image/avif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "m4v" => "video/x-m4v",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        _ => return None,
    })
}

/// Turn the path a generation tool reported (`path: assets/fenix.png`) into the
/// file on disk, or refuse.
///
/// The tool writes relative to the folder its turn runs in, which is the
/// session's own folder for a web chat and the project's (or its worktree) for
/// a session bound to one. All three are tried, and nothing else: the name
/// comes from the client, so it may not climb out with `..` and must survive
/// `canonicalize` inside the root it was resolved against — a symlink pointing
/// outside is the same escape as `..`.
///
/// An absolute path is accepted only when it lands inside one of those same
/// roots (lote 204): a generation tool reports what it wrote as an absolute
/// path, because the folder of its turn is not something the interface can
/// know, and the web asks for that same line. The containment check below is
/// what keeps it honest, so it is not a way out of the session.
pub fn resolve_session_media(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
    relative: &str,
) -> Result<PathBuf> {
    if !blazer_core::is_safe_session_id(session_id) {
        anyhow::bail!("invalid session id: {session_id}");
    }
    let requested = checked_media_request(relative)?;

    let mut roots = vec![session_workspace_dir(base_dir, session_id)];
    if let Some(slug) = project.map(str::trim).filter(|slug| !slug.is_empty()) {
        roots.push(project_root_dir(base_dir, slug));
    }
    roots.push(repo_worktree_dir(base_dir, session_id));

    for root in roots {
        if let Some(real) = resolve_under_root(&root, &requested) {
            return Ok(real);
        }
    }
    anyhow::bail!("no such generated file: {}", relative.trim())
}

/// The checks every media name must pass, whichever root it is resolved
/// against: the name comes from the client, so it may not climb out with
/// `..`, and it must be a kind a card can paint.
fn checked_media_request(relative: &str) -> Result<PathBuf> {
    let trimmed = relative.trim();
    if trimmed.is_empty() {
        anyhow::bail!("a media file is needed");
    }
    let requested = Path::new(trimmed);
    // Normal components only: no `..`, no root, no Windows prefix. An absolute
    // path is checked against the roots instead, below.
    if !requested.is_absolute()
        && !requested
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        anyhow::bail!("a media path may not leave the session: {trimmed}");
    }
    if generated_media_mime(requested).is_none() {
        anyhow::bail!("not a picture, a video or a sound: {trimmed}");
    }
    Ok(requested.to_path_buf())
}

/// The file a name points at under one root, if it really lands inside it.
/// `canonicalize` is what catches a symlink pointing out — the same escape
/// as `..`.
fn resolve_under_root(root: &Path, requested: &Path) -> Option<PathBuf> {
    let real_root = std::fs::canonicalize(root).ok()?;
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        root.join(requested)
    };
    let real = std::fs::canonicalize(candidate).ok()?;
    (real.starts_with(&real_root) && real.is_file()).then_some(real)
}

/// The runner workspace a web-chat turn runs in (lote 250): its volume is
/// shared into this container at the same path, so a generation's `path:`
/// line — relative to that folder — resolves here too. The workspace id is
/// not client input (it comes from the session's own binding), and is
/// validated all the same; the name is checked exactly as in the session's
/// own folders.
pub fn resolve_runner_media(
    workspaces_root: &Path,
    workspace_id: &str,
    relative: &str,
) -> Result<PathBuf> {
    if !blazer_core::is_safe_session_id(workspace_id) {
        anyhow::bail!("invalid workspace id: {workspace_id}");
    }
    let requested = checked_media_request(relative)?;
    let root = workspaces_root.join(workspace_id);
    if let Some(real) = resolve_under_root(&root, &requested) {
        return Ok(real);
    }
    anyhow::bail!("no such generated file: {}", relative.trim())
}

pub async fn list_session_files(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
) -> Result<Vec<SessionFileRecord>> {
    if !blazer_core::is_safe_session_id(session_id) {
        anyhow::bail!("invalid session id: {session_id}");
    }
    let mut files = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    // Only this scope's pile — no shared fallback here on purpose; see the note
    // in `load_session_file`. A loose session passes `None`, so for it this IS
    // the shared pile, which is the intended behaviour for work with no project.
    let project_dir = project_assets_dir(base_dir, project);
    if project_dir.exists() {
        let mut entries = fs::read_dir(&project_dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path).await {
                if let Ok(record) = serde_json::from_str::<SessionFileRecord>(&text) {
                    seen_ids.insert(record.id.clone());
                    files.push(record);
                }
            }
        }
    }

    let dir = attachments_dir(base_dir, session_id);
    if dir.exists() {
        let mut entries = fs::read_dir(&dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path).await {
                if let Ok(record) = serde_json::from_str::<SessionFileRecord>(&text) {
                    if !seen_ids.contains(&record.id) {
                        seen_ids.insert(record.id.clone());
                        files.push(record);
                    }
                }
            }
        }
    }

    files.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    Ok(files)
}

pub async fn publish_artifact(
    base_dir: &Path,
    session_id: &str,
    source_path: &str,
    label: Option<&str>,
    move_source: bool,
) -> Result<SessionArtifactRecord> {
    // Artifacts live under the session, not in the assets pile: no project needed.
    let session_root = ensure_session_workspace(base_dir, session_id, None).await?;
    let artifacts_root = artifacts_dir(base_dir, session_id);
    let requested = source_path.trim();
    if requested.is_empty() {
        return Err(anyhow::anyhow!("source_path cannot be empty"));
    }

    let source_candidate = PathBuf::from(requested);
    let source_path = if source_candidate.is_absolute() {
        source_candidate
    } else {
        session_root.join(source_candidate)
    };

    let source_path = std::fs::canonicalize(&source_path)
        .with_context(|| format!("Artifact source not found: {}", source_path.display()))?;
    if !path_is_within(&source_path, &session_root) {
        return Err(anyhow::anyhow!(
            "artifact source must stay within the current session workspace"
        ));
    }
    if source_path.is_dir() {
        return Err(anyhow::anyhow!(
            "artifact source must be a file, not a directory"
        ));
    }

    let registering = path_is_within(&source_path, &artifacts_root);
    // Same name again in this conversation: same artifact, new content.
    let artifact_id = if registering {
        None
    } else {
        artifact_with_name(base_dir, session_id, &artifact_base_name(&source_path, label))
            .await
            .map(|record| record.id)
    }
    .unwrap_or_else(|| Uuid::new_v4().to_string());
    let target_path = if registering {
        source_path.clone()
    } else {
        let target_name = build_artifact_filename(&artifact_id, &source_path, label);
        let target = artifacts_root.join(target_name);
        if move_source {
            move_file_with_fallback(&source_path, &target).await?;
        } else {
            fs::copy(&source_path, &target).await?;
        }
        target
    };

    let publication_mode = if path_is_within(&source_path, &artifacts_root) {
        "register"
    } else if move_source {
        "move"
    } else {
        "copy"
    };

    let record = build_artifact_record(
        base_dir,
        session_id,
        &target_path,
        Some(artifact_id),
        label,
        Some(source_path.display().to_string()),
        publication_mode,
    )
    .await?;
    persist_artifact_record(&target_path, &record).await?;
    Ok(record)
}

/// Promote bytes produced inside a runner workspace into the session's artifact
/// catalog. The logical name comes from `file_name` (basename only — never a
/// path). We stage the bytes inside the session's scratch dir and run them
/// through the normal [`publish_artifact`] path so the catalog record, sidecar,
/// and dedup logic are identical to a local publish. This backs the runner branch
/// of `artifact_publish`, where the file lives in the runner rather than on the
/// server's session volume.
pub async fn publish_artifact_from_bytes(
    base_dir: &Path,
    session_id: &str,
    file_name: &str,
    bytes: &[u8],
    label: Option<&str>,
) -> Result<SessionArtifactRecord> {
    if !blazer_core::is_safe_session_id(session_id) {
        anyhow::bail!("invalid session id: {session_id}");
    }
    // As in publish_artifact: this only needs the session's own dirs.
    ensure_session_workspace(base_dir, session_id, None).await?;

    // Basename only — the runner-supplied name must never carry a directory part.
    let base = Path::new(file_name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty() && n != "." && n != "..")
        .unwrap_or_else(|| "artifact.bin".to_string());

    let staging = scratch_dir(base_dir, session_id)
        .join(".artifact_staging")
        .join(Uuid::new_v4().to_string());
    fs::create_dir_all(&staging).await?;
    let staged = staging.join(&base);
    fs::write(&staged, bytes).await?;

    // move_source=true consumes the staged copy rather than leaving it behind.
    let result =
        publish_artifact(base_dir, session_id, &staged.to_string_lossy(), label, true).await;
    // Best-effort cleanup of the staging dir regardless of the outcome.
    let _ = fs::remove_dir_all(&staging).await;
    result
}

/// Read a published artifact's text content, returning the same line-sliced
/// payload shape as the core `artifact_read` tool. Backs the runner branch of
/// `artifact_read`, where the model can only reach the server's published catalog
/// (working files still live in the runner and are read via `workspace_exec`).
pub async fn read_artifact_text(
    base_dir: &Path,
    session_id: &str,
    path_arg: &str,
    offset: usize,
    limit: Option<usize>,
) -> Result<String> {
    if !blazer_core::is_safe_session_id(session_id) {
        anyhow::bail!("invalid session id: {session_id}");
    }
    let artifacts_root = artifacts_dir(base_dir, session_id);
    let trimmed = path_arg.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Missing 'path' argument (filename or relative path within artifacts dir)");
    }
    let candidate = PathBuf::from(trimmed);
    let resolved = if candidate.is_absolute() {
        candidate
    } else {
        artifacts_root.join(candidate)
    };
    if !path_is_within(&resolved, &artifacts_root) {
        anyhow::bail!("artifact_read path must stay within the artifacts directory");
    }
    if !resolved.exists() {
        anyhow::bail!(
            "Artifact not found: {trimmed}. Use artifact_list to see available artifacts."
        );
    }
    let content = fs::read_to_string(&resolved)
        .await
        .with_context(|| format!("Cannot read artifact '{trimmed}'"))?;
    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    let start = offset.min(total);
    let end = limit.map(|l| (start + l).min(total)).unwrap_or(total);
    let slice = lines[start..end].join("\n");
    Ok(format!(
        "artifact: {}\nlines: {}-{} of {}\n\n{}",
        resolved.display(),
        start + 1,
        end,
        total,
        slice
    ))
}

pub async fn list_session_artifacts(
    base_dir: &Path,
    session_id: &str,
) -> Result<Vec<SessionArtifactRecord>> {
    if !blazer_core::is_safe_session_id(session_id) {
        anyhow::bail!("invalid session id: {session_id}");
    }
    let dir = artifacts_dir(base_dir, session_id);
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let mut artifact_paths = Vec::new();
    collect_artifact_files(&dir, &mut artifact_paths)?;

    let mut artifacts = Vec::new();
    for path in artifact_paths {
        let sidecar = artifact_sidecar_path(&path);
        let record = if sidecar.exists() {
            let text = fs::read_to_string(&sidecar).await?;
            let mut rec = serde_json::from_str::<SessionArtifactRecord>(&text)?;
            if rec.session_id.is_empty() {
                rec.session_id = session_id.to_string();
            }
            rec
        } else {
            let record =
                build_artifact_record(base_dir, session_id, &path, None, None, None, "detected")
                    .await?;
            persist_artifact_record(&path, &record).await?;
            record
        };
        artifacts.push(record);
    }

    artifacts.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    Ok(artifacts)
}

pub async fn load_session_artifact(
    base_dir: &Path,
    session_id: &str,
    artifact_id: &str,
) -> Result<SessionArtifactRecord> {
    let records = list_session_artifacts(base_dir, session_id).await?;
    records
        .into_iter()
        .find(|record| record.id == artifact_id)
        .ok_or_else(|| anyhow::anyhow!("Artifact metadata not found: {}", artifact_id))
}

/// `[Image 1]`, `[File 2]`: how the model is told to name an attachment of this
/// turn, and how the chat turns that name into a link.
///
/// The number is the attachment's position in the turn, whatever its kind, and
/// the word says what it is — the same convention the TUI writes into a message
/// (`[Image 1]`, `[Audio 2]`, `[Video 3]`), so one explanation of it serves both
/// surfaces. Everything that is not a picture, a clip or a sound is a `File`,
/// which is what a person calls a document, a spreadsheet or a notebook.
fn attachment_marker(index: usize, kind: &str) -> String {
    // The record keeps the kind as its string (`SessionFileKind::as_str`).
    let word = match kind {
        "image" => "Image",
        "audio" => "Audio",
        "video" => "Video",
        _ => "File",
    };
    format!("[{word} {index}]")
}

pub async fn attachment_context_note(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
    attachment_ids: &[String],
    runner_backed: bool,
    image_analysis_available: bool,
    pdf: &crate::config::PdfConfig,
) -> Result<Option<String>> {
    if attachment_ids.is_empty() {
        return Ok(None);
    }

    // A capability this turn does not have is never named: the model reads the
    // note and calls the tool anyway, and gets "image_analysis is not a tool
    // available in this turn" (2026-10-21). The sentence adapts instead.
    let image_tool_hint = if image_analysis_available {
        ", image_analysis for images"
    } else {
        ""
    };
    // Said once, whatever the kind: the marker on each line below is what the
    // reply cites, and citing it is what makes the file reachable from the chat
    // (06-12: the model wrote «[Image 1] → captura de Colab…» as plain text).
    let citation_hint = "To point at one of them in your reply, write its marker ([Image 1]) or its file name exactly as it appears here; the chat turns either into a link to the file. Do not paste a host path as a link: the person cannot open it.";
    let mut lines = if runner_backed {
        vec![
            "Attached files for this turn. Their extracted text (when available) is included inline below — read it directly; you usually do NOT need any tool to see a document's text.".to_string(),
            citation_hint.to_string(),
            "The raw files are NOT in your workspace yet. To operate on a raw file (run tools on it, convert it, regenerate it), pull it in with workspace_put_attachment(attachment_id), then read it from attachments/<name>. To work in a specific workspace, switch with workspace_manage(action=\"attach\"). NEVER use host paths like /opt/blazer/…; they do not exist in your sandbox.".to_string(),
        ]
    } else {
        vec![
            "Attached files are available inside the current session workspace.".to_string(),
            citation_hint.to_string(),
            format!(
                "Prefer lightweight access first: use ReadFile for text-like files{image_tool_hint}, and workspace_exec only when you need conversion, extraction, or other processing inside scratch. Publish user-facing outputs to artifacts."
            ),
        ]
    };
    let intro_len = lines.len();

    for (position, attachment_id) in attachment_ids.iter().enumerate() {
        let record = match load_session_file(base_dir, session_id, project, attachment_id).await {
            Ok(record) => record,
            Err(_) => continue,
        };
        // Named the way the reply must cite it: the marker first, then the id
        // the tools need and the file the person recognises.
        let marker = attachment_marker(position + 1, &record.kind);

        if runner_backed {
            lines.push(format!(
                "- {marker} id={}: {} ({}, {}, {} bytes)",
                record.id, record.original_name, record.kind, record.mime_type, record.size_bytes
            ));
        } else {
            lines.push(format!(
                "- {marker} id={}: {} ({}, {}, {} bytes) at {}",
                record.id,
                record.original_name,
                record.kind,
                record.mime_type,
                record.size_bytes,
                record.absolute_path
            ));
        }

        if let Some(text) = inject_full_text(&record, pdf).await {
            lines.push(format!("  Extracted text:\n{}", text));
        } else if let Some(preview) = record
            .text_preview
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            lines.push(format!("  Preview: {}", preview));
        } else {
            lines.push(format!("  Parse status: {}", record.parse_status));
        }

        lines.push(format!(
            "  Suggested handling: {}",
            suggested_handling(&record.kind, runner_backed, image_analysis_available)
        ));
    }

    if lines.len() <= intro_len {
        return Ok(None);
    }

    Ok(Some(lines.join("\n")))
}

/// For text-bearing document kinds, re-run the shared converter and return the FULL
/// text, bounded. Returns None for non-text kinds or when extraction yields nothing.
async fn inject_full_text(
    record: &SessionFileRecord,
    pdf: &crate::config::PdfConfig,
) -> Option<String> {
    match record.kind.as_str() {
        "pdf" => return pdf_chunked_text(record, pdf).await,
        "docx" | "spreadsheet" | "text" | "markdown" | "code" => {}
        _ => return None,
    }
    let bytes = tokio::fs::read(&record.absolute_path).await.ok()?;
    match crate::doc_convert::convert(&bytes, &record.original_name) {
        crate::doc_convert::ConvertOutcome::Text(t) if !t.trim().is_empty() => {
            Some(bound_injected_text(&t))
        }
        _ => None,
    }
}

/// Convert a PDF a chunk at a time and hand back what the model can read.
///
/// The stitched text also lands in the whole-document sidecar (`*.ocr.md`), so
/// every caller that reads that file keeps working — and every chunk that was
/// already converted is on disk beside the file, so a second run of the same
/// attachment does no extraction and calls no OCR (spec §2.3, §2.5).
async fn pdf_chunked_text(
    record: &SessionFileRecord,
    pdf: &crate::config::PdfConfig,
) -> Option<String> {
    let bytes = tokio::fs::read(&record.absolute_path).await.ok()?;
    let cache = crate::doc_convert::pdf_chunks::ChunkCache::beside(&record.absolute_path);
    let plan = crate::doc_convert::pdf_chunks::ChunkPlan::from(pdf);
    match crate::doc_convert::pdf_chunks::convert(&bytes, &cache, &plan).await {
        Ok(converted) if !converted.chunks.is_empty() => {
            let stitched = converted.stitched();
            if stitched.trim().is_empty() {
                return None;
            }
            let _ = tokio::fs::write(ocr_sidecar_path(record), &stitched).await;
            Some(bound_chunked_pdf_injection(&converted, record))
        }
        Ok(_) => None,
        Err(error) => {
            // A PDF we cannot split (encrypted, unusual page tree) keeps the
            // old whole-document behaviour instead of losing its text.
            tracing::warn!(
                file = %record.original_name,
                %error,
                "chunked PDF conversion failed; falling back to the whole document"
            );
            match crate::doc_convert::convert(&bytes, &record.original_name) {
                crate::doc_convert::ConvertOutcome::Text(text) if !text.trim().is_empty() => {
                    Some(bound_injected_text(&text))
                }
                _ => pdf_ocr_text(record, &bytes, pdf).await,
            }
        }
    }
}

/// What a chunked PDF sends the model when its text does not fit: the head, the
/// index of page ranges, and how to ask for one of them (spec §3).
///
/// The plain `bound_injected_text` cut was the whole problem in miniature: a
/// model handed 12k of a 3,200-page manual with "pull the file" learns nothing
/// about what it did not see. The page index costs a few hundred characters and
/// tells it exactly which windows exist; `read_attachment_pages` fetches one.
fn bound_chunked_pdf_injection(
    converted: &crate::doc_convert::pdf_chunks::ChunkedPdf,
    record: &SessionFileRecord,
) -> String {
    let stitched = converted.stitched();
    let total = stitched.chars().count();
    if total <= ATTACHMENT_TEXT_INJECTION_CAP {
        return stitched.trim().to_string();
    }
    let cap_bytes = stitched
        .char_indices()
        .nth(ATTACHMENT_TEXT_INJECTION_CAP)
        .map(|(i, _)| i)
        .unwrap_or(stitched.len());
    let head = blazer_rag::truncate_on_boundary(&stitched, cap_bytes);
    let failed = converted.failed_chunks();
    let missing = if failed == 0 {
        String::new()
    } else {
        format!(", {failed} chunk(s) could not be OCR'd")
    };
    format!(
        "{}\n…[truncated; {total} chars over {} pages{missing} — the full text is saved beside the attachment]\n\nPage ranges:\n{}\n\nAsk for one of those ranges with read_attachment_pages(attachment_id=\"{}\", start=<first page>, end=<last page>); the answer is the chunk(s) covering it. Pull the whole file with workspace_put_attachment only if you need to run tools on it.",
        head.trim(),
        converted.total_pages,
        converted.page_index(),
        record.id
    )
}

/// Pages `start..=end` (1-based) of an attachment, as Markdown.
///
/// Chunk-granular on purpose: the OCR and the cache work in chunks, so a window
/// inside one returns that whole chunk under its page header instead of
/// pretending to split it. The answer is bounded by the same cap as the
/// injection and says so when it has to cut.
pub async fn read_attachment_pages(
    base_dir: &Path,
    session_id: &str,
    project: Option<&str>,
    attachment_id: &str,
    start: u32,
    end: u32,
    pdf: &crate::config::PdfConfig,
) -> Result<String> {
    if start == 0 || end < start {
        anyhow::bail!("pages must be 1-based with start <= end (got {start}-{end})");
    }
    let record = load_session_file(base_dir, session_id, project, attachment_id).await?;
    if record.kind != "pdf" {
        anyhow::bail!(
            "read_attachment_pages only reads PDFs; {} is a {}",
            record.original_name,
            record.kind
        );
    }
    let bytes = fs::read(&record.absolute_path)
        .await
        .with_context(|| format!("cannot read attachment {}", record.original_name))?;
    let cache = crate::doc_convert::pdf_chunks::ChunkCache::beside(&record.absolute_path);
    let plan = crate::doc_convert::pdf_chunks::ChunkPlan::from(pdf);
    let converted = crate::doc_convert::pdf_chunks::convert(&bytes, &cache, &plan)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let end = end.min(converted.total_pages);
    let selected: Vec<_> = converted
        .chunks
        .iter()
        .filter(|chunk| chunk.end >= start && chunk.start <= end)
        .collect();
    if selected.is_empty() {
        anyhow::bail!(
            "pages {start}-{end} are outside {} ({} pages)",
            record.original_name,
            converted.total_pages
        );
    }
    let mut out = format!(
        "{}: pages {start}-{end} requested; chunks are {} pages, so a window inside one returns the whole chunk.\n\n",
        record.original_name, plan.chunk_pages
    );
    for chunk in selected {
        out.push_str(&chunk.header());
        out.push('\n');
        out.push_str(chunk.markdown.trim());
        out.push_str("\n\n");
    }
    Ok(bound_tool_output(out))
}

/// Cap a tool's answer the same way the injection is capped.
fn bound_tool_output(text: String) -> String {
    let total = text.chars().count();
    if total <= ATTACHMENT_TEXT_INJECTION_CAP {
        return text;
    }
    let cap_bytes = text
        .char_indices()
        .nth(ATTACHMENT_TEXT_INJECTION_CAP)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let head = blazer_rag::truncate_on_boundary(&text, cap_bytes);
    format!(
        "{}\n…[truncated; {total} chars — ask for a narrower page window]",
        head.trim()
    )
}

fn ocr_sidecar_path(record: &SessionFileRecord) -> std::path::PathBuf {
    std::path::Path::new(&record.absolute_path).with_extension("ocr.md")
}

/// OCR a scanned/image-only PDF via glmocr, caching the markdown in a sidecar so
/// the same attachment is never OCR'd twice. None if glmocr is unreachable/empty.
async fn pdf_ocr_text(
    record: &SessionFileRecord,
    bytes: &[u8],
    pdf: &crate::config::PdfConfig,
) -> Option<String> {
    let sidecar = ocr_sidecar_path(record);
    if let Ok(cached) = tokio::fs::read_to_string(&sidecar).await {
        if !cached.trim().is_empty() {
            return Some(bound_injected_text(&cached));
        }
    }
    let (staged, url) = crate::ocr_handlers::stage_pdf_for_glmocr(bytes)
        .await
        .ok()?;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(pdf.per_chunk_timeout_secs.max(1)),
        crate::ocr_handlers::glmocr_parse(vec![url]),
    )
    .await;
    let _ = tokio::fs::remove_file(&staged).await;
    let md = match result {
        Ok(Ok(ocr)) => ocr.markdown_result,
        _ => return None, // timeout or glmocr error → graceful fallback to the preview line
    };
    if md.trim().is_empty() {
        return None;
    }
    let _ = tokio::fs::write(&sidecar, &md).await;
    Some(bound_injected_text(&md))
}

/// Cap the extracted text of an attachment before it goes into the model's
/// context.
///
/// The cap is in characters, but the cut lands on a real boundary. A raw
/// `chars().take(n)` ends a large PDF mid-word — `"...the configuration val"` —
/// which reads as a corrupt extraction rather than a deliberate cut, and invites
/// the model to complete the fragment instead of asking for the rest.
fn bound_injected_text(text: &str) -> String {
    let total = text.chars().count();
    if total <= ATTACHMENT_TEXT_INJECTION_CAP {
        return text.trim().to_string();
    }
    // Byte offset of the character cap, so the budget stays in characters while
    // the boundary search (which works in bytes) sees the right window.
    let cap_bytes = text
        .char_indices()
        .nth(ATTACHMENT_TEXT_INJECTION_CAP)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let head = blazer_rag::truncate_on_boundary(text, cap_bytes);
    format!(
        "{}\n…[truncated; {total} chars total — pull the file with workspace_put_attachment to read the rest]",
        head.trim()
    )
}

fn suggested_handling(
    kind: &str,
    runner_backed: bool,
    image_analysis_available: bool,
) -> &'static str {
    match (kind, runner_backed) {
        ("image", _) if image_analysis_available => {
            "call image_analysis with this file id, or ask to render/inspect it"
        }
        ("image", _) => {
            // No image tool this turn: point at what exists, and name nothing
            // unconfigured (the model calls a named tool and gets refused).
            "describe it if it is visible to you; if not, say you cannot inspect this image and ask the user about its contents"
        }
        ("pdf" | "docx" | "spreadsheet" | "presentation", true) => {
            "the extracted text is inline above; if you need the raw file (figures, layout, or to regenerate it), pull it with workspace_put_attachment then work in a docs workspace via workspace_manage"
        }
        ("pdf" | "docx" | "spreadsheet" | "presentation", false) => {
            "use the inline text; if more detail is needed, use workspace_exec inside scratch to extract/convert"
        }
        ("markdown" | "code" | "text", _) => {
            "the text is inline above; pull with workspace_put_attachment only if you need to run tools on the file"
        }
        _ => "inspect metadata first, then pull with workspace_put_attachment if transformation is required",
    }
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    let normalized_path = normalize_path(path);
    let normalized_root = normalize_path(root);
    normalized_path.starts_with(&normalized_root)
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn build_artifact_filename(artifact_id: &str, source_path: &Path, label: Option<&str>) -> String {
    format!("{}-{}", artifact_id, artifact_base_name(source_path, label))
}

/// The artifact already published in this session under the same name, if any:
/// publishing that name again is a new version of it, not a second artifact.
async fn artifact_with_name(
    base_dir: &Path,
    session_id: &str,
    base_name: &str,
) -> Option<SessionArtifactRecord> {
    list_session_artifacts(base_dir, session_id)
        .await
        .ok()?
        .into_iter()
        .find(|record| record.stored_name == format!("{}-{}", record.id, base_name))
}

/// The name part of a stored artifact file, without the id prefix.
///
/// The rule lives in `blazer_common::file_names` and is shared with the core's
/// publish path, so the two cannot store the same artifact under different
/// names. Two things it fixes that this copy got wrong (06-12): the extension
/// always ends the name — one the label carries in the middle is dropped there
/// and appended once — and non-ASCII letters survive, so a name is not one `_`
/// per accented character.
fn artifact_base_name(source_path: &Path, label: Option<&str>) -> String {
    blazer_common::artifact_stored_name(&source_path.to_string_lossy(), label)
}

fn artifact_sidecar_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("artifact");
    path.with_file_name(format!("{}.artifact.json", file_name))
}

async fn persist_artifact_record(path: &Path, record: &SessionArtifactRecord) -> Result<()> {
    let meta_path = artifact_sidecar_path(path);
    fs::write(&meta_path, serde_json::to_string_pretty(record)?).await?;
    Ok(())
}

fn collect_artifact_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_artifact_files(&path, files)?;
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if file_name.ends_with(".artifact.json") {
            continue;
        }
        files.push(path);
    }
    Ok(())
}

async fn move_file_with_fallback(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).await?;
    }
    match fs::rename(from, to).await {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(from, to).await?;
            fs::remove_file(from).await?;
            Ok(())
        }
    }
}

async fn build_artifact_record(
    base_dir: &Path,
    session_id: &str,
    path: &Path,
    preferred_id: Option<String>,
    label: Option<&str>,
    source_path: Option<String>,
    publication_mode: &str,
) -> Result<SessionArtifactRecord> {
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("artifact.bin")
        .to_string();
    let mime_type = guess_mime_type(&file_name).to_string();
    let kind = classify_file_kind(&file_name, &mime_type);
    let metadata = fs::metadata(path).await?;
    let created_at = metadata
        .modified()
        .ok()
        .map(chrono::DateTime::<Utc>::from)
        .unwrap_or_else(Utc::now)
        .to_rfc3339();
    let bytes = fs::read(path).await.unwrap_or_default();
    let (text_preview, parse_status) = extract_preview(&bytes, &file_name, &mime_type, &kind);
    let relative_path = path
        .strip_prefix(workspace_root_dir(base_dir))
        .ok()
        .map(|value| format!("workspaces/{}/{}", current_workspace_id(), value.display()))
        .unwrap_or_else(|| path.display().to_string());

    let artifact_id = preferred_id
        .or_else(|| {
            path.file_name()
                .and_then(|value| value.to_str())
                .and_then(|value| value.split_once('-').map(|(prefix, _)| prefix.to_string()))
                .filter(|value| Uuid::parse_str(value).is_ok())
        })
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    // Stored as `<id>-<name>` so publishes never collide; people see `<name>`.
    let original_name = file_name
        .strip_prefix(&format!("{artifact_id}-"))
        .filter(|name| !name.is_empty())
        .unwrap_or(&file_name)
        .to_string();

    Ok(SessionArtifactRecord {
        id: artifact_id,
        session_id: session_id.to_string(),
        original_name,
        stored_name: file_name,
        relative_path,
        absolute_path: path.display().to_string(),
        mime_type,
        kind: kind.as_str().to_string(),
        size_bytes: metadata.len(),
        created_at,
        text_preview,
        parse_status,
        label: label
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned),
        source_path,
        publication_mode: publication_mode.to_string(),
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Find any stored attachment with identical content, from any session.
///
/// The store is one shared pile, so the same document uploaded from three
/// sessions should be ONE blob with three references — not three 22 MB copies.
/// A caller in the same session reuses the record outright; a caller in another
/// session gets a fresh record pointing at the same bytes (see `save_field`).
/// Deleting a blob therefore has to consider who still references it — that is
/// the file manager's job, and the reason references are explicit rather than
/// implied.
async fn find_by_content(
    attachments_dir: &Path,
    sha256: &str,
    size_bytes: u64,
) -> Option<SessionFileRecord> {
    let mut entries = fs::read_dir(attachments_dir).await.ok()?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path).await else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<SessionFileRecord>(&text) else {
            continue;
        };
        if record.size_bytes == size_bytes
            && record.content_sha256.as_deref() == Some(sha256)
            // Don't hand back a record whose bytes were removed underneath us.
            && fs::metadata(&record.absolute_path).await.is_ok()
        {
            return Some(record);
        }
    }
    None
}

async fn save_field(
    base_dir: &Path,
    attachments_dir: &Path,
    session_id: &str,
    field: Field<'_>,
) -> Result<SessionFileRecord> {
    let original_name = field
        .file_name()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| "upload.bin".to_string());
    let mime_type = field
        .content_type()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| guess_mime_type(&original_name).to_string());
    let kind = classify_file_kind(&original_name, &mime_type);
    let bytes = field.bytes().await?;
    let sha256 = sha256_hex(&bytes);
    if let Some(existing) = find_by_content(attachments_dir, &sha256, bytes.len() as u64).await {
        if existing.session_id == session_id {
            tracing::debug!(
                file = %existing.original_name,
                id = %existing.id,
                "attachment already in this session; reusing it"
            );
            return Ok(existing);
        }
        // Same bytes, different session: store a reference, not a second copy.
        // The blob, its extracted text and its OCR sidecar are all reused, so
        // this costs nothing beyond a small record — and the manager can show
        // every session that points at the blob.
        let record = SessionFileRecord {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            created_at: Utc::now().to_rfc3339(),
            ..existing
        };
        let meta_path = attachments_dir.join(format!("{}.json", record.id));
        fs::write(&meta_path, serde_json::to_string_pretty(&record)?).await?;
        tracing::debug!(
            file = %record.original_name,
            id = %record.id,
            "identical attachment already stored; linked it into this session"
        );
        return Ok(record);
    }
    let file_id = Uuid::new_v4().to_string();
    let stored_name = format!("{}-{}", file_id, sanitize_filename(&original_name));
    let file_path = attachments_dir.join(&stored_name);

    let mut file = fs::File::create(&file_path).await?;
    file.write_all(&bytes).await?;
    file.flush().await?;

    let (text_preview, parse_status) = extract_preview(&bytes, &original_name, &mime_type, &kind);
    let record = SessionFileRecord {
        id: file_id.clone(),
        session_id: session_id.to_string(),
        original_name,
        stored_name,
        relative_path: asset_relative_path(base_dir, &file_path),
        absolute_path: file_path.display().to_string(),
        mime_type,
        kind: kind.as_str().to_string(),
        size_bytes: bytes.len() as u64,
        created_at: Utc::now().to_rfc3339(),
        text_preview,
        parse_status,
        content_sha256: Some(sha256),
    };

    let meta_path = attachments_dir.join(format!("{}.json", file_id));
    fs::write(&meta_path, serde_json::to_string_pretty(&record)?).await?;
    Ok(record)
}

fn sanitize_filename(name: &str) -> String {
    let mut sanitized = name
        .chars()
        .map(|ch| match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '_' | '-' => ch,
            _ => '_',
        })
        .collect::<String>();
    if sanitized.is_empty() {
        sanitized = "upload.bin".to_string();
    }
    sanitized
}

fn classify_file_kind(name: &str, mime_type: &str) -> SessionFileKind {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => SessionFileKind::Image,
        "mp3" | "wav" | "m4a" | "ogg" | "flac" => SessionFileKind::Audio,
        "mp4" | "mov" | "avi" | "mkv" | "webm" => SessionFileKind::Video,
        "pdf" => SessionFileKind::Pdf,
        "docx" => SessionFileKind::Docx,
        "xlsx" | "xls" | "csv" => SessionFileKind::Spreadsheet,
        "pptx" | "ppt" => SessionFileKind::Presentation,
        "md" => SessionFileKind::Markdown,
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "java" | "c" | "cpp" | "h" | "hpp"
        | "json" | "toml" | "yaml" | "yml" | "xml" | "html" | "css" | "sql" | "sh" => {
            SessionFileKind::Code
        }
        "txt" | "log" => SessionFileKind::Text,
        _ if mime_type.starts_with("image/") => SessionFileKind::Image,
        _ if mime_type.starts_with("audio/") => SessionFileKind::Audio,
        _ if mime_type.starts_with("video/") => SessionFileKind::Video,
        _ if mime_type.starts_with("text/") => SessionFileKind::Text,
        _ => SessionFileKind::Binary,
    }
}

fn guess_mime_type(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "md" => "text/markdown",
        "txt" | "log" => "text/plain",
        "json" => "application/json",
        "csv" => "text/csv",
        _ => "application/octet-stream",
    }
}

fn extract_preview(
    bytes: &[u8],
    name: &str,
    mime_type: &str,
    kind: &SessionFileKind,
) -> (Option<String>, String) {
    match kind {
        SessionFileKind::Text
        | SessionFileKind::Markdown
        | SessionFileKind::Code
        | SessionFileKind::Spreadsheet => match String::from_utf8(bytes.to_vec()) {
            Ok(text) => (Some(truncate_preview(&text)), "parsed_text".to_string()),
            Err(_) => (None, "binary_or_non_utf8".to_string()),
        },
        SessionFileKind::Docx => match extract_docx_preview(bytes) {
            Ok(text) if !text.trim().is_empty() => {
                (Some(truncate_preview(&text)), "parsed_docx".to_string())
            }
            Ok(_) => (None, "docx_empty".to_string()),
            Err(_) => (None, "docx_parse_failed".to_string()),
        },
        SessionFileKind::Pdf => {
            // Delegate to the one PDF extractor (doc_convert::pdf) so the preview
            // and the full-text injection can never disagree about whether a PDF
            // has a text layer. It is panic-guarded there: a parser fed untrusted
            // input must not unwind out of the upload handler, which is what
            // killed the request with an empty response ("Failed to fetch") when
            // attaching ESP32 datasheets.
            match crate::doc_convert::pdf::pdf_to_text(bytes) {
                crate::doc_convert::ConvertOutcome::Text(text) => {
                    (Some(truncate_preview(&text)), "parsed_pdf".to_string())
                }
                _ => (
                    Some(format!(
                        "PDF stored at {}. Text extraction failed or empty; use workspace tools.",
                        name
                    )),
                    "pdf_stored".to_string(),
                ),
            }
        }
        SessionFileKind::Image => (
            Some(format!(
                "Image uploaded ({}). Model vision support required for native understanding.",
                mime_type
            )),
            "image_stored".to_string(),
        ),
        SessionFileKind::Audio => (
            Some(
                "Audio uploaded. Native transcription is not enabled yet in the backend."
                    .to_string(),
            ),
            "audio_stored".to_string(),
        ),
        SessionFileKind::Video => (
            Some(
                "Video uploaded. Native video parsing is not enabled yet in the backend."
                    .to_string(),
            ),
            "video_stored".to_string(),
        ),
        SessionFileKind::Presentation => (
            Some(
                "Presentation uploaded. Slide text extraction is not enabled yet in the backend."
                    .to_string(),
            ),
            "presentation_stored".to_string(),
        ),
        SessionFileKind::Binary => {
            let b64_head = B64.encode(&bytes[..bytes.len().min(96)]);
            (
                Some(format!("Binary file uploaded. Base64 head: {}", b64_head)),
                "binary_stored".to_string(),
            )
        }
    }
}

fn extract_docx_preview(bytes: &[u8]) -> Result<String> {
    let reader = std::io::Cursor::new(bytes);
    let mut archive = ZipArchive::new(reader)?;
    let mut document = archive.by_name("word/document.xml")?;
    let mut xml = String::new();
    document.read_to_string(&mut xml)?;
    Ok(strip_xml_tags(&xml))
}

fn strip_xml_tags(xml: &str) -> String {
    let mut text = String::with_capacity(xml.len());
    let mut in_tag = false;
    for ch in xml.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    html_entity_decode(&text)
}

fn html_entity_decode(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// One-line preview of an attachment, shown in listings.
///
/// Ends on a whole word: a preview is read by a person, and `"…configurac…"`
/// looks like a broken file rather than a shortened one.
fn truncate_preview(text: &str) -> String {
    const PREVIEW_CHARS: usize = 400;
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= PREVIEW_CHARS {
        return normalized;
    }
    let cap_bytes = normalized
        .char_indices()
        .nth(PREVIEW_CHARS)
        .map(|(i, _)| i)
        .unwrap_or(normalized.len());
    format!(
        "{}…",
        blazer_rag::truncate_on_boundary(&normalized, cap_bytes).trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn record_for(session: &str, sha: &str, path: &Path) -> SessionFileRecord {
        SessionFileRecord {
            id: "rec-1".into(),
            session_id: session.into(),
            original_name: "doc.pdf".into(),
            stored_name: "rec-1-doc.pdf".into(),
            relative_path: "workspaces/x/assets/rec-1-doc.pdf".into(),
            absolute_path: path.display().to_string(),
            mime_type: "application/pdf".into(),
            kind: "pdf".into(),
            size_bytes: 3,
            created_at: "2026-07-30T00:00:00Z".into(),
            text_preview: Some("hi".into()),
            parse_status: "parsed_pdf".into(),
            content_sha256: Some(sha.into()),
        }
    }

    /// The global view listed what is stored, but a chat without a project had
    /// no group of its own: its artifacts and uploads were invisible from
    /// Settings → Files. The group is per conversation and tells the model's
    /// published file from the person's upload.
    #[tokio::test]
    async fn chat_assets_group_a_loose_chats_artifacts_and_uploads() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("index.json"),
            serde_json::json!([
                { "id": "chat-a", "title": "Fotos del viaje", "preview": null,
                  "project_dir": null, "created_at": "2026-12-01T10:00:00Z",
                  "last_updated": "2026-12-01T10:00:00Z" },
                { "id": "child", "title": "Subagente", "preview": null,
                  "project_dir": null, "parent_session_id": "chat-a",
                  "created_at": "2026-12-01T10:05:00Z",
                  "last_updated": "2026-12-01T10:05:00Z" },
                { "id": "proj-session", "title": "Dentro del proyecto", "preview": null,
                  "project_dir": "viajes", "created_at": "2026-12-01T09:00:00Z",
                  "last_updated": "2026-12-01T09:00:00Z" }
            ])
            .to_string(),
        )
        .unwrap();

        // What the model published in the loose chat, through the same path
        // `artifact_publish` uses (so the stored name is `<id>-<name>`).
        let published = publish_artifact_from_bytes(base, "chat-a", "reporte.md", b"# listo\n", None)
            .await
            .unwrap();
        assert_eq!(published.original_name, "reporte.md");
        // Same shape inside a project: it belongs to the project row, not here.
        let project_artifacts = artifacts_dir(base, "proj-session");
        std::fs::create_dir_all(&project_artifacts).unwrap();
        std::fs::write(project_artifacts.join("bbb-proyecto.md"), "# proyecto\n").unwrap();

        // What the person uploaded in the loose chat.
        let pile = project_assets_dir(base, None);
        std::fs::create_dir_all(&pile).unwrap();
        let upload = pile.join("upl-1-foto.png");
        std::fs::write(&upload, b"png").unwrap();
        let mut record = record_for("chat-a", "sha", &upload);
        record.id = "upl-1".into();
        record.original_name = "foto.png".into();
        record.stored_name = "upl-1-foto.png".into();
        record.created_at = "2026-12-01T11:00:00Z".into();
        std::fs::write(
            pile.join("upl-1.json"),
            serde_json::to_string(&record).unwrap(),
        )
        .unwrap();

        let groups = collect_chat_assets(base, &sessions).await.unwrap();
        assert_eq!(groups.len(), 1, "one loose chat with something: {groups:?}");
        let chat = &groups[0];
        assert_eq!(chat.session_id, "chat-a");
        assert_eq!(chat.title, "Fotos del viaje");
        assert_eq!(chat.items.len(), 2, "the artifact and the upload: {:?}", chat.items);
        let origins: Vec<&str> = chat.items.iter().map(|item| item.origin).collect();
        assert!(origins.contains(&"model"), "the published file: {origins:?}");
        assert!(origins.contains(&"user"), "the uploaded file: {origins:?}");
        // Newest first. The artifact's timestamp is its file's mtime, so the
        // test only checks the order, not which of the two came first.
        let created: Vec<&str> = chat.items.iter().map(|item| item.created_at.as_str()).collect();
        let mut newest_first = created.clone();
        newest_first.sort_by(|left, right| right.cmp(left));
        assert_eq!(created, newest_first, "newest first: {created:?}");
        assert!(
            chat.items.iter().any(|item| item.name == "reporte.md"),
            "the published artifact keeps its own name: {:?}",
            chat.items
        );
        assert!(
            chat.items.iter().any(|item| item.name == "foto.png"),
            "the upload is named as uploaded: {:?}",
            chat.items
        );
        assert!(chat.newest_at.is_some());

        // The shape the web reads: camelCase keys, the chat's id and title,
        // and each item's origin.
        let json = serde_json::to_value(chat).unwrap();
        assert_eq!(json["sessionId"], "chat-a");
        assert_eq!(json["title"], "Fotos del viaje");
        let items = json["items"].as_array().unwrap();
        assert!(items.iter().any(|item| item["origin"] == "model"));
        assert!(items.iter().any(|item| item["origin"] == "user"));
    }

    /// The store is one shared pile: the same bytes must resolve to the same blob
    /// whoever uploaded them (a 22 MB datasheet re-picked from another session
    /// becomes a reference, not a tenth copy). Content must match exactly, and a
    /// record whose bytes vanished must never be handed back.
    /// A published file is stored as `<id>-<name>` so two publishes never
    /// collide, but the name people see is the file's own. On 29-11 the web
    /// card for `cloudflare-mcp-setup.md` read `dae270d3-fe15-45…`.
    #[tokio::test]
    async fn a_published_artifact_keeps_its_own_name_not_the_stored_one() {
        let dir = tempdir().unwrap();
        let record = publish_artifact_from_bytes(
            dir.path(),
            "sess-name",
            "cloudflare-mcp-setup.md",
            b"# hi\n",
            None,
        )
        .await
        .unwrap();
        assert_eq!(record.original_name, "cloudflare-mcp-setup.md");
        assert!(
            record.stored_name.starts_with(&record.id),
            "the stored name still carries the id: {}",
            record.stored_name
        );
    }

    /// Publishing the same name again in a conversation is a new version of
    /// that artifact, not a second download beside it. On 30-11 «añade una
    /// columna color» left two `frutas.csv` in the chat, and the model had to
    /// warn that the old one was still there.
    #[tokio::test]
    async fn publishing_the_same_name_again_replaces_that_artifact() {
        let dir = tempdir().unwrap();
        let first = publish_artifact_from_bytes(
            dir.path(),
            "sess-again",
            "frutas.csv",
            b"fruta,precio\n",
            None,
        )
        .await
        .unwrap();
        let second = publish_artifact_from_bytes(
            dir.path(),
            "sess-again",
            "frutas.csv",
            b"fruta,precio,color\n",
            None,
        )
        .await
        .unwrap();

        assert_eq!(second.id, first.id, "same name, same artifact");
        let listed = list_session_artifacts(dir.path(), "sess-again").await.unwrap();
        assert_eq!(listed.len(), 1, "one artifact, not two: {listed:?}");
        let content = std::fs::read_to_string(&second.absolute_path).unwrap();
        assert_eq!(content, "fruta,precio,color\n", "the new version is the one kept");
    }

    #[tokio::test]
    async fn find_by_content_matches_across_sessions_but_not_stale_or_different_bytes() {
        let dir = tempdir().unwrap();
        let blob = dir.path().join("rec-1-doc.pdf");
        std::fs::write(&blob, b"abc").unwrap();
        let sha = sha256_hex(b"abc");
        let record = record_for("sess-a", &sha, &blob);
        std::fs::write(
            dir.path().join("rec-1.json"),
            serde_json::to_string(&record).unwrap(),
        )
        .unwrap();

        let found = find_by_content(dir.path(), &sha, 3).await;
        assert!(
            found.is_some(),
            "identical content must be found regardless of which session stored it"
        );
        assert_eq!(
            found.unwrap().session_id,
            "sess-a",
            "the match carries the owning session so the caller can link or reuse"
        );
        assert!(
            find_by_content(dir.path(), &sha256_hex(b"zzz"), 3)
                .await
                .is_none(),
            "different content must not match"
        );
        assert!(
            find_by_content(dir.path(), &sha, 999).await.is_none(),
            "same hash but a different size is not the same file"
        );

        // Bytes deleted underneath the record → no reuse (we'd hand back a path
        // that no longer resolves).
        std::fs::remove_file(&blob).unwrap();
        assert!(
            find_by_content(dir.path(), &sha, 3).await.is_none(),
            "a record whose file is gone must not be reused"
        );
    }

    /// The extracted text of a large attachment goes straight into the model's
    /// context. Cutting it mid-word reads as a corrupt extraction, not as a
    /// deliberate cut, and invites the model to finish the fragment.
    #[test]
    fn injected_text_is_capped_on_a_word_boundary() {
        let text = "palabra ".repeat(4_000); // well past the 12k char cap
        let out = super::bound_injected_text(&text);
        assert!(out.contains("truncated"), "should announce the cut");
        let head = out.split('\n').next().unwrap();
        assert!(
            head.split_whitespace().all(|w| w == "palabra"),
            "cut a word: {:?}",
            head.split_whitespace().find(|w| *w != "palabra")
        );
        assert!(head.chars().count() <= super::ATTACHMENT_TEXT_INJECTION_CAP);
    }

    /// Short text is returned untouched — the boundary logic must not cost
    /// anything on the common case.
    #[test]
    fn short_injected_text_is_left_alone() {
        let out = super::bound_injected_text("  texto corto  ");
        assert_eq!(out, "texto corto");
    }

    /// Accented text must not be sliced through a multibyte character.
    #[test]
    fn injected_text_handles_multibyte_without_panicking() {
        let text = "configuración ".repeat(2_000);
        let out = super::bound_injected_text(&text);
        let head = out.split('\n').next().unwrap();
        assert!(
            head.split_whitespace().all(|w| w == "configuración"),
            "cut a multibyte word"
        );
    }

    #[test]
    fn preview_ends_on_a_whole_word() {
        let text = "supercalifragilistico ".repeat(60);
        let out = super::truncate_preview(&text);
        assert!(out.ends_with('…'));
        let body = out.trim_end_matches('…').trim();
        assert!(
            body.split_whitespace()
                .all(|w| w == "supercalifragilistico"),
            "preview cut a word: {body:?}"
        );
    }

    #[test]
    fn extract_preview_on_malformed_pdf_does_not_panic() {
        // A PDF header followed by garbage: the parser may Err OR panic on it.
        // extract_preview must swallow both (the panic guard in
        // `doc_convert::pdf`) and report "pdf_stored" rather than unwinding out
        // of the upload handler (which reset the connection → the instant
        // "Failed to fetch" on datasheet uploads).
        let garbage = b"%PDF-1.7\n<<<< broken \xff\xfe not a real pdf >>>>\n%%EOF";
        let (preview, status) = extract_preview(
            garbage,
            "datasheet.pdf",
            "application/pdf",
            &SessionFileKind::Pdf,
        );
        assert_eq!(status, "pdf_stored");
        assert!(preview.is_some());
    }

    // --- Deleting: references first, bytes last ---

    /// Two sessions uploading identical bytes into one pile: dedup gives them
    /// separate records over a single blob, which is the case deletion must not
    /// get wrong.
    async fn seed_shared_blob(base: &Path, slug: &str) -> (SessionFileRecord, SessionFileRecord) {
        let pile = project_assets_dir(base, Some(slug));
        std::fs::create_dir_all(&pile).unwrap();
        let first = save_base64_item(
            base,
            &pile,
            "session-a",
            "data:text/plain;name=notes.txt;base64,aGVsbG8=",
        )
        .await
        .unwrap();

        // Built the way the cross-session dedup builds it — new id, new session,
        // everything else copied, so both records name the SAME bytes. Calling
        // save_base64_item twice would not do this: it is the raw writer, and the
        // dedup lives in the layer above it. (That mistake made this fixture pass
        // two separate files off as one shared blob.)
        let second = SessionFileRecord {
            id: Uuid::new_v4().to_string(),
            session_id: "session-b".to_string(),
            created_at: Utc::now().to_rfc3339(),
            ..first.clone()
        };
        std::fs::write(
            pile.join(format!("{}.json", second.id)),
            serde_json::to_string_pretty(&second).unwrap(),
        )
        .unwrap();

        (first, second)
    }

    #[tokio::test]
    async fn dropping_one_reference_leaves_the_bytes_for_the_others() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let (first, second) = seed_shared_blob(base, "hypercar").await;
        // Only meaningful if dedup actually shared the blob.
        assert_eq!(first.absolute_path, second.absolute_path);

        let outcome = delete_asset_reference(base, Some("hypercar"), &first.id)
            .await
            .unwrap();
        assert_eq!(outcome.remaining_references, 1);
        assert!(!outcome.blob_removed);
        assert!(Path::new(&second.absolute_path).exists());

        // And the surviving session can still open it.
        assert!(
            load_session_file(base, "session-b", Some("hypercar"), &second.id)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn the_last_reference_takes_the_bytes_with_it() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let (first, second) = seed_shared_blob(base, "hypercar").await;

        delete_asset_reference(base, Some("hypercar"), &first.id)
            .await
            .unwrap();
        let outcome = delete_asset_reference(base, Some("hypercar"), &second.id)
            .await
            .unwrap();
        assert_eq!(outcome.remaining_references, 0);
        assert!(outcome.blob_removed);
        assert!(!Path::new(&second.absolute_path).exists());
    }

    #[tokio::test]
    async fn the_manager_can_name_every_session_holding_a_file() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let (first, _) = seed_shared_blob(base, "hypercar").await;

        let refs = references_to_asset(base, Some("hypercar"), &first.id)
            .await
            .unwrap();
        let sessions: std::collections::HashSet<_> =
            refs.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(sessions.len(), 2);
        assert!(sessions.contains("session-a") && sessions.contains("session-b"));
    }

    #[tokio::test]
    async fn bytes_nobody_points_at_are_swept() {
        // A content-addressed pile without a sweep grows invisible rubbish: an
        // interrupted delete leaves bytes no record will ever name again.
        let dir = tempdir().unwrap();
        let base = dir.path();
        let pile = project_assets_dir(base, Some("hypercar"));
        std::fs::create_dir_all(&pile).unwrap();
        let record = save_base64_item(
            base,
            &pile,
            "session-a",
            "data:text/plain;name=notes.txt;base64,aGVsbG8=",
        )
        .await
        .unwrap();
        std::fs::write(pile.join("stray-abandoned.bin"), b"orphan").unwrap();

        let removed = sweep_orphan_assets(base, Some("hypercar")).await.unwrap();
        assert_eq!(removed, vec!["stray-abandoned.bin".to_string()]);
        // And it did not touch anything a record still names.
        assert!(Path::new(&record.absolute_path).exists());
    }

    // --- The manager's listing: collapsed rows and per-project drill-in ---

    async fn seed_project_asset(base: &Path, slug: &str, session_id: &str) -> SessionFileRecord {
        let pile = project_assets_dir(base, Some(slug));
        std::fs::create_dir_all(&pile).unwrap();
        save_base64_item(
            base,
            &pile,
            session_id,
            "data:text/plain;name=notes.txt;base64,aGVsbG8=",
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_project_row_carries_size_not_just_counts() {
        // The screen exists to free disk. A row that only says "1 fichero"
        // cannot tell you whether it is worth opening.
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        write_index(&sessions, "session-a", Some("hypercar"));
        let record = seed_project_asset(base, "hypercar", "session-a").await;

        let rows = summarise_projects(base, &sessions).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].slug, "hypercar");
        assert_eq!(rows[0].file_count, 1);
        assert_eq!(rows[0].size_bytes, record.size_bytes);
        assert!(rows[0].size_bytes > 0);
    }

    #[tokio::test]
    async fn a_project_never_shows_another_ones_files() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        write_index(&sessions, "session-a", Some("hypercar"));
        seed_project_asset(base, "hypercar", "session-a").await;
        seed_project_asset(base, "film-making", "session-b").await;

        let (files, _) = collect_project_assets(base, &sessions, "hypercar")
            .await
            .unwrap();
        assert_eq!(files.len(), 1);
        assert!(files.iter().all(|f| f.session_id == "session-a"));
    }

    #[tokio::test]
    async fn rows_are_ordered_by_recency_so_activity_surfaces() {
        // The collapsed row has to be able to climb: touch a project and it
        // rises, without the list expanding.
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        write_index(&sessions, "session-a", Some("older"));
        let mut older = seed_project_asset(base, "older", "session-a").await;
        older.created_at = "2020-01-01T00:00:00Z".to_string();
        let pile = project_assets_dir(base, Some("older"));
        std::fs::write(
            pile.join(format!("{}.json", older.id)),
            serde_json::to_string(&older).unwrap(),
        )
        .unwrap();
        seed_project_asset(base, "newer", "session-a").await;

        let rows = summarise_projects(base, &sessions).await.unwrap();
        assert_eq!(rows.first().map(|r| r.slug.as_str()), Some("newer"));
    }

    #[tokio::test]
    async fn an_empty_project_is_not_a_row() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        std::fs::create_dir_all(base.join("projects").join("empty")).unwrap();

        assert!(summarise_projects(base, &sessions)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn a_slug_that_could_escape_is_refused_by_the_drill_in() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        assert!(collect_project_assets(base, &sessions, "../../etc")
            .await
            .is_err());
    }

    // --- Migrating pre-scoping uploads into their project's pile ---

    /// A session index with one entry, so the migration can resolve a project.
    fn write_index(sessions_dir: &Path, session_id: &str, project: Option<&str>) {
        std::fs::create_dir_all(sessions_dir).unwrap();
        // Built from the real type, not hand-written JSON: load_session_index_in_dir
        // swallows a parse failure with unwrap_or_default(), so a drifting fixture
        // silently becomes an empty index and every assertion here would pass for
        // the wrong reason. (It did, the first time.)
        let entry = blazer_core::SessionIndexEntry {
            id: session_id.to_string(),
            title: None,
            preview: None,
            project_dir: project.map(str::to_string),
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-08-04T00:00:00Z".to_string(),
            last_updated: "2026-08-04T00:00:00Z".to_string(),
        };
        std::fs::write(
            sessions_dir.join("index.json"),
            serde_json::to_string(&vec![entry]).unwrap(),
        )
        .unwrap();
    }

    async fn seed_shared_asset(base: &Path, session_id: &str) -> SessionFileRecord {
        let shared = project_assets_dir(base, None);
        std::fs::create_dir_all(&shared).unwrap();
        save_base64_item(
            base,
            &shared,
            session_id,
            "data:text/plain;name=notes.txt;base64,aGVsbG8=",
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn an_upload_from_a_project_session_gains_a_copy_in_its_project() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        let record = seed_shared_asset(base, "session-a").await;
        write_index(&sessions, "session-a", Some("hypercar"));

        let report = migrate_shared_assets_into_projects(base, &sessions)
            .await
            .unwrap();
        assert_eq!(report.copied, 1);

        // Record AND bytes, or the attachment is broken rather than moved.
        let target = project_assets_dir(base, Some("hypercar"));
        assert!(target.join(format!("{}.json", record.id)).exists());
        assert!(target.join(&record.stored_name).exists());

        // And the copy advertises where it now lives.
        let moved: SessionFileRecord = serde_json::from_str(
            &std::fs::read_to_string(target.join(format!("{}.json", record.id))).unwrap(),
        )
        .unwrap();
        assert_eq!(
            moved.relative_path,
            format!("projects/hypercar/assets/{}", record.stored_name)
        );
    }

    #[tokio::test]
    async fn the_shared_pile_is_never_emptied() {
        // Copy, never move: loose sessions may still reference the same ids, and
        // a migration that destroys the only copy of a document has no
        // acceptable failure mode.
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        let record = seed_shared_asset(base, "session-a").await;
        write_index(&sessions, "session-a", Some("hypercar"));

        migrate_shared_assets_into_projects(base, &sessions)
            .await
            .unwrap();

        let shared = project_assets_dir(base, None);
        assert!(shared.join(format!("{}.json", record.id)).exists());
        assert!(shared.join(&record.stored_name).exists());
    }

    #[tokio::test]
    async fn a_loose_session_is_left_where_it_is() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        seed_shared_asset(base, "session-a").await;
        write_index(&sessions, "session-a", None);

        let report = migrate_shared_assets_into_projects(base, &sessions)
            .await
            .unwrap();
        assert_eq!(report.copied, 0);
        assert_eq!(report.left_shared, 1);

        // Guard against passing for the wrong reason: prove the very same index
        // DOES drive a copy once the session has a project. Without this, an
        // index that fails to parse looks exactly like "no project".
        write_index(&sessions, "session-a", Some("hypercar"));
        let with_project = migrate_shared_assets_into_projects(base, &sessions)
            .await
            .unwrap();
        assert_eq!(with_project.copied, 1);
    }

    #[tokio::test]
    async fn running_twice_copies_once() {
        // It runs on every boot, so a second pass must be a no-op rather than a
        // duplicate or an error.
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        seed_shared_asset(base, "session-a").await;
        write_index(&sessions, "session-a", Some("hypercar"));

        let first = migrate_shared_assets_into_projects(base, &sessions)
            .await
            .unwrap();
        let second = migrate_shared_assets_into_projects(base, &sessions)
            .await
            .unwrap();
        assert_eq!(first.copied, 1);
        assert_eq!(second.copied, 0);
        assert_eq!(second.already_present, 1);
    }

    #[tokio::test]
    async fn a_legacy_filesystem_path_counts_as_no_project_not_as_a_failure() {
        // Sessions from before projects existed store a full path in
        // `project_dir`. Live data on the deployment had seven such values, and
        // treating them as slugs turned "there is nothing to migrate here" into
        // "3 failed" — a number someone would act on, hiding real failures if
        // they ever appeared.
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        seed_shared_asset(base, "session-a").await;
        write_index(
            &sessions,
            "session-a",
            Some("/opt/blazer/data/worktrees/workspaces/opt-blazer/sessions/d48e07bc"),
        );

        let report = migrate_shared_assets_into_projects(base, &sessions)
            .await
            .unwrap();
        assert_eq!(report.failed, 0, "a legacy path is not a failure");
        assert_eq!(report.left_shared, 1, "it simply has no project");
    }

    #[tokio::test]
    async fn a_slug_that_could_escape_the_root_is_refused() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = base.join("sessions").join("web");
        seed_shared_asset(base, "session-a").await;
        write_index(&sessions, "session-a", Some("../../etc"));

        let report = migrate_shared_assets_into_projects(base, &sessions)
            .await
            .unwrap();

        // What matters is that nothing was written outside the root — not which
        // counter it landed in. A traversal attempt is now discarded while
        // reading the index, so it never reaches a path join at all; asserting
        // `failed == 1` would have pinned the weaker of the two behaviours.
        assert_eq!(report.copied, 0);
        assert!(!base.join("etc").exists());
        assert!(!base.parent().unwrap().join("etc").exists());
    }

    #[test]
    fn the_download_path_follows_the_pile_the_bytes_went_to() {
        // The regression this guards: relative_path was a hardcoded
        // "workspaces/<id>/assets/<name>" literal in two separate places. Once
        // uploads became project-scoped that string named a file that is not
        // there, and fixing one site without the other breaks downloads for
        // half the callers with no error anywhere.
        let base = Path::new("/tmp/blazer-test");

        let loose = project_assets_dir(base, None).join("abc-doc.pdf");
        assert_eq!(
            asset_relative_path(base, &loose),
            format!("workspaces/{}/assets/abc-doc.pdf", current_workspace_id())
        );

        let scoped = project_assets_dir(base, Some("fenixmixer-surfaces")).join("abc-doc.pdf");
        assert_eq!(
            asset_relative_path(base, &scoped),
            "projects/fenixmixer-surfaces/assets/abc-doc.pdf"
        );
    }

    #[test]
    fn a_loose_session_keeps_the_shared_workspace_pile() {
        // Was `project_assets_dir_is_workspace_level`, which pinned the old
        // behaviour of ONE global pile for everything. The shared pile is still
        // right for a session with no project — it is no longer right for all.
        let base = Path::new("/tmp/blazer-test");
        assert_eq!(
            project_assets_dir(base, None),
            base.join("workspaces")
                .join(current_workspace_id())
                .join("assets")
        );
    }

    #[test]
    fn a_project_session_gets_its_own_pile_beside_its_memory() {
        // Same parent as `projects/<slug>/memory`, so deleting the project takes
        // its uploads with it — no fourth tree for the same slug.
        let base = Path::new("/tmp/blazer-test");
        assert_eq!(
            project_assets_dir(base, Some("fenixmixer-surfaces")),
            base.join("projects")
                .join("fenixmixer-surfaces")
                .join("assets")
        );
    }

    #[test]
    fn two_projects_never_resolve_to_the_same_pile() {
        // The isolation this whole change exists for: today both would land in
        // the single workspace-level bucket and see each other's uploads.
        let base = Path::new("/tmp/blazer-test");
        assert_ne!(
            project_assets_dir(base, Some("project-a")),
            project_assets_dir(base, Some("project-b"))
        );
        assert_ne!(
            project_assets_dir(base, Some("project-a")),
            project_assets_dir(base, None)
        );
    }

    #[tokio::test]
    async fn save_and_load_list_fallback() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session_id = "session123";

        // Create directories
        std::fs::create_dir_all(project_assets_dir(base, None)).unwrap();
        std::fs::create_dir_all(attachments_dir(base, session_id)).unwrap();

        // Upload a file to project_assets_dir
        let record = save_base64_item(
            base,
            &project_assets_dir(base, None),
            session_id,
            "data:text/plain;name=test.txt;base64,aGVsbG8gcHJvamVjdCBhc3NldA==",
        )
        .await
        .unwrap();

        // Load should find it in project_assets_dir
        let loaded = load_session_file(base, session_id, None, &record.id)
            .await
            .unwrap();
        assert_eq!(loaded.id, record.id);
        assert_eq!(loaded.original_name, "test.txt");

        // List should include it
        let list = list_session_files(base, session_id, None).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, record.id);

        // Create a legacy file directly in session attachments_dir
        let legacy_record = save_base64_item(
            base,
            &attachments_dir(base, session_id),
            session_id,
            "data:text/plain;name=legacy.txt;base64,aGVsbG8gbGVnYWN5",
        )
        .await
        .unwrap();

        // Load should fallback to attachments_dir
        let loaded_legacy = load_session_file(base, session_id, None, &legacy_record.id)
            .await
            .unwrap();
        assert_eq!(loaded_legacy.id, legacy_record.id);

        // List should include both project-scoped and legacy files
        let list_both = list_session_files(base, session_id, None).await.unwrap();
        assert_eq!(list_both.len(), 2);
    }

    /// `session_id` and `file_id` arrive straight from the URL path of
    /// `/files/:session/:id`, and the directory helpers below do no
    /// sanitisation of their own — they just join. The guard against traversal
    /// therefore lives HERE, at the boundary that receives untrusted input,
    /// and nothing else in the tree notices if it is removed: `blazer-core`
    /// tests the predicate, not that this caller consults it.
    ///
    /// A real file is planted one level above the base so an escape would
    /// succeed loudly rather than fail for an unrelated "not found".
    #[tokio::test]
    async fn a_traversing_id_is_refused_before_it_becomes_a_path() {
        let dir = tempdir().unwrap();
        let base = dir.path().join("worktrees");
        std::fs::create_dir_all(&base).unwrap();

        let secret_dir = dir.path().join("secrets");
        std::fs::create_dir_all(&secret_dir).unwrap();
        let secret = secret_dir.join("stolen.json");
        std::fs::write(
            &secret,
            serde_json::to_string(&record_for("victim", "sha", &secret)).unwrap(),
        )
        .unwrap();
        assert!(secret.exists(), "the file an escape would reach exists");

        for escape in [
            "../secrets",
            "..",
            "a/../../secrets",
            "sess/../../..",
            "sess\\..\\..",
        ] {
            let by_session = load_session_file(&base, escape, None, "stolen").await;
            assert!(
                by_session.is_err(),
                "session id {escape:?} must be refused, got {by_session:?}"
            );
            assert!(
                by_session
                    .unwrap_err()
                    .to_string()
                    .contains("invalid session id"),
                "refused for the right reason: {escape:?}"
            );

            let listed = list_session_files(&base, escape, None).await;
            assert!(listed.is_err(), "listing {escape:?} must be refused");
        }

        // And the same for the attachment id, which is joined onto the path too.
        for escape in ["../../secrets/stolen", "..", "a/b"] {
            let by_file = load_session_file(&base, "session123", None, escape).await;
            assert!(
                by_file.is_err(),
                "attachment id {escape:?} must be refused, got {by_file:?}"
            );
            assert!(
                by_file
                    .unwrap_err()
                    .to_string()
                    .contains("invalid attachment id"),
                "refused for the right reason: {escape:?}"
            );
        }

        // A well-formed id is still served, so the guard is not just "reject
        // everything".
        std::fs::create_dir_all(attachments_dir(&base, "session123")).unwrap();
        let record = save_base64_item(
            &base,
            &attachments_dir(&base, "session123"),
            "session123",
            "data:text/plain;name=ok.txt;base64,b2s=",
        )
        .await
        .unwrap();
        assert!(load_session_file(&base, "session123", None, &record.id)
            .await
            .is_ok());
    }

    async fn write_test_attachment(
        base: &Path,
        session: &str,
        name: &str,
        mime: &str,
        body: &str,
    ) -> String {
        write_test_attachment_bytes(base, session, name, mime, body.as_bytes()).await
    }

    /// The on-disk contract of the chunk cache (spec §2.3), written here by hand
    /// so the test fails if the code ever moves the cache somewhere else.
    fn chunk_sidecar(absolute_path: &str, start: u32, end: u32) -> PathBuf {
        let path = Path::new(absolute_path);
        let mut name = path
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(format!(".chunk-{start}-{end}.md"));
        path.with_file_name(name)
    }

    async fn write_test_attachment_bytes(
        base: &Path,
        session: &str,
        name: &str,
        mime: &str,
        body: &[u8],
    ) -> String {
        let attach_dir = project_assets_dir(base, None);
        fs::create_dir_all(&attach_dir).await.unwrap();
        let data_url = format!("data:{};name={};base64,{}", mime, name, B64.encode(body));
        let rec = save_base64_item(base, &attach_dir, session, &data_url)
            .await
            .unwrap();
        rec.id
    }

    #[tokio::test]
    async fn runner_backed_note_omits_host_path_and_points_to_put_attachment() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "11111111-1111-4111-8111-111111111111";
        // A markdown attachment with >400 chars of text.
        let body = "LINEA UNO ".repeat(60); // ~600 chars, well over the 400-char preview cap
        let id = write_test_attachment(base, session, "notas.md", "text/markdown", &body).await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id.clone()],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");

        assert!(
            note.contains("workspace_put_attachment"),
            "must guide the pull tool: {note}"
        );
        assert!(
            !note.contains("available inside the current session workspace"),
            "must not claim the file is in the workspace: {note}"
        );
        assert!(
            !note.contains("/assets/"),
            "must not leak the host asset path on runner-backed: {note}"
        );
    }

    #[tokio::test]
    async fn local_note_keeps_absolute_path() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "22222222-2222-4222-8222-222222222222";
        let id = write_test_attachment(base, session, "a.txt", "text/plain", "hello world").await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id.clone()],
            false,
            true,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");

        let record = load_session_file(base, session, None, &id).await.unwrap();
        assert!(
            note.contains(&format!(" at {}", record.absolute_path)),
            "local (non-runner) note must print the absolute path: {note}"
        );
    }

    /// A capability this turn does not have is never named — the model reads
    /// the note and calls the tool anyway (2026-10-21: "image_analysis is not
    /// a tool available in this turn").
    #[tokio::test]
    async fn note_never_names_an_unavailable_image_tool() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "55555555-5555-4555-8555-555555555555";
        let id = write_test_attachment(base, session, "foto.png", "image/png", "png").await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id.clone()],
            false,
            false,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");

        assert!(
            !note.contains("image_analysis"),
            "an unconfigured tool must not appear anywhere in the note: {note}"
        );
        // …and the available path still guides it when the tool IS there.
        let with_tool = attachment_context_note(
            base,
            session,
            None,
            &[id],
            false,
            true,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");
        assert!(
            with_tool.contains("image_analysis"),
            "the available tool is still named when it exists: {with_tool}"
        );
    }

    /// 06-12: the model wrote «[Image 1] → captura de Colab…» as plain
    /// text, because nothing in the note gave it a name to cite. Each file is
    /// now introduced by the marker the chat links, numbered by its place in
    /// the turn, and the note says that citing it is what makes it reachable.
    #[tokio::test]
    async fn every_attachment_is_named_by_the_marker_the_chat_links() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "99999999-9999-4999-8999-999999999999";
        let shot = write_test_attachment(base, session, "captura.png", "image/png", "png").await;
        let notes = write_test_attachment(base, session, "notas.md", "text/markdown", "hola").await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[shot, notes],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
        .await
        .unwrap()
        .expect("note");

        assert!(note.contains("- [Image 1]"), "the picture is number one: {note}");
        assert!(
            note.contains("- [File 2]"),
            "the document is number two, and it is a file: {note}"
        );
        assert!(
            note.contains("the chat turns either into a link"),
            "the note says how to cite one: {note}"
        );
        assert!(
            note.contains("id="),
            "the id the tools need is still there: {note}"
        );
    }

    #[tokio::test]
    async fn injects_full_document_text_beyond_the_400_char_preview() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "33333333-3333-4333-8333-333333333333";
        // 500 unique numbered lines so we can assert content past the 400-char preview.
        let body: String = (0..500).map(|i| format!("linea-{i}\n")).collect();
        let id = write_test_attachment(base, session, "temario.md", "text/markdown", &body).await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");

        assert!(
            note.contains("Extracted text:"),
            "should inline extracted text: {note}"
        );
        // "linea-300" sits well past the first 400 chars — proves we didn't stop at the preview.
        assert!(
            note.contains("linea-300"),
            "must inject text beyond the 400-char preview: {note}"
        );
    }

    #[tokio::test]
    async fn bounds_injected_text_with_a_truncation_marker() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "44444444-4444-4444-8444-444444444444";
        let body = "x".repeat(20_000); // over the 12k cap
        let id = write_test_attachment(base, session, "big.txt", "text/plain", &body).await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");

        assert!(
            note.contains("truncated"),
            "over-cap text must carry a truncation marker: {note}"
        );
        assert!(
            note.contains("workspace_put_attachment"),
            "and how to get the rest: {note}"
        );
    }

    /// A digital 120-page PDF reaches the model with a header per page range,
    /// not as one undifferentiated wall: the headers are what make a page
    /// window reachable later (spec §2.5 and §3).
    #[tokio::test]
    async fn a_pdf_is_injected_with_a_header_per_page_range() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "66666666-6666-4666-8666-666666666666";
        let all_pages: Vec<u32> = (1..=120).collect();
        let pdf_bytes = crate::doc_convert::test_support::pdf_with_text_pages(120, &all_pages);
        let id = write_test_attachment_bytes(base, session, "manual.pdf", "application/pdf", &pdf_bytes)
            .await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");

        assert!(
            note.contains("<!-- pages 1–50 -->"),
            "first chunk header: {note}"
        );
        assert!(
            note.contains("<!-- pages 51–100 -->"),
            "second chunk header: {note}"
        );
        assert!(
            note.contains("<!-- pages 101–120 -->"),
            "last chunk header: {note}"
        );
    }

    /// Only the chunks with no text layer reach the OCR, and each one is a chunk
    /// (50 pages here), never the document: the 25 s whole-document deadline
    /// becomes a deadline per chunk (spec §2.2).
    #[tokio::test]
    async fn only_the_chunks_without_text_reach_the_ocr() {
        use crate::doc_convert::test_support::{FakeOcr, OcrCall, Reply};

        let ocr = FakeOcr::start(std::sync::Arc::new(|call: &OcrCall| {
            Reply::markdown(format!("OCR-TEXT-{}P", call.pages))
        }))
        .await;
        assert!(
            ocr.base_url.starts_with("http://127.0.0.1:"),
            "the fake replaces glmocr: {}",
            ocr.base_url
        );

        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "77777777-7777-4777-8777-777777777777";
        // Pages 1-50 digital, 51-120 a scan. A half-scanned manual, which today
        // gets its text pages inlined and the scanned half silently dropped.
        let text_pages: Vec<u32> = (1..=50).collect();
        let pdf_bytes = crate::doc_convert::test_support::pdf_with_text_pages(120, &text_pages);
        let id = write_test_attachment_bytes(base, session, "half-scan.pdf", "application/pdf", &pdf_bytes)
            .await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");

        let calls = ocr.calls();
        // Two chunks are converted at a time, so the calls finish in whatever
        // order the OCR answers — what matters is which documents went out, and
        // that the stitched text keeps page order (checked below).
        let mut pages: Vec<usize> = calls.iter().map(|call| call.pages).collect();
        pages.sort_unstable();
        assert_eq!(
            pages,
            vec![20, 50],
            "the OCR must see the two scanned chunks, not the whole document: {calls:?}"
        );
        assert!(
            note.contains("OCR-TEXT-50P") && note.contains("OCR-TEXT-20P"),
            "both scanned chunks are in the note: {note}"
        );
        assert!(
            note.contains("Page 50"),
            "the digital chunk is the text layer, not the OCR: {note}"
        );
        assert!(
            !note.contains("OCR-TEXT-50P\nOCR-TEXT-20P"),
            "sanity: chunks are stitched, not glued: {note}"
        );
    }

    /// §2.3: a second run of the same attachment costs nothing — every chunk is
    /// already on disk and the OCR is not asked again.
    #[tokio::test]
    async fn a_second_run_reuses_the_cached_chunks_and_calls_no_ocr() {
        use crate::doc_convert::test_support::{FakeOcr, OcrCall, Reply};

        let ocr = FakeOcr::start(std::sync::Arc::new(|call: &OcrCall| {
            Reply::markdown(format!("OCR-{}P", call.pages))
        }))
        .await;

        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "88888888-8888-4888-8888-888888888888";
        let text_pages: Vec<u32> = (1..=50).collect();
        let pdf_bytes = crate::doc_convert::test_support::pdf_with_text_pages(120, &text_pages);
        let id = write_test_attachment_bytes(base, session, "manual.pdf", "application/pdf", &pdf_bytes)
            .await;

        let first = attachment_context_note(
            base,
            session,
            None,
            &[id.clone()],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
        .await
        .unwrap()
        .expect("note");
        assert_eq!(ocr.call_count(), 2, "the two scanned chunks, once each");
        assert!(first.contains("OCR-50P") && first.contains("OCR-20P"), "{first}");

        let second = attachment_context_note(
            base,
            session,
            None,
            &[id.clone()],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
        .await
        .unwrap()
        .expect("note");

        assert_eq!(
            ocr.call_count(),
            2,
            "the second run must not call the OCR again: {:?}",
            ocr.calls()
        );
        assert!(
            second.contains("OCR-50P") && second.contains("OCR-20P"),
            "the cached chunks still reach the model: {second}"
        );
        let record = load_session_file(base, session, None, &id).await.unwrap();
        for (start, end) in [(1, 50), (51, 100), (101, 120)] {
            assert!(
                chunk_sidecar(&record.absolute_path, start, end).exists(),
                "chunk {start}-{end} is cached beside the file"
            );
        }
    }

    /// §2.3's resumability: a run interrupted after two chunks leaves two files,
    /// and the next run only converts the one that is missing.
    #[tokio::test]
    async fn an_interrupted_run_only_converts_the_chunk_that_is_missing() {
        use crate::doc_convert::test_support::{FakeOcr, OcrCall, Reply};

        let ocr = FakeOcr::start(std::sync::Arc::new(|call: &OcrCall| {
            Reply::markdown(format!("OCR-{}P", call.pages))
        }))
        .await;

        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "99999999-9999-4999-8999-999999999999";
        let text_pages: Vec<u32> = (1..=50).collect();
        let pdf_bytes = crate::doc_convert::test_support::pdf_with_text_pages(120, &text_pages);
        let id = write_test_attachment_bytes(base, session, "resumed.pdf", "application/pdf", &pdf_bytes)
            .await;
        let record = load_session_file(base, session, None, &id).await.unwrap();
        // What an interrupted run leaves: the second chunk done, the third not.
        std::fs::write(
            chunk_sidecar(&record.absolute_path, 51, 100),
            "CACHED-51-100",
        )
        .unwrap();

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id.clone()],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
        .await
        .unwrap()
        .expect("note");

        let calls = ocr.calls();
        let pages: Vec<usize> = calls.iter().map(|call| call.pages).collect();
        assert_eq!(
            pages,
            vec![20],
            "only the chunk nobody converted goes out: {calls:?}"
        );
        assert!(
            note.contains("CACHED-51-100"),
            "the chunk from the interrupted run is reused: {note}"
        );
        assert!(note.contains("OCR-20P"), "{note}");
    }

    /// A chunk cache is part of an attachment. The sweep exists to remove bytes
    /// nothing points at; a live attachment's chunks are not that.
    #[tokio::test]
    async fn the_orphan_sweep_keeps_the_chunk_cache_of_a_live_attachment() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let pdf_bytes = crate::doc_convert::test_support::pdf_with_text_pages(2, &[1, 2]);
        let id = write_test_attachment_bytes(base, session, "live.pdf", "application/pdf", &pdf_bytes)
            .await;
        let record = load_session_file(base, session, None, &id).await.unwrap();
        let chunk = chunk_sidecar(&record.absolute_path, 1, 2);
        std::fs::write(&chunk, "cached chunk").unwrap();

        let removed = sweep_orphan_assets(base, None).await.unwrap();

        let chunk_name = chunk
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap()
            .to_string();
        assert!(
            !removed.contains(&chunk_name),
            "the sweep must not eat the cache of a live attachment: {removed:?}"
        );
        assert!(chunk.exists(), "the chunk cache survives the sweep");
    }

    /// And it goes with the bytes when the attachment really is deleted.
    #[tokio::test]
    async fn deleting_an_attachment_takes_its_chunk_cache_with_it() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let pdf_bytes = crate::doc_convert::test_support::pdf_with_text_pages(2, &[1, 2]);
        let id = write_test_attachment_bytes(base, session, "gone.pdf", "application/pdf", &pdf_bytes)
            .await;
        let record = load_session_file(base, session, None, &id).await.unwrap();
        let chunk = chunk_sidecar(&record.absolute_path, 1, 2);
        std::fs::write(&chunk, "cached chunk").unwrap();

        let outcome = delete_asset_reference(base, None, &id).await.unwrap();

        assert!(outcome.blob_removed, "the bytes went");
        assert!(
            !chunk.exists(),
            "the chunk cache went with the bytes: {} still exists",
            chunk.display()
        );
    }

    /// §3: the injection stays bounded, but a bound that silently drops the
    /// rest is not good enough. The model must get the beginning, the index of
    /// page ranges, and how to ask for one of them.
    #[tokio::test]
    async fn a_pdf_over_the_injection_cap_keeps_the_head_the_page_index_and_the_way_to_ask() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        let all_pages: Vec<u32> = (1..=120).collect();
        // ~300 chars per page → ~36k chars stitched, three times the 12k cap.
        let pdf_bytes = crate::doc_convert::test_support::pdf_with_long_pages(120, &all_pages, 300);
        let id = write_test_attachment_bytes(base, session, "manual.pdf", "application/pdf", &pdf_bytes)
            .await;

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id.clone()],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
        .await
        .unwrap()
        .expect("note");

        assert!(note.contains("Page 1 "), "the head is there: {note}");
        assert!(
            note.contains("<!-- pages 1–50 -->"),
            "the page index starts at the first chunk: {note}"
        );
        assert!(
            note.contains("<!-- pages 101–120 -->"),
            "and reaches the last one, so the model knows what is missing: {note}"
        );
        assert!(
            note.contains("read_attachment_pages"),
            "how to ask for a range: {note}"
        );
        assert!(
            note.contains(&id),
            "and which attachment to ask about: {note}"
        );
        assert!(
            note.chars().count() < super::ATTACHMENT_TEXT_INJECTION_CAP * 2,
            "the note is still bounded ({} chars)",
            note.chars().count()
        );
    }

    /// The affordance the note points at, end to end through the tool dispatcher:
    /// asking for pages 51-60 returns the chunk that covers them, not the file.
    #[tokio::test]
    async fn read_attachment_pages_answers_with_the_chunk_that_covers_the_range() {
        use axum::extract::State;
        use axum::Json;

        let dir = tempdir().unwrap();
        let state = crate::project_root_tests::test_state_with_worktrees_dir(dir.path());
        let base = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
        let session = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
        // Fully digital: this test is about the slice, and a scanned chunk would
        // pull the OCR into it for no reason.
        let all_pages: Vec<u32> = (1..=120).collect();
        let pdf_bytes = crate::doc_convert::test_support::pdf_with_text_pages(120, &all_pages);
        let id = write_test_attachment_bytes(&base, session, "manual.pdf", "application/pdf", &pdf_bytes)
            .await;

        let request = crate::RemoteToolExecuteRequest {
            tool_name: "read_attachment_pages".to_string(),
            args: serde_json::json!({
                "session_id": session,
                "attachment_id": id,
                "start": 51,
                "end": 60,
            }),
            project: None,
            session_id: Some(session.to_string()),
            research_run: None,
            send_files: false,
        };
        use axum::response::IntoResponse;
        let response = crate::ocr_handlers::remote_tool_execute_handler(
            State(std::sync::Arc::new(state)),
            Json(request),
        )
        .await
        .into_response();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let output = payload["output"].as_str().unwrap_or_default().to_string();

        assert_eq!(status, axum::http::StatusCode::OK, "payload: {payload}");
        assert!(
            output.contains("<!-- pages 51–100 -->"),
            "the covering chunk is named: {output}"
        );
        assert!(
            output.contains("Page 51") && output.contains("Page 100"),
            "and its text arrives: {output}"
        );
        assert!(
            !output.contains("Page 1 "),
            "the first chunk is not dragged in: {output}"
        );
    }

    #[tokio::test]
    async fn uses_cached_ocr_sidecar_when_present() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let session = "55555555-5555-4555-8555-555555555555";
        // Minimal valid PDF with no text content — same bytes as
        // doc_convert::pdf::tests::empty_pdf_is_needs_ocr, known to yield
        // ConvertOutcome::NeedsOcr without panicking pdf-extract.
        let pdf_bytes: &[u8] = b"%PDF-1.0
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [] /Count 0 >>
endobj
xref
0 3
0000000000 65535 f
0000000009 00000 n
0000000058 00000 n
trailer
<< /Size 3 /Root 1 0 R >>
startxref
109
%%EOF";
        let id =
            write_test_attachment_bytes(base, session, "scan.pdf", "application/pdf", pdf_bytes)
                .await;

        // Seed the OCR sidecar at the SAME path the code reads.
        let record = load_session_file(base, session, None, &id).await.unwrap();
        let sidecar = std::path::Path::new(&record.absolute_path).with_extension("ocr.md");
        tokio::fs::write(&sidecar, "OCR-CACHED-CONTENT")
            .await
            .unwrap();

        let note = attachment_context_note(
            base,
            session,
            None,
            &[id],
            true,
            true,
            &crate::config::PdfConfig::default(),
        )
            .await
            .unwrap()
            .expect("note");
        assert!(
            note.contains("OCR-CACHED-CONTENT"),
            "must use the cached OCR sidecar: {note}"
        );
    }

    /// A real 8×4 PNG. The note names a size read from the file, so the
    /// fixture cannot be a handful of magic bytes.
    const SHOT_PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x04, 0x08, 0x02, 0x00, 0x00, 0x00, 0x3c,
        0xaf, 0xe9, 0xa7, 0x00, 0x00, 0x00, 0x44, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x0d, 0xc9,
        0x31, 0x01, 0xc0, 0x40, 0x0c, 0x03, 0x31, 0x23, 0x09, 0x12, 0x23, 0x09, 0x12, 0x23, 0x79,
        0x24, 0x06, 0x71, 0x73, 0x10, 0xb5, 0x5a, 0x25, 0x89, 0x11, 0x16, 0x2b, 0x22, 0x9e, 0xa8,
        0x38, 0x21, 0x99, 0x31, 0x36, 0x6b, 0x62, 0x9e, 0xa9, 0x39, 0xff, 0x11, 0x26, 0x38, 0x6c,
        0x48, 0x78, 0xa1, 0xe1, 0xf2, 0x47, 0x99, 0xe2, 0xb2, 0x25, 0xe5, 0x95, 0x96, 0x2b, 0x1f,
        0x74, 0x4c, 0x31, 0x61, 0x59, 0x3b, 0x70, 0x0b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
        0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// Records what the model was sent and answers one short turn.
    #[derive(Default)]
    struct RecordingProvider {
        inputs: std::sync::Mutex<Vec<blazer_common::llm::ChatInput>>,
    }

    impl blazer_common::llm::LlmProvider for RecordingProvider {
        fn health(
            &self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = anyhow::Result<blazer_common::llm::LlmHealth>>
                    + Send
                    + '_,
            >,
        > {
            Box::pin(async {
                Ok(blazer_common::llm::LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            input: blazer_common::llm::ChatInput,
            _cancel: tokio_util::sync::CancellationToken,
        ) -> tokio::sync::mpsc::Receiver<blazer_common::llm::StreamEvent> {
            use blazer_common::llm::StreamEvent;
            self.inputs.lock().unwrap().push(input);
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamEvent::Token {
                        content: "ok".into(),
                    })
                    .await;
                let _ = tx
                    .send(StreamEvent::Done {
                        tokens_predicted: 1,
                        tokens_evaluated: 1,
                        duration_ms: 1,
                        finish_reason: None,
                    })
                    .await;
            });
            rx
        }
    }

    /// Web chat: a picture uploaded from the browser is stored once, on the
    /// server, and the model is told the path and the size of THAT file — the
    /// one the server's own tools can open.
    #[tokio::test]
    async fn an_uploaded_picture_reaches_the_model_with_the_servers_own_path() {
        use blazer_common::llm::ImageAttachment;

        let base = tempdir().unwrap();
        let session = "web-shot";
        let upload = save_base64_uploads(
            base.path(),
            session,
            None,
            vec![format!(
                "data:image/png;name=esquema.png;base64,{}",
                B64.encode(SHOT_PNG)
            )],
        )
        .await
        .expect("the upload lands");
        let record = upload.files.into_iter().next().expect("one file");
        assert_eq!(record.kind, "image");
        assert_eq!(std::fs::read(&record.absolute_path).unwrap(), SHOT_PNG);

        let provider = std::sync::Arc::new(RecordingProvider::default());
        let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
        let store = base.path().join("sessions");
        let mut agent = blazer_core::AgentBuilder::new()
            .main_provider(provider.clone())
            .session_store_dir(store.clone())
            .session_id(session.into())
            .permission_mode(blazer_core::PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        agent
            .run_with_images_with_display(
                "mira el esquema [Image 1]".into(),
                "mira el esquema [Image 1]".into(),
                vec![ImageAttachment {
                    path: record.absolute_path.clone(),
                    mime_type: record.mime_type.clone(),
                }],
                // The upload handler above stored it and wrote its record.
                blazer_core::agent::AttachmentRecord::AlreadyWritten,
            )
            .await
            .expect("turn completes");

        let sent = provider.inputs.lock().unwrap();
        let user = sent[0]
            .messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .expect("a user message");
        assert!(
            user.content.contains(&format!(
                "[Image 1] → {} (8×4)",
                record.absolute_path
            )),
            "the note names the uploaded file: {}",
            user.content
        );
        assert!(
            Path::new(&record.absolute_path).is_file(),
            "and that path exists on the server: {}",
            record.absolute_path
        );
        // Not copied into the session's assets: one file, one record. The
        // per-kind asset folders the layout creates are empty and do not
        // count.
        fn files_under(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    files_under(&path, found);
                } else {
                    found.push(path);
                }
            }
        }
        let mut leftovers = Vec::new();
        files_under(
            &blazer_core::session_assets_dir(&store, session),
            &mut leftovers,
        );
        assert!(
            leftovers.is_empty(),
            "the upload is used where it is: {leftovers:?}"
        );

        drop(sent);
        drop(agent);
        let _ = collector.await;
    }

    /// Web chat, lote 233: a voice note uploaded from the browser reaches a
    /// model that admits audio AS AUDIO — an `ImageAttachment` with the audio
    /// mime type in the user message, which the provider layer turns into an
    /// `input_audio` part. No transcription is run and no transcript text is
    /// injected: `extract_preview` for audio stores only the «not enabled»
    /// sentence, and the note path is skipped entirely when the model hears.
    #[tokio::test]
    async fn an_uploaded_voice_note_reaches_the_model_as_audio_not_transcript() {
        use blazer_common::llm::ImageAttachment;

        let base = tempdir().unwrap();
        let session = "web-note";
        // A minimal WAV header (the bytes themselves are irrelevant here: what
        // matters is the kind the upload classifies and the mime it keeps).
        let wav: &[u8] = b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x80\x3e\x00\x00\x00\x7d\x00\x00\x04\x00\x10\x00data\x00\x00\x00\x00";
        let upload = save_base64_uploads(
            base.path(),
            session,
            None,
            vec![format!(
                "data:audio/wav;name=nota.wav;base64,{}",
                B64.encode(wav)
            )],
        )
        .await
        .expect("the upload lands");
        let record = upload.files.into_iter().next().expect("one file");
        assert_eq!(record.kind, "audio", "a .wav uploads as audio");
        assert_eq!(record.mime_type, "audio/wav");
        assert_eq!(std::fs::read(&record.absolute_path).unwrap(), wav);

        // The classification is what routes it: a model that takes audio gets
        // the file natively (see `main.rs`'s turn routing); one that does not
        // keeps the workspace note — and neither path transcribes.
        assert!(crate::TurnMediaInputs {
            image: false,
            audio: true,
            video: false,
        }
        .accepts(&record.kind));

        let provider = std::sync::Arc::new(RecordingProvider::default());
        let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
        let store = base.path().join("sessions");
        let mut agent = blazer_core::AgentBuilder::new()
            .main_provider(provider.clone())
            .session_store_dir(store.clone())
            .session_id(session.into())
            .permission_mode(blazer_core::PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        agent
            .run_with_images_with_display(
                "qué he dicho [Audio 1]".into(),
                "qué he dicho [Audio 1]".into(),
                vec![ImageAttachment {
                    path: record.absolute_path.clone(),
                    mime_type: record.mime_type.clone(),
                }],
                blazer_core::agent::AttachmentRecord::AlreadyWritten,
            )
            .await
            .expect("turn completes");

        let sent = provider.inputs.lock().unwrap();
        let user = sent[0]
            .messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .expect("a user message");
        // The audio rides as a native attachment (the provider layer makes the
        // `input_audio` part from it — see `llm::media_part`), with its mime.
        assert_eq!(user.images.len(), 1, "one native attachment: {user:?}");
        assert_eq!(user.images[0].mime_type, "audio/wav");
        assert_eq!(user.images[0].path, record.absolute_path);
        // No transcript was injected into the text the model reads.
        assert!(
            !user.content.contains("not enabled yet"),
            "the stored preview sentence must not reach an audio model: {}",
            user.content
        );
        assert!(
            !user.content.to_lowercase().contains("transcri"),
            "no transcription text rides the message: {}",
            user.content
        );

        drop(sent);
        drop(agent);
        let _ = collector.await;
    }

    // Live bug (06-12): a notebook labelled
    // "M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)" was
    // stored as `…alumno.ipynb__Opci_n_B__validado_en_simulaci_n_` — no
    // extension at the end, and every accented letter replaced by `_`. The
    // download name then read that sanitised tail as the extension and glued it
    // behind a second `.ipynb`.
    #[tokio::test]
    async fn a_published_notebook_is_stored_and_named_with_one_extension() {
        let dir = tempdir().unwrap();
        let record = publish_artifact_from_bytes(
            dir.path(),
            "sess-notebook",
            "M11_EC_ejercicio_LLM_alumno.ipynb",
            b"{\"cells\": []}\n",
            Some("M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)"),
        )
        .await
        .unwrap();
        assert_eq!(
            record.original_name,
            "M11_EC_ejercicio_LLM_alumno_Opción_B_validado_en_simulación.ipynb",
        );
        assert!(
            record.stored_name.ends_with(".ipynb"),
            "the stored name must end in the real extension: {}",
            record.stored_name
        );
        assert_eq!(
            blazer_common::artifact_download_name(record.label.as_deref(), &record.original_name),
            "M11_EC_ejercicio_LLM_alumno (Opción B, validado en simulación).ipynb",
        );
    }

    #[test]
    fn a_stored_artifact_name_always_ends_in_the_source_extension() {
        // `!base.contains('.')` dropped the extension from any label with a dot.
        assert_eq!(
            artifact_base_name(Path::new("/tmp/report.pdf"), Some("informe v1.2")),
            "informe_v1.2.pdf",
        );
        assert_eq!(
            artifact_base_name(Path::new("/tmp/report.pdf"), Some("informe.pdf")),
            "informe.pdf",
        );
        // A compound extension is kept whole.
        assert_eq!(
            artifact_base_name(Path::new("/tmp/backup.tar.gz"), Some("copia")),
            "copia.tar.gz",
        );
        // Without a label, the source file's own name is the name.
        assert_eq!(
            artifact_base_name(Path::new("/tmp/report.PDF"), None),
            "report.PDF",
        );
    }
}

/// The library the `@` picker and the grouped library page need: every chat
/// with something to its name, whether it lives inside a project or not.
#[cfg(test)]
mod library_tests {
    use super::*;
    use tempfile::tempdir;

    /// An index with one loose chat, one chat inside a project, their child
    /// sessions, and the two piles they draw uploads from.
    fn fixture(base: &Path) -> std::path::PathBuf {
        let sessions = base.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("index.json"),
            serde_json::json!([
                { "id": "suelto", "title": "Cocina nueva", "preview": null,
                  "project_dir": null, "created_at": "2026-12-01T10:00:00Z",
                  "last_updated": "2026-12-01T10:00:00Z" },
                { "id": "coche-chat", "title": "Presupuesto coche", "preview": null,
                  "project_dir": "coche", "created_at": "2026-12-01T12:00:00Z",
                  "last_updated": "2026-12-01T12:00:00Z" },
                { "id": "hijo", "title": null, "preview": null,
                  "project_dir": "coche", "parent_session_id": "coche-chat",
                  "created_at": "2026-12-01T12:05:00Z",
                  "last_updated": "2026-12-01T12:05:00Z" }
            ])
            .to_string(),
        )
        .unwrap();

        // One upload in the loose pile and one in the project's.
        for (project, session, id, name, bytes, at) in [
            (None, "suelto", "up-suelto", "notas.md", b"# notas\n".as_slice(), "2026-12-01T11:00:00Z"),
            (
                Some("coche"),
                "coche-chat",
                "up-coche",
                "factura.txt",
                b"total 12\n".as_slice(),
                "2026-12-01T13:00:00Z",
            ),
        ] {
            let pile = project_assets_dir(base, project);
            std::fs::create_dir_all(&pile).unwrap();
            let stored = format!("{id}-{name}");
            std::fs::write(pile.join(&stored), bytes).unwrap();
            let absolute_path = pile.join(&stored).display().to_string();
            let relative_path = asset_relative_path(base, &pile.join(&stored));
            let record = SessionFileRecord {
                id: id.into(),
                session_id: session.into(),
                original_name: name.into(),
                relative_path,
                stored_name: stored,
                absolute_path,
                mime_type: "text/markdown".into(),
                kind: "markdown".into(),
                size_bytes: bytes.len() as u64,
                created_at: at.into(),
                text_preview: None,
                parse_status: "text".into(),
                content_sha256: Some(sha256_hex(bytes)),
            };
            std::fs::write(
                pile.join(format!("{id}.json")),
                serde_json::to_string(&record).unwrap(),
            )
            .unwrap();
        }
        sessions
    }

    /// The picker shows one machine: every conversation with something in it,
    /// each saying which project it belongs to (or none). Before this the
    /// global view knew the projects only as a count.
    #[tokio::test]
    async fn the_whole_library_lists_every_chat_and_says_which_project_it_is_in() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = fixture(base);

        let chats = collect_library_chats(base, &sessions, Scope::All).await.unwrap();

        let ids: Vec<&str> = chats.iter().map(|chat| chat.session_id.as_str()).collect();
        assert!(ids.contains(&"suelto"), "{ids:?}");
        assert!(ids.contains(&"coche-chat"), "{ids:?}");
        assert!(!ids.contains(&"hijo"), "a subagent is not a chat: {ids:?}");
        let suelto = chats.iter().find(|chat| chat.session_id == "suelto").unwrap();
        assert_eq!(suelto.project, None, "{suelto:?}");
        assert_eq!(suelto.title, "Cocina nueva");
        let coche = chats
            .iter()
            .find(|chat| chat.session_id == "coche-chat")
            .unwrap();
        assert_eq!(coche.project.as_deref(), Some("coche"), "{coche:?}");
        assert_eq!(coche.items.len(), 1, "{coche:?}");
        assert_eq!(coche.items[0].origin, "user");
        // Newest conversation first, whichever scope it lives in.
        assert_eq!(ids.first(), Some(&"coche-chat"), "{ids:?}");

        // And the loose listing keeps meaning "only the loose ones".
        let loose = collect_chat_assets(base, &sessions).await.unwrap();
        assert_eq!(loose.len(), 1, "{loose:?}");
        assert_eq!(loose[0].session_id, "suelto");
    }

    /// What the picker hands back has to be sendable: the model only sees
    /// attachments of the chat it is answering in. An artifact published in
    /// another chat is copied into this chat's pile, once, and from then on it
    /// is an ordinary attachment of this conversation.
    #[tokio::test]
    async fn an_artifact_from_another_chat_is_adopted_with_its_bytes() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = fixture(base);
        let published = publish_artifact_from_bytes(
            base,
            "coche-chat",
            "informe.md",
            b"# informe del coche\n",
            None,
        )
        .await
        .unwrap();

        let adopted = adopt_asset_as_attachment(
            base,
            &sessions,
            "suelto",
            None,
            "model",
            "coche-chat",
            &published.id,
        )
        .await
        .expect("the artifact is adopted");

        assert_eq!(adopted.session_id, "suelto");
        assert_ne!(adopted.id, published.id, "a new record of this chat's own");
        assert_eq!(adopted.original_name, "informe.md");
        assert_eq!(
            std::fs::read(&adopted.absolute_path).unwrap(),
            b"# informe del coche\n"
        );
        assert!(
            adopted.absolute_path.contains("workspaces"),
            "the loose chat's pile: {}",
            adopted.absolute_path
        );
        // The turn finds it by id the same way it finds an upload.
        let loaded = load_session_file(base, "suelto", None, &adopted.id)
            .await
            .expect("loadable by the chat that adopted it");
        assert_eq!(loaded.id, adopted.id);

        // Picking it twice must not store it twice: one blob, one id.
        let again = adopt_asset_as_attachment(
            base,
            &sessions,
            "suelto",
            None,
            "model",
            "coche-chat",
            &published.id,
        )
        .await
        .unwrap();
        assert_eq!(again.id, adopted.id, "the same record, not a second copy");
    }

    /// An upload belongs to the pile of its project. Adopting one from another
    /// project copies its bytes into this project's pile — the projects stay
    /// isolated in storage even when the person deliberately reaches across.
    #[tokio::test]
    async fn an_upload_from_another_project_is_copied_into_this_one() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = fixture(base);

        let adopted = adopt_asset_as_attachment(
            base,
            &sessions,
            "coche-chat",
            Some("coche"),
            "user",
            "suelto",
            "up-suelto",
        )
        .await
        .expect("the upload is adopted");

        assert_eq!(adopted.session_id, "coche-chat");
        assert_ne!(adopted.id, "up-suelto");
        assert_eq!(adopted.original_name, "notas.md");
        assert_eq!(std::fs::read(&adopted.absolute_path).unwrap(), b"# notas\n");
        assert!(
            adopted.absolute_path.contains("projects/coche/assets"),
            "it lands in this project's pile: {}",
            adopted.absolute_path
        );
        // The original is still where it was.
        assert!(project_assets_dir(base, None).join("up-suelto-notas.md").exists());
    }

    /// Nothing to adopt is an error with a reason, not a silent empty file.
    #[tokio::test]
    async fn adopting_something_that_is_not_there_fails() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let sessions = fixture(base);
        let error =
            adopt_asset_as_attachment(base, &sessions, "suelto", None, "model", "suelto", "nope")
                .await
                .expect_err("no such artifact");
        assert!(
            error.to_string().to_lowercase().contains("artifact"),
            "{error}"
        );
    }
}

/// The bytes a turn generated, as the web's media card asks for them (lote
/// 165): the name in the URL is client input, so what matters here is every
/// way it could point at something that is not that turn's own picture.
#[cfg(test)]
mod generated_media_tests {
    use super::*;
    use tempfile::tempdir;

    /// A generated picture is written into the folder the turn runs in, and its
    /// `path:` line is relative to it: that is the name the media card asks for.
    #[test]
    fn a_generated_picture_is_found_where_the_turn_wrote_it() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let assets = session_workspace_dir(base, "chat-1").join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("fenix.png"), b"png").unwrap();

        let found = resolve_session_media(base, "chat-1", None, "assets/fenix.png")
            .expect("the picture the turn just wrote");
        assert!(found.is_absolute());
        assert_eq!(found.file_name().unwrap(), "fenix.png");
        assert_eq!(found.parent().unwrap(), std::fs::canonicalize(&assets).unwrap());
    }

    /// A session inside a project writes there, not in the chat's own folder.
    #[test]
    fn a_project_media_file_resolves_under_the_projects_folder() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let assets = project_root_dir(base, "viajes").join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("muelle.mp4"), b"mp4").unwrap();

        let found = resolve_session_media(base, "chat-2", Some("viajes"), "assets/muelle.mp4")
            .expect("the video in the project");
        assert_eq!(found.file_name().unwrap(), "muelle.mp4");
    }

    /// Lote 204: a generation tool reports the file it wrote as an absolute
    /// path — the folder its turn ran in is not something the interface can
    /// know — and the web asks for exactly that line. Inside the same roots it
    /// is the turn's own picture, not a way out.
    #[test]
    fn an_absolute_path_inside_the_session_is_the_same_file() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let assets = session_workspace_dir(base, "chat-6").join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        let picture = assets.join("fenix.png");
        std::fs::write(&picture, b"png").unwrap();

        let found = resolve_session_media(base, "chat-6", None, picture.to_str().unwrap())
            .expect("the absolute path the generation tool reported");
        assert_eq!(found, std::fs::canonicalize(&picture).unwrap());
    }

    /// The name comes from the client: it may not climb out, and asking for an
    /// absolute path is the same escape with fewer steps.
    #[test]
    fn a_name_that_leaves_the_session_is_refused() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let root = session_workspace_dir(base, "chat-3");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        // A real picture outside every root: if resolution ever follows `..`
        // this is the file it would hand to a browser.
        std::fs::write(base.join("secreto.png"), b"png").unwrap();

        for attempt in [
            "../secreto.png",
            "assets/../../secreto.png",
            "./secreto.png",
            "/etc/passwd",
            base.join("secreto.png").to_str().unwrap(),
        ] {
            assert!(
                resolve_session_media(base, "chat-3", None, attempt).is_err(),
                "«{attempt}» should not resolve"
            );
        }
    }

    /// A symlink inside the session that points outside is the same escape as
    /// `..`, and `canonicalize` is what catches it.
    #[cfg(unix)]
    #[test]
    fn a_symlink_pointing_outside_is_refused() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let assets = session_workspace_dir(base, "chat-4").join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        let outside = base.join("secreto.png");
        std::fs::write(&outside, b"png").unwrap();
        std::os::unix::fs::symlink(&outside, assets.join("atajo.png")).unwrap();

        let error = resolve_session_media(base, "chat-4", None, "assets/atajo.png")
            .expect_err("a symlink out of the session");
        assert!(error.to_string().contains("no such generated file"), "{error}");
    }

    /// Only what a card can paint: a text file next to the picture is a 404,
    /// not a download of whatever the tool happened to write.
    #[test]
    fn only_media_types_are_served() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let assets = session_workspace_dir(base, "chat-5").join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("notas.txt"), b"hola").unwrap();
        std::fs::write(assets.join("fenix.png"), b"png").unwrap();

        let error = resolve_session_media(base, "chat-5", None, "assets/notas.txt")
            .expect_err("a text file is not a picture");
        assert!(
            error.to_string().contains("not a picture, a video or a sound"),
            "{error}"
        );
        assert!(resolve_session_media(base, "chat-5", None, "assets/fenix.png").is_ok());
    }

    /// The session id travels in the URL too.
    #[test]
    fn an_unsafe_session_id_is_refused() {
        let dir = tempdir().unwrap();
        let error = resolve_session_media(dir.path(), "../otra", None, "assets/fenix.png")
            .expect_err("a session id that climbs");
        assert!(error.to_string().contains("invalid session id"), "{error}");
    }

    /// Lote 250: the web chat's turn runs in the runner's workspace, a volume
    /// shared into this container at the same path, so a generation's `path:`
    /// line — relative to that folder — has to resolve there too.
    #[test]
    fn a_picture_in_the_runner_workspace_is_found() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("workspaces");
        let media = root.join("ws-1").join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("muse_test_01_base.png"), b"png").unwrap();

        let found = resolve_runner_media(&root, "ws-1", "media/muse_test_01_base.png")
            .expect("the picture the runner turn wrote");
        assert_eq!(found.file_name().unwrap(), "muse_test_01_base.png");
        assert_eq!(
            found.parent().unwrap(),
            std::fs::canonicalize(&media).unwrap()
        );
    }

    /// An absolute path is accepted only inside the same workspace (lote 204
    /// rule, same as the session's own folders).
    #[test]
    fn an_absolute_path_inside_the_runner_workspace_is_the_same_file() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("workspaces");
        let media = root.join("ws-1").join("media");
        std::fs::create_dir_all(&media).unwrap();
        let picture = media.join("fenix.png");
        std::fs::write(&picture, b"png").unwrap();

        let found = resolve_runner_media(&root, "ws-1", picture.to_str().unwrap())
            .expect("the absolute path the generation tool reported");
        assert_eq!(found, std::fs::canonicalize(&picture).unwrap());
    }

    /// The name comes from the client: it may not climb out of the workspace,
    /// and another workspace's file is not this session's picture.
    #[test]
    fn a_name_that_leaves_the_runner_workspace_is_refused() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("workspaces");
        std::fs::create_dir_all(root.join("ws-1").join("media")).unwrap();
        std::fs::create_dir_all(root.join("ws-2")).unwrap();
        std::fs::write(root.join("ws-2").join("secreto.png"), b"png").unwrap();
        std::fs::write(root.join("ws-1").join("media").join("fenix.png"), b"png").unwrap();

        for attempt in [
            "../ws-2/secreto.png",
            "media/../../ws-2/secreto.png",
            root.join("ws-2").join("secreto.png").to_str().unwrap(),
            "/etc/passwd",
        ] {
            assert!(
                resolve_runner_media(&root, "ws-1", attempt).is_err(),
                "«{attempt}» should not resolve"
            );
        }
        // Sanity: the workspace's own picture still resolves.
        assert!(resolve_runner_media(&root, "ws-1", "media/fenix.png").is_ok());
    }

    /// A symlink inside the workspace that points out is the same escape.
    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_runner_workspace_is_refused() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("workspaces");
        let media = root.join("ws-1").join("media");
        std::fs::create_dir_all(&media).unwrap();
        let outside = dir.path().join("secreto.png");
        std::fs::write(&outside, b"png").unwrap();
        std::os::unix::fs::symlink(&outside, media.join("atajo.png")).unwrap();

        assert!(resolve_runner_media(&root, "ws-1", "media/atajo.png").is_err());
    }

    /// Only what a card can paint, and a workspace id that climbs is refused.
    #[test]
    fn runner_media_keeps_the_type_and_id_checks() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("workspaces");
        let media = root.join("ws-1").join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("notas.txt"), b"hola").unwrap();
        std::fs::write(media.join("fenix.png"), b"png").unwrap();

        let error = resolve_runner_media(&root, "ws-1", "media/notas.txt")
            .expect_err("a text file is not a picture");
        assert!(
            error.to_string().contains("not a picture, a video or a sound"),
            "{error}"
        );
        let error = resolve_runner_media(&root, "../otra", "media/fenix.png")
            .expect_err("a workspace id that climbs");
        assert!(error.to_string().contains("invalid workspace id"), "{error}");
        assert!(resolve_runner_media(&root, "ws-1", "media/fenix.png").is_ok());
    }
}
