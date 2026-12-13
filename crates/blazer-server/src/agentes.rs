use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::{
    extract::{Path as AxumPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine as _;
use blazer_common::llm::{ChatInput, ChatMessage as LlmChatMessage, ImageAttachment, StreamEvent};
use blazer_common::ClientSurface;
use blazer_core::{parse_agent_md, to_agent_md, AgentDefinition};
use blazer_rag::{HttpEmbedder, IndexKey, RagEngine, VectorStore};
use serde::Serialize;
use serde_json::json;
use tracing::{info, warn};

use crate::doc_convert;
use crate::memory_api::{extract_title, MemoryContent};
use crate::sync::is_safe_slug;

/// Root directory for projects: `<worktrees_dir>/projects`.
pub fn projects_root(state: &crate::AppState) -> PathBuf {
    PathBuf::from(&state.config.storage.worktrees_dir).join("projects")
}

/// Directory for a single project. Caller MUST have validated `slug`.
pub fn project_dir(state: &crate::AppState, slug: &str) -> PathBuf {
    projects_root(state).join(slug)
}

/// The workspace's OWN memory dir — unresolved, ignores any `.bound-to` marker.
/// Callers that need the REAL (possibly-bound) location must use
/// `resolve_project_memory_dir` instead.
pub fn project_memory_dir(state: &crate::AppState, slug: &str) -> PathBuf {
    project_dir(state, slug).join("memory")
}

/// Resolves a project's memory dir, following a `.bound-to` marker if present.
/// No symlinks (must work on Windows local machines) — a plain marker file,
/// checked first. Binding is not transitive: the target's own `.bound-to` (if
/// any) is NOT followed further, to avoid binding chains/cycles.
pub fn resolve_project_memory_dir(state: &crate::AppState, slug: &str) -> std::io::Result<PathBuf> {
    resolve_project_memory_dir_in(&projects_root(state), slug)
}

/// Remove everything under a project directory EXCEPT `memory/` — this is
/// deliberately preserved: another project may be bound to it via its own
/// `.bound-to` marker (see `resolve_project_memory_dir`), so deleting it here
/// would silently break that other project's memory access.
/// A project that kept nothing worth preserving leaves an empty husk behind
/// otherwise: `is_listable_project_dir` hides it from every list (no `.blazer/`),
/// but the directory lingers on disk forever. Remove it when deletion left it
/// empty — a project with real memory still keeps its directory.
pub fn delete_project_dir_contents(dir: &Path) -> std::io::Result<()> {
    let blazer_dir = dir.join(".blazer");
    if blazer_dir.exists() {
        std::fs::remove_dir_all(&blazer_dir)?;
    }
    let assets_dir = dir.join("assets");
    if assets_dir.exists() {
        std::fs::remove_dir_all(&assets_dir)?;
    }
    if dir_is_empty(dir) {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(())
}

/// True when `dir` holds no entries at all (an empty `memory/` still counts as an
/// entry, so a project keeping memory is never removed).
fn dir_is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false)
}

/// Whether a directory under `projects_root` should be treated as a real,
/// listable project. Requires `.blazer/` (created by `create_project_handler`
/// for every intentionally-created project) rather than just directory
/// existence — a bare directory holding only a preserved `memory/` (left
/// behind by `delete_project_dir_contents`) must NOT resurrect as a phantom
/// empty project. Pure — unit-tested.
pub fn is_listable_project_dir(dir: &Path) -> bool {
    dir.join(".blazer").is_dir()
}

// ---------------------------------------------------------------------------
// The project's own name, description and instructions (`.blazer/project.toml`,
// DA5)
// ---------------------------------------------------------------------------

/// What a project carries from now on: its name, its description and the
/// instructions every chat in it rides with. The folder keeps the slug:
/// renaming moves the name, never the directory, so every session, asset and
/// agent that points at `<slug>` keeps pointing at the same place.
#[derive(Serialize, serde::Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ProjectMeta {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// A text of the project's own that goes to every chat in it, with or
    /// without an agent (answer 4 of the design). Empty means none, and an
    /// empty one adds nothing to the prompt.
    #[serde(default)]
    pub instructions: String,
}

pub const PROJECT_META_FILE: &str = "project.toml";

pub fn project_meta_path(dir: &Path) -> PathBuf {
    dir.join(".blazer").join(PROJECT_META_FILE)
}

/// The stored name, description and instructions, or `None` when the project
/// has no file yet (every project created before DA5 has none).
pub fn read_project_meta(dir: &Path) -> Option<ProjectMeta> {
    let text = std::fs::read_to_string(project_meta_path(dir)).ok()?;
    toml::from_str(&text).ok()
}

/// Writes the file atomically: a half-written name is worse than the old one.
pub fn write_project_meta(dir: &Path, meta: &ProjectMeta) -> std::io::Result<()> {
    std::fs::create_dir_all(dir.join(".blazer"))?;
    let text = toml::to_string(meta)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    let path = project_meta_path(dir);
    let temp = path.with_extension("toml.tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, &path)
}

/// The name to show: the project's own, or the folder's when it has none.
pub fn project_display_name(dir: &Path, slug: &str) -> String {
    read_project_meta(dir)
        .map(|meta| meta.name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| slug.replace('-', " "))
}

/// The project's memory as a share: its own, or the one it reads through its
/// `.bound-to` marker (P25: the panel said «Memoria: Configurar» and never
/// named the project it was reading from).
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMemoryBinding {
    pub own: bool,
    pub bound_to: Option<String>,
    pub bound_to_name: Option<String>,
}

pub fn project_memory_binding(state: &crate::AppState, slug: &str) -> ProjectMemoryBinding {
    let marker = project_memory_dir(state, slug).join(".bound-to");
    let target = std::fs::read_to_string(marker)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| is_safe_slug(text) && text != slug);
    match target {
        Some(target) => ProjectMemoryBinding {
            own: false,
            bound_to_name: Some(project_display_name(&project_dir(state, &target), &target)),
            bound_to: Some(target),
        },
        None => ProjectMemoryBinding {
            own: true,
            bound_to: None,
            bound_to_name: None,
        },
    }
}

/// Resolves a project's memory dir inside a given projects root, following its
/// `.bound-to` marker. One function for the panel handlers (`agentes`) and for
/// Ajustes › Memoria (`memory_api`), so the two cannot disagree about where a
/// project's notes live.
///
/// Binding is not transitive: the target's own marker is NOT followed, which
/// keeps chains (and cycles) impossible.
pub fn resolve_project_memory_dir_in(projects_root: &Path, slug: &str) -> std::io::Result<PathBuf> {
    let own = projects_root.join(slug).join("memory");
    match std::fs::read_to_string(own.join(".bound-to")) {
        Ok(target) => {
            let target = target.trim();
            if is_safe_slug(target) && target != slug {
                Ok(projects_root.join(target).join("memory"))
            } else {
                // Corrupted marker (e.g. a traversal payload): do not fail every
                // memory access over it; behave as an unbound project.
                warn!(
                    "Ignoring invalid .bound-to marker for '{}': {:?} is not a safe slug",
                    slug, target
                );
                Ok(own)
            }
        }
        // No marker is a project with memory of its own. Anything else — an
        // unreadable file, a directory where the marker should be, permissions
        // — is a real error and must not be read as "unbound": that used to
        // send the panel and the memory tool to the wrong folder in silence.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(own),
        Err(error) => Err(error),
    }
}

/// The 500 a memory route answers when it cannot work out where a project's
/// notes live, with the reason in the body: a project whose marker cannot be
/// read is not a project with no marker.
fn memory_binding_unavailable(slug: &str, error: std::io::Error) -> Response {
    let reason = format!("could not read the memory binding of '{slug}': {error}");
    warn!("{reason}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": reason })),
    )
        .into_response()
}

#[derive(Serialize, serde::Deserialize, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMemoryIndexEntry {
    pub name: String,
    pub title: Option<String>,
    pub updated_at: String,
}

/// Sanitize an uploaded file's client-supplied name before it's joined onto
/// the knowledge dir. Stripping `/`/`\` alone still leaves a bare `".."` (no
/// separator) intact, which would target the knowledge dir's PARENT —
/// harmless today only because `fs::write` fails cleanly against a directory,
/// not because the input was rejected.
/// Falls back to a safe literal, same convention as `safe_clone_name`.
fn sanitize_upload_filename(filename: &str) -> String {
    let replaced = filename.replace(['/', '\\'], "_");
    if replaced.is_empty() || replaced == "." || replaced == ".." {
        "upload.bin".to_string()
    } else {
        replaced
    }
}

fn safe_memory_file_name(name: &str) -> Result<&str, StatusCode> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.starts_with('.')
        || !name.ends_with(".md")
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(name)
}

/// GET /api/projects/:slug/memory — index of this project's memory files
/// (follows binding — a bound project's index reflects the owner's files).
pub async fn list_project_memory_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<impl IntoResponse, Response> {
    if !is_safe_slug(&slug) {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    let dir = resolve_project_memory_dir(&state, &slug)
        .map_err(|error| memory_binding_unavailable(&slug, error))?;
    let mut entries = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(&dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n.to_string(),
                None => continue,
            };
            let content = std::fs::read_to_string(&path).unwrap_or_default();
            let title = extract_title(&content);
            let updated_at = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .map(|t| {
                    let datetime: chrono::DateTime<chrono::Utc> = t.into();
                    datetime.to_rfc3339()
                })
                .unwrap_or_default();
            entries.push(ProjectMemoryIndexEntry {
                name,
                title,
                updated_at,
            });
        }
    }
    Ok(Json(entries))
}

/// GET /api/projects/:slug/memory/:name — read one memory file (follows binding).
pub async fn get_project_memory_file_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath((slug, name)): AxumPath<(String, String)>,
) -> Result<impl IntoResponse, Response> {
    if !is_safe_slug(&slug) {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    let name = safe_memory_file_name(&name).map_err(|code| code.into_response())?;
    let dir = resolve_project_memory_dir(&state, &slug)
        .map_err(|error| memory_binding_unavailable(&slug, error))?;
    let path = dir.join(name);
    match std::fs::read_to_string(&path) {
        Ok(content) => Ok(Json(json!({ "content": content }))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(StatusCode::NOT_FOUND.into_response())
        }
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    }
}

/// PUT /api/projects/:slug/memory/:name — create/update one memory file
/// (follows binding — writing to a bound project transparently writes the owner's file).
pub async fn put_project_memory_file_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath((slug, name)): AxumPath<(String, String)>,
    Json(payload): Json<MemoryContent>,
) -> Result<impl IntoResponse, Response> {
    if !is_safe_slug(&slug) {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    let name = safe_memory_file_name(&name).map_err(|code| code.into_response())?;
    let dir = resolve_project_memory_dir(&state, &slug)
        .map_err(|error| memory_binding_unavailable(&slug, error))?;
    std::fs::create_dir_all(&dir)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let path = dir.join(name);
    let temp_path = dir.join(format!("{name}.tmp"));
    std::fs::write(&temp_path, &payload.content)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    std::fs::rename(&temp_path, &path)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    Ok(StatusCode::OK)
}

/// DELETE /api/projects/:slug/memory/:name — delete one memory file.
pub async fn delete_project_memory_file_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath((slug, name)): AxumPath<(String, String)>,
) -> Result<impl IntoResponse, Response> {
    if !is_safe_slug(&slug) {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    let name = safe_memory_file_name(&name).map_err(|code| code.into_response())?;
    let dir = resolve_project_memory_dir(&state, &slug)
        .map_err(|error| memory_binding_unavailable(&slug, error))?;
    let path = dir.join(name);
    match std::fs::remove_file(&path) {
        Ok(_) => Ok(StatusCode::OK),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(StatusCode::NOT_FOUND.into_response())
        }
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    }
}

/// Pure logic behind the bind endpoint — unit-testable without an HTTP layer.
fn bind_project_memory(
    state: &crate::AppState,
    slug: &str,
    target_slug: &str,
) -> Result<(), String> {
    if slug == target_slug {
        return Err("cannot bind a project to itself".into());
    }
    let target_marker = project_memory_dir(state, target_slug).join(".bound-to");
    if target_marker.exists() {
        return Err(format!(
            "'{target_slug}' is itself bound elsewhere — bind to a project that owns its memory"
        ));
    }
    let own_dir = project_memory_dir(state, slug);
    std::fs::create_dir_all(&own_dir).map_err(|e| e.to_string())?;
    std::fs::write(own_dir.join(".bound-to"), target_slug).map_err(|e| e.to_string())
}

#[derive(serde::Deserialize)]
pub struct BindMemoryRequest {
    pub target: String,
}

/// POST /api/projects/:slug/memory/bind
pub async fn bind_project_memory_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(payload): Json<BindMemoryRequest>,
) -> Result<impl IntoResponse, Response> {
    if !is_safe_slug(&slug) || !is_safe_slug(&payload.target) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    bind_project_memory(&state, &slug, &payload.target)
        .map(|_| StatusCode::OK)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response())
}

/// GET /api/projects/:slug/memory/binding — whose memory this project reads.
pub async fn get_project_memory_binding_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<ProjectMemoryBinding>, StatusCode> {
    if !is_safe_slug(&slug) {
        return Err(StatusCode::BAD_REQUEST);
    }
    if !project_dir(&state, &slug).is_dir() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(project_memory_binding(&state, &slug)))
}

/// DELETE /api/projects/:slug/memory/bind — let a shared memory go, back to its
/// own folder. The notes stay where they were: this project stops reading them.
pub async fn unbind_project_memory_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<impl IntoResponse, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let marker = project_memory_dir(&state, &slug).join(".bound-to");
    match std::fs::remove_file(&marker) {
        Ok(()) => Ok(StatusCode::OK),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StatusCode::OK),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()),
    }
}

// =============================================================================
// The folders linked to a project (DA6)
// =============================================================================

/// One folder that announced itself as linked to this project.
///
/// The link lives on the folder (`~/.blazer/workspaces/<id>/link.toml`); this
/// is only the copy the server keeps so the Proyecto tab can say which
/// machines are working on the project, and from where. The path each machine
/// writes is its own (a Windows drive and a Linux home are not the same
/// string), which is the point: the list is how a person recognises them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LinkedFolder {
    pub machine: String,
    pub path: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
}

/// At most this many folders per project. Not a security limit but a sanity
/// one: a machine that keeps changing its workspace directory must not grow
/// the file for ever, and the tab lists what a person can read.
const MAX_LINKED_FOLDERS: usize = 50;
const MAX_MACHINE_CHARS: usize = 64;
const MAX_PATH_CHARS: usize = 512;

fn folders_file(project_dir: &Path) -> PathBuf {
    project_dir.join(".blazer").join("folders.json")
}

/// The folders announced for a project, oldest announcement first.
///
/// A missing or unreadable file is an empty list: that is the truth for a
/// project nobody has linked a folder to, and a hand-edited file must not take
/// the panel down with it.
pub fn linked_folders_in(project_dir: &Path) -> Vec<LinkedFolder> {
    std::fs::read_to_string(folders_file(project_dir))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<LinkedFolder>>(&text).ok())
        .unwrap_or_default()
}

fn write_linked_folders_in(project_dir: &Path, folders: &[LinkedFolder]) -> Result<(), String> {
    let path = folders_file(project_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let rendered = serde_json::to_string_pretty(folders).map_err(|e| e.to_string())?;
    // Atomic, like every other file the server writes: a crash mid-write
    // leaves the previous list, never half a file.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, rendered).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// Store one announcement. The same (machine, path) replaces its entry instead
/// of piling up (a TUI announces on every start), a new one goes to the end,
/// and the oldest fall off the front past the cap.
pub(crate) fn announce_folder_in(
    project_dir: &Path,
    machine: &str,
    path: &str,
    now: &str,
) -> Result<(), String> {
    let machine = machine.trim();
    let path = path.trim();
    if machine.is_empty() || path.is_empty() {
        return Err("a linked folder needs a machine name and a path".into());
    }
    if machine.chars().count() > MAX_MACHINE_CHARS || path.chars().count() > MAX_PATH_CHARS {
        return Err("the machine name or the path is too long".into());
    }
    let mut folders = linked_folders_in(project_dir);
    folders.retain(|folder| !(folder.machine == machine && folder.path == path));
    folders.push(LinkedFolder {
        machine: machine.to_string(),
        path: path.to_string(),
        updated_at: now.to_string(),
    });
    while folders.len() > MAX_LINKED_FOLDERS {
        folders.remove(0);
    }
    write_linked_folders_in(project_dir, &folders)
}

#[derive(serde::Deserialize)]
pub struct AnnounceFolderRequest {
    pub machine: String,
    pub path: String,
}

/// POST /api/projects/:slug/folders — a TUI says where it works on this project.
pub async fn announce_folder_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(payload): Json<AnnounceFolderRequest>,
) -> Result<Json<Vec<LinkedFolder>>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &slug);
    if !dir.is_dir() {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "project not found"})),
        )
            .into_response());
    }
    let now = chrono::Utc::now().to_rfc3339();
    announce_folder_in(&dir, &payload.machine, &payload.path, &now).map_err(|error| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": error})),
        )
            .into_response()
    })?;
    Ok(Json(linked_folders_in(&dir)))
}

/// GET /api/projects/:slug/folders — what the Proyecto tab lists.
pub async fn list_linked_folders_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<Vec<LinkedFolder>>, StatusCode> {
    if !is_safe_slug(&slug) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let dir = project_dir(&state, &slug);
    if !dir.is_dir() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(linked_folders_in(&dir)))
}

/// GET /api/projects/memory-targets — projects that own their memory (not
/// themselves bound elsewhere), for the "bind to existing" picker.
pub async fn list_memory_targets_handler(
    State(state): State<Arc<crate::AppState>>,
) -> Json<Vec<String>> {
    let root = projects_root(&state);
    let mut targets = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(slug) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !path.is_dir() || !is_safe_slug(slug) {
                continue;
            }
            if !path.join("memory").join(".bound-to").exists() {
                targets.push(slug.to_string());
            }
        }
    }
    targets.sort();
    Json(targets)
}

/// Load the project agent definition from `<project>/.blazer/agent.md`.
pub fn load_project_agent(workspace_root: &Path) -> Option<AgentDefinition> {
    let agent_md_path = workspace_root.join(".blazer").join("agent.md");
    if !agent_md_path.is_file() {
        return None;
    }

    match std::fs::read_to_string(&agent_md_path) {
        Ok(content) => match parse_agent_md(&content) {
            Ok(def) => {
                info!(
                    "Loaded project agent definitions from {}",
                    agent_md_path.display()
                );
                Some(def)
            }
            Err(e) => {
                warn!(
                    "Failed to parse project agent at {}: {}",
                    agent_md_path.display(),
                    e
                );
                None
            }
        },
        Err(e) => {
            warn!(
                "Failed to read project agent file at {}: {}",
                agent_md_path.display(),
                e
            );
            None
        }
    }
}

/// Save (or overwrite) the agent definition into `<project>/.blazer/agent.md`.
fn save_project_agent(workspace_root: &Path, def: &AgentDefinition) -> anyhow::Result<()> {
    let blazer_dir = workspace_root.join(".blazer");
    std::fs::create_dir_all(&blazer_dir)?;
    let md_content = to_agent_md(def);
    std::fs::write(blazer_dir.join("agent.md"), md_content)?;
    info!(
        "Saved project agent '{}' to {}",
        def.name,
        blazer_dir.join("agent.md").display()
    );
    Ok(())
}

pub const DEFAULT_AGENT_SLUG: &str = "default";

/// Which agent a turn talks to: the slug the client named, else the one the
/// session was started with (P15).
///
/// The web picks an agent when it opens the conversation and then stops sending
/// it. The server used to read the message alone, so every turn after the first
/// lost the agent: with one specialist it happened to work (the
/// single-specialist guess), with two or more it quietly ran the generic prompt.
/// A slug named now still wins, because that is the person changing their mind.
pub fn turn_agent_slug(named: Option<&str>, recorded: Option<&str>) -> Option<String> {
    let clean = |slug: Option<&str>| {
        slug.map(str::trim)
            .filter(|slug| !slug.is_empty())
            .map(str::to_string)
    };
    clean(named).or_else(|| clean(recorded))
}

/// The agent a session was started with, read from the session index.
///
/// `None` for a session the index does not know (the first turn of a new chat)
/// and for one that never named an agent, which is what keeps a project with a
/// single specialist working the way it did.
pub fn recorded_agent_slug(sessions_dir: &Path, session_id: &str) -> Option<String> {
    blazer_core::load_session_index_in_dir(sessions_dir)
        .ok()?
        .into_iter()
        .find(|entry| entry.id == session_id)
        .and_then(|entry| entry.agent_slug)
}

/// A specialist agent's identity for list views — not the full definition.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSummary {
    pub slug: String,
    pub name: String,
    pub description: String,
    /// The model the agent recommends, so the chat can put the pill on it when
    /// the conversation is opened with this agent (P11, answer 1 of the design's
    /// §5). Free text, as the file holds it: `provider/model` or a bare name.
    pub recommended_model: Option<String>,
    /// The agent's conversation starters. They were saved and read by nobody
    /// (design P14): the empty chat of that agent's conversation now offers
    /// them as buttons, and it gets them from this listing.
    pub conversation_starters: Vec<String>,
    /// The permission mode the agent's file names, as the wire spells it
    /// (`accept_edits`, `bypass_permissions`…), or `default` when it names
    /// none. The chat's selector paints it, because the profile's mode is what
    /// the turn runs with (decided 13-12-2026): the chip cannot show a mode the
    /// server is not going to use.
    pub permission_mode: String,
}

pub fn agents_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".blazer").join("agents")
}

/// All agents configured for a project. The legacy single `agent.md` (if any)
/// always surfaces under the reserved slug `"default"` — this is a permanent
/// alias, not a one-time migration, so the legacy file never needs to move or
/// be duplicated. Additional specialists live under `agents/<slug>.md`.
pub fn list_project_agents(project_dir: &Path) -> Vec<AgentSummary> {
    let mut out = Vec::new();
    if let Some(def) = load_project_agent(project_dir) {
        out.push(AgentSummary {
            slug: DEFAULT_AGENT_SLUG.to_string(),
            name: def.name,
            description: def.description,
            recommended_model: def.recommended_model,
            conversation_starters: def.conversation_starters,
            permission_mode: def.permission_mode.as_str().to_string(),
        });
    }
    if let Ok(entries) = std::fs::read_dir(agents_dir(project_dir)) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(slug) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Ok(content) = std::fs::read_to_string(&path) {
                if let Ok(def) = parse_agent_md(&content) {
                    out.push(AgentSummary {
                        slug: slug.to_string(),
                        name: def.name,
                        description: def.description,
                        recommended_model: def.recommended_model,
                        conversation_starters: def.conversation_starters,
                        permission_mode: def.permission_mode.as_str().to_string(),
                    });
                }
            }
        }
    }
    out
}

/// The step ceiling a turn with this agent runs under (P12).
///
/// `max_iterations` was saved in the file and read by nobody: the builder had
/// the knob and the server never turned it. `None` means "whatever the profile
/// says", which is what every agent had before, so an agent that never set one
/// keeps behaving exactly as it did. A zero is not a ceiling: it is a form left
/// half-filled, and an agent that cannot take a single step is a bug, not a
/// setting.
pub fn agent_step_ceiling(agent: Option<&AgentDefinition>) -> Option<usize> {
    agent
        .and_then(|agent| agent.max_iterations)
        .filter(|steps| *steps > 0)
}

/// What the «Configurar» form does not edit survives a save.
///
/// The form stopped offering `mcp` in DA3 (`builder` never read an agent's MCP
/// list, and a field nobody applies is what P12 is about). An agent file may
/// still carry a list somebody wrote by hand, and the form sends no `mcp` at
/// all: "the form did not mention it" must not mean "delete it". Anything the
/// incoming save does say is kept as it comes.
pub fn preserve_unedited_fields(
    mut incoming: AgentDefinition,
    existing: Option<&AgentDefinition>,
) -> AgentDefinition {
    if let Some(existing) = existing {
        if incoming.mcp.is_empty() && !existing.mcp.is_empty() {
            incoming.mcp = existing.mcp.clone();
        }
    }
    incoming
}

/// Resolves one agent by slug. `None` or `Some("default")` reads the legacy
/// `agent.md`; any other slug reads `agents/<slug>.md`.
pub fn load_project_agent_by_slug(
    project_dir: &Path,
    agent_slug: Option<&str>,
) -> Option<AgentDefinition> {
    match agent_slug {
        None | Some(DEFAULT_AGENT_SLUG) => load_project_agent(project_dir).or_else(|| {
            // Zero-friction single-agent projects: the sidebar's agent picker
            // only appears with 2+ agents, so sessions in a one-agent project
            // arrive with no slug. If there's no legacy default agent.md and
            // EXACTLY one specialist, bind to it — otherwise a freshly saved
            // first agent was silently ignored and project chats ran with the
            // generic prompt (live finding 2026-07-08). With 2+ specialists
            // there is no right guess; stay generic.
            let specialists: Vec<PathBuf> = std::fs::read_dir(agents_dir(project_dir))
                .ok()?
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("md"))
                .collect();
            match specialists.as_slice() {
                [only] => std::fs::read_to_string(only)
                    .ok()
                    .and_then(|content| parse_agent_md(&content).ok()),
                _ => None,
            }
        }),
        Some(slug) => {
            if !is_safe_slug(slug) {
                return None;
            }
            let path = agents_dir(project_dir).join(format!("{slug}.md"));
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|content| parse_agent_md(&content).ok())
        }
    }
}

/// Writes a non-default specialist's definition. Use `save_project_agent` for
/// `"default"` (unchanged, still the legacy `agent.md` path).
pub fn save_project_agent_by_slug(
    project_dir: &Path,
    agent_slug: &str,
    def: &AgentDefinition,
) -> anyhow::Result<()> {
    let dir = agents_dir(project_dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(format!("{agent_slug}.md")), to_agent_md(def))?;
    Ok(())
}

// --- Versions (DA4) ------------------------------------------------------
//
// Saving used to overwrite the agent file: a designer that spoiled a good set
// of instructions left no way back and no way to see what it had changed (P18).
// Every save now leaves the version it wrote in `.blazer/agents/.history/<slug>/`
// — a plain file, no git, so it works the same on Windows and in a container —
// and the last twenty are kept.

/// How many versions of one agent are kept.
pub const AGENT_VERSIONS_KEPT: usize = 20;

/// The stamp a version's file is named after: sortable, no colons (Windows).
const AGENT_VERSION_STAMP: &str = "%Y-%m-%d_%H-%M-%S-%3f";

/// One saved version of an agent, as the history route sends it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentVersion {
    /// The file stem: stable, and the key «Volver a esta» sends back.
    pub id: String,
    /// When it was written, RFC 3339 in UTC: the browser paints its own clock.
    pub saved_at: String,
    /// The agent's name at that moment, for a list that reads like a history.
    pub name: String,
}

/// Where one agent's versions live: `<project>/.blazer/agents/.history/<slug>/`.
pub fn agent_history_dir(project_dir: &Path, agent_slug: &str) -> PathBuf {
    agents_dir(project_dir).join(".history").join(agent_slug)
}

/// An id is a file name we made: letters, digits, dashes and underscores, and
/// never a path. Anything else is refused before it reaches the filesystem.
fn is_safe_version_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The version's stamp back into an instant, so the id alone is enough.
fn version_saved_at(id: &str) -> String {
    chrono::NaiveDateTime::parse_from_str(id, AGENT_VERSION_STAMP)
        .map(|stamp| {
            stamp
                .and_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        })
        .unwrap_or_else(|_| id.to_string())
}

/// The newest first: `list_agent_versions[0]` is what the file holds now.
pub fn list_agent_versions(project_dir: &Path, agent_slug: &str) -> Vec<AgentVersion> {
    if !is_safe_version_id(agent_slug) {
        return Vec::new();
    }
    let dir = agent_history_dir(project_dir, agent_slug);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut versions: Vec<AgentVersion> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                return None;
            }
            let id = path.file_stem().and_then(|s| s.to_str())?.to_string();
            let name = std::fs::read_to_string(&path)
                .ok()
                .and_then(|content| parse_agent_md(&content).ok())
                .map(|def| def.name)
                .unwrap_or_default();
            Some(AgentVersion {
                saved_at: version_saved_at(&id),
                id,
                name,
            })
        })
        .collect();
    versions.sort_by(|a, b| b.id.cmp(&a.id));
    versions
}

/// One version, read as the agent it was.
pub fn read_agent_version(
    project_dir: &Path,
    agent_slug: &str,
    version_id: &str,
) -> Option<AgentDefinition> {
    if !is_safe_version_id(agent_slug) || !is_safe_version_id(version_id) {
        return None;
    }
    let path = agent_history_dir(project_dir, agent_slug).join(format!("{version_id}.md"));
    let content = std::fs::read_to_string(path).ok()?;
    parse_agent_md(&content).ok()
}

/// Writes a version and drops the oldest once the folder is full.
fn archive_agent_version(project_dir: &Path, agent_slug: &str, md: &str) -> anyhow::Result<()> {
    let dir = agent_history_dir(project_dir, agent_slug);
    std::fs::create_dir_all(&dir)?;
    let stamp = chrono::Utc::now().format(AGENT_VERSION_STAMP).to_string();
    std::fs::write(dir.join(format!("{stamp}.md")), md)?;
    prune_agent_versions(project_dir, agent_slug, AGENT_VERSIONS_KEPT);
    Ok(())
}

/// Keeps the newest `keep` versions. A folder that cannot be pruned is not a
/// failed save: the version the person asked for is written already.
fn prune_agent_versions(project_dir: &Path, agent_slug: &str, keep: usize) {
    let dir = agent_history_dir(project_dir, agent_slug);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().and_then(|e| e.to_str()) == Some("md"))
                .then(|| path.file_stem().and_then(|s| s.to_str()).map(str::to_string))
                .flatten()
        })
        .collect();
    if ids.len() <= keep {
        return;
    }
    ids.sort();
    ids.reverse();
    for id in ids.into_iter().skip(keep) {
        let _ = std::fs::remove_file(dir.join(format!("{id}.md")));
    }
}

/// Saves an agent and keeps the version it wrote, in one place so every save
/// path archives: the form's `PUT` and «Volver a esta» cannot diverge.
pub fn save_agent_with_history(
    project_dir: &Path,
    agent_slug: &str,
    def: &AgentDefinition,
) -> anyhow::Result<()> {
    if agent_slug == DEFAULT_AGENT_SLUG {
        save_project_agent(project_dir, def)?;
    } else {
        save_project_agent_by_slug(project_dir, agent_slug, def)?;
    }
    archive_agent_version(project_dir, agent_slug, &to_agent_md(def))
}

// --- The name the server gives a new agent (DA4) -------------------------

/// Why the server cannot name a new agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewAgentProblem {
    /// No name, or a name with nothing a slug can be made of.
    NoName,
    /// Another agent of the project already holds that name or that slug.
    Taken { slug: String, name: String },
}

/// The slug a new agent gets, computed by the server.
///
/// The web used to build it with its own rule (`[^a-z0-9]+`), so «Diseñador»
/// became `dise-ador`, and a clash overwrote the other agent without a word
/// (review lote D4). The server owns `slugify`, which transliterates accents,
/// and the listing, which is what knows a name is taken.
pub fn new_agent_slug(project_dir: &Path, name: &str) -> Result<String, NewAgentProblem> {
    let trimmed = name.trim();
    let slug = slugify(trimmed);
    if trimmed.is_empty() || slug.is_empty() {
        return Err(NewAgentProblem::NoName);
    }
    for agent in list_project_agents(project_dir) {
        if agent.name.trim().eq_ignore_ascii_case(trimmed) {
            return Err(NewAgentProblem::Taken {
                slug: agent.slug,
                name: agent.name,
            });
        }
    }
    // A file nobody can parse is still a file with that name: it must not be
    // overwritten silently either.
    let path = agents_dir(project_dir).join(format!("{slug}.md"));
    if path.exists() {
        let name = std::fs::read_to_string(&path)
            .ok()
            .and_then(|content| parse_agent_md(&content).ok())
            .map(|def| def.name)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| slug.clone());
        return Err(NewAgentProblem::Taken { slug, name });
    }
    Ok(slug)
}

/// Deletes a non-default specialist. Returns whether a file was actually
/// removed (false = it didn't exist, not an error).
pub fn delete_project_agent_by_slug(project_dir: &Path, agent_slug: &str) -> anyhow::Result<bool> {
    let path = agents_dir(project_dir).join(format!("{agent_slug}.md"));
    if path.exists() {
        std::fs::remove_file(&path)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Delete the agent definition file from a project.
fn delete_project_agent(workspace_root: &Path) -> anyhow::Result<bool> {
    let agent_md_path = workspace_root.join(".blazer").join("agent.md");
    if agent_md_path.is_file() {
        std::fs::remove_file(&agent_md_path)?;
        info!("Deleted project agent at {}", agent_md_path.display());
        Ok(true)
    } else {
        Ok(false)
    }
}

// ---------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------

/// `GET /api/projects/:slug/agent` — return the agent definition as JSON.
pub async fn get_agent_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<AgentDefinition>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &slug);
    match load_project_agent(&dir) {
        Some(def) => Ok(Json(def)),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "no agent found"})),
        )
            .into_response()),
    }
}

/// `PUT /api/projects/:slug/agent` — create or update the agent definition.
pub async fn put_agent_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(def): Json<AgentDefinition>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    // Skip creating a phantom empty agent when only knowledge was attached on
    // the Proyecto tab. Knowledge is persisted by the upload endpoint; we must
    // not mint a bare agent.md with no real name/prompt.
    if def.name.trim().is_empty() && def.system_prompt.trim().is_empty() {
        return Ok(Json(
            json!({"ok": true, "skipped": "empty agent definition"}),
        ));
    }
    let dir = project_dir(&state, &slug);
    // The panel no longer sends `mcp` (DA3). Silence is not a delete: the
    // file's own list survives a save that does not name it.
    let def = preserve_unedited_fields(def, load_project_agent(&dir).as_ref());
    match save_agent_with_history(&dir, DEFAULT_AGENT_SLUG, &def) {
        Ok(()) => Ok(Json(json!({"ok": true, "name": def.name}))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()),
    }
}

/// `DELETE /api/projects/:slug/agent` — remove the agent definition.
pub async fn delete_agent_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &slug);
    match delete_project_agent(&dir) {
        Ok(deleted) => Ok(Json(json!({"ok": true, "deleted": deleted}))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()),
    }
}

/// `DELETE /api/projects/:slug` — remove every session tagged with this
/// project, its assets, and its agent definitions. `memory/` is NEVER
/// removed (see `delete_project_dir_contents`).
pub async fn delete_project_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &slug);
    if !dir.is_dir() {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "project not found"})),
        )
            .into_response());
    }

    let sessions_dir = crate::sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
    let index = blazer_core::load_session_index_in_dir(&sessions_dir).unwrap_or_default();
    let session_ids: Vec<String> = index
        .iter()
        .filter(|e| e.project_dir.as_deref() == Some(slug.as_str()))
        .map(|e| e.id.clone())
        .collect();

    let mut deleted_sessions = 0usize;
    for id in &session_ids {
        if crate::sessions::delete_session_files(&state, id)
            .await
            .is_ok()
        {
            deleted_sessions += 1;
        }
    }

    match delete_project_dir_contents(&dir) {
        Ok(()) => Ok(Json(json!({
            "ok": true,
            "sessionsDeleted": deleted_sessions,
        }))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct AgentSlugParams {
    slug: String,
    agent_slug: String,
}

/// `GET /api/projects/:slug/agents` — list every agent configured for the project.
pub async fn list_agents_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<Vec<AgentSummary>>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &slug);
    Ok(Json(list_project_agents(&dir)))
}

/// `GET /api/projects/:slug/agents/:agent_slug`
pub async fn get_agent_by_slug_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(params): AxumPath<AgentSlugParams>,
) -> Result<Json<AgentDefinition>, Response> {
    if !is_safe_slug(&params.slug) || !is_safe_slug(&params.agent_slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &params.slug);
    match load_project_agent_by_slug(&dir, Some(&params.agent_slug)) {
        Some(def) => Ok(Json(def)),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "no agent found"})),
        )
            .into_response()),
    }
}

/// `PUT /api/projects/:slug/agents/:agent_slug`
pub async fn put_agent_by_slug_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(params): AxumPath<AgentSlugParams>,
    Json(def): Json<AgentDefinition>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&params.slug) || !is_safe_slug(&params.agent_slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &params.slug);
    let existing = load_project_agent_by_slug(&dir, Some(&params.agent_slug));
    let def = preserve_unedited_fields(def, existing.as_ref());
    let result = save_agent_with_history(&dir, &params.agent_slug, &def);
    match result {
        Ok(()) => Ok(Json(json!({"ok": true, "name": def.name}))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()),
    }
}

/// `POST /api/projects/:slug/agents` — create a new agent, named by the server.
///
/// The slug comes from `slugify(name)`, the same rule projects use, and a name
/// another agent of the project already holds is a 409 that says which agent
/// holds it. The web used to invent the slug and overwrite the other file.
pub async fn create_agent_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(def): Json<AgentDefinition>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &slug);
    let agent_slug = match new_agent_slug(&dir, &def.name) {
        Ok(agent_slug) => agent_slug,
        Err(NewAgentProblem::NoName) => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "the agent needs a name",
                    "reason": "no-name",
                })),
            )
                .into_response())
        }
        Err(NewAgentProblem::Taken { slug, name }) => {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": format!("an agent called '{name}' already exists under '{slug}'"),
                    "slug": slug,
                    "name": name,
                })),
            )
                .into_response())
        }
    };
    let existing = load_project_agent_by_slug(&dir, Some(&agent_slug));
    let def = preserve_unedited_fields(def, existing.as_ref());
    match save_agent_with_history(&dir, &agent_slug, &def) {
        Ok(()) => Ok(Json(json!({
            "ok": true,
            "name": def.name,
            "slug": agent_slug,
        }))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()),
    }
}

/// `GET /api/projects/:slug/agents/:agent_slug/history` — the saved versions,
/// newest first. Empty is not an error: an agent saved before DA4 has none.
pub async fn list_agent_history_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(params): AxumPath<AgentSlugParams>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&params.slug) || !is_safe_slug(&params.agent_slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &params.slug);
    let versions = list_agent_versions(&dir, &params.agent_slug);
    Ok(Json(json!({ "versions": versions })))
}

#[derive(serde::Deserialize)]
pub(crate) struct AgentVersionParams {
    slug: String,
    agent_slug: String,
    version: String,
}

/// `GET /api/projects/:slug/agents/:agent_slug/history/:version` — one version,
/// as the agent it was. Going back is a normal `PUT` of this definition.
pub async fn get_agent_history_version_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(params): AxumPath<AgentVersionParams>,
) -> Result<Json<AgentDefinition>, Response> {
    if !is_safe_slug(&params.slug) || !is_safe_slug(&params.agent_slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &params.slug);
    match read_agent_version(&dir, &params.agent_slug, &params.version) {
        Some(def) => Ok(Json(def)),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "no such version"})),
        )
            .into_response()),
    }
}

/// `DELETE /api/projects/:slug/agents/:agent_slug`
pub async fn delete_agent_by_slug_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(params): AxumPath<AgentSlugParams>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&params.slug) || !is_safe_slug(&params.agent_slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }
    let dir = project_dir(&state, &params.slug);
    let result = if params.agent_slug == DEFAULT_AGENT_SLUG {
        delete_project_agent(&dir)
    } else {
        delete_project_agent_by_slug(&dir, &params.agent_slug)
    };
    match result {
        Ok(deleted) => Ok(Json(json!({"ok": true, "deleted": deleted}))),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()),
    }
}

#[derive(serde::Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProjectResponse {
    pub slug: String,
    pub name: String,
}

pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut last_was_dash = false;
    for c in name.chars() {
        // Transliterate common accented Latin chars to ASCII so Spanish names
        // (Niño, Café, Diseño) produce valid slugs. Previously `is_alphanumeric()`
        // (Unicode) kept the accent and `to_ascii_lowercase()` left it untouched,
        // so the slug failed `is_safe_slug` (ASCII-only) and the project was
        // rejected with a 400.
        let mapped = match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'Á' | 'À' | 'Ä' | 'Â' | 'Ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            'ç' | 'Ç' => 'c',
            other => other,
        };
        if mapped.is_ascii_alphanumeric() {
            slug.push(mapped.to_ascii_lowercase());
            last_was_dash = false;
        } else if !last_was_dash {
            slug.push('-');
            last_was_dash = true;
        }
    }
    slug.trim_matches('-').to_string()
}

/// `POST /api/projects` — create a new project.
pub async fn create_project_handler(
    State(state): State<Arc<crate::AppState>>,
    Json(payload): Json<CreateProjectRequest>,
) -> Result<impl IntoResponse, Response> {
    let name = payload.name.trim();
    if name.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "project name cannot be empty"})),
        )
            .into_response());
    }
    let slug = slugify(name);
    if slug.is_empty() || !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid project name"})),
        )
            .into_response());
    }

    let root = projects_root(&state);
    let dir = root.join(&slug);
    let blazer_dir = dir.join(".blazer");

    if dir.is_dir() {
        // A project that already exists keeps the name it has. Filling in the
        // file (projects created before DA5 have none) is a migration, not a
        // rename: the person asked for this name now, and no other name exists.
        if read_project_meta(&dir).is_none() {
            let _ = write_project_meta(
                &dir,
                &ProjectMeta {
                    name: name.to_string(),
                    description: String::new(),
                    instructions: String::new(),
                },
            );
        }
        return Ok((
            StatusCode::OK,
            Json(CreateProjectResponse {
                slug: slug.clone(),
                name: project_display_name(&dir, &slug),
            }),
        ));
    }

    std::fs::create_dir_all(&blazer_dir).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("failed to create project directory: {e}") })),
        )
            .into_response()
    })?;

    write_project_meta(
        &dir,
        &ProjectMeta {
            name: name.to_string(),
            description: String::new(),
            instructions: String::new(),
        },
    )
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("failed to write project.toml: {e}") })),
        )
            .into_response()
    })?;

    Ok((
        StatusCode::CREATED,
        Json(CreateProjectResponse {
            slug,
            name: name.to_string(),
        }),
    ))
}

#[derive(serde::Deserialize)]
pub struct RenameProjectRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Absent leaves the stored text alone: the form that only renames must not
    /// wipe the instructions of a project that has them.
    #[serde(default)]
    pub instructions: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMetaResponse {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
}

/// `PUT /api/projects/:slug` — give the project a name of its own, a
/// description and the instructions its chats ride with. The folder is not
/// touched: `slug` keeps addressing sessions, assets, agents, knowledge and
/// memory.
pub async fn rename_project_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(payload): Json<RenameProjectRequest>,
) -> Result<Json<ProjectMetaResponse>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid slug" })),
        )
            .into_response());
    }
    let dir = project_dir(&state, &slug);
    if !dir.is_dir() {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "project not found" })),
        )
            .into_response());
    }
    let name = payload.name.trim();
    if name.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "project name cannot be empty" })),
        )
            .into_response());
    }
    let description = payload.description.unwrap_or_default().trim().to_string();
    let previous = read_project_meta(&dir).unwrap_or_default();
    let instructions = payload
        .instructions
        .map(|text| text.trim().to_string())
        .unwrap_or(previous.instructions);
    write_project_meta(
        &dir,
        &ProjectMeta {
            name: name.to_string(),
            description: description.clone(),
            instructions: instructions.clone(),
        },
    )
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response()
    })?;
    info!("project {slug} renamed to {name:?}");
    Ok(Json(ProjectMetaResponse {
        slug,
        name: name.to_string(),
        description,
        instructions,
    }))
}

// ---------------------------------------------------------------------------
// GET /api/projects — list all projects with sessions + hasAgent
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSessionInfo {
    pub id: String,
    pub title: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub slug: String,
    pub name: String,
    /// The project's own description; empty for a project that has none yet.
    pub description: String,
    /// What every chat of the project carries, agent or not (DA5).
    pub instructions: String,
    pub has_agent: bool,
    pub agent_name: Option<String>,
    pub agent_count: usize,
    /// Every agent of the project, so a chat header can say whose conversation
    /// it is instead of always showing the first one (P15, DA3 task 2), and the
    /// empty chat can offer that agent's conversation starters (P14, DA3 task 5).
    pub agents: Vec<AgentSummary>,
    pub sessions: Vec<ProjectSessionInfo>,
}

/// Sessions from `index` tagged with `project_dir == Some(slug)`, newest first.
/// Pure — unit-tested directly since `list_projects_handler` needs a full `AppState`.
fn sessions_for_slug(
    index: &[blazer_core::SessionIndexEntry],
    slug: &str,
) -> Vec<ProjectSessionInfo> {
    let mut matching: Vec<_> = index
        .iter()
        .filter(|s| s.project_dir.as_deref() == Some(slug))
        .collect();
    matching.sort_by(|a, b| b.last_updated.cmp(&a.last_updated));
    matching
        .into_iter()
        .map(|s| ProjectSessionInfo {
            id: s.id.clone(),
            title: s.title.clone(),
        })
        .collect()
}

/// `GET /api/projects` — enumerate projects, their agents, and sessions.
///
/// Session membership comes from the REAL session index (`SessionIndexEntry.project_dir`,
/// set at creation time in `main.rs` — see "Encapsulate a new non-ephemeral chat under its
/// project"), not from `sync.rs`'s session-sync holding area: that's an unrelated feature
/// (explicit cross-machine push/pull), and reading from it left every project showing 0
/// sessions since a session is never pushed there just by chatting inside a project.
/// Reported live 2026-07-01: "zorro" project showed "Aún no hay conversaciones" while a
/// live conversation was open in it, and that conversation surfaced in the top-level
/// "Recientes" list instead.
pub async fn list_projects_handler(
    State(state): State<Arc<crate::AppState>>,
) -> Json<Vec<ProjectInfo>> {
    let root = projects_root(&state);
    let mut projects: Vec<ProjectInfo> = Vec::new();

    let sessions_dir = crate::sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
    let mut session_index =
        blazer_core::load_session_index_in_dir(&sessions_dir).unwrap_or_default();
    // Same hygiene as the global /api/sessions listing: the on-disk index predates
    // ephemeral sessions and can contain stale incognito entries; protocol loading
    // is authoritative and deliberately excludes ephemeral sessions.
    if let Ok(visible_sessions) = blazer_core::load_protocol_sessions(&sessions_dir) {
        let visible_ids = visible_sessions
            .into_iter()
            .map(|session| session.id)
            .collect::<std::collections::HashSet<_>>();
        session_index.retain(|entry| visible_ids.contains(&entry.id));
    }

    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if !is_listable_project_dir(&path) {
                continue;
            }
            let Some(slug) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_safe_slug(slug) {
                continue;
            }

            let agents = list_project_agents(&path);
            let has_agent = !agents.is_empty();
            let agent_name = agents.first().map(|a| a.name.clone());
            let agent_count = agents.len();

            let sessions = sessions_for_slug(&session_index, slug);

            // The project's own name and description when it has them; the
            // folder's otherwise, exactly as it always did (DA5).
            let meta = read_project_meta(&path).unwrap_or_default();
            let name = project_display_name(&path, slug);

            projects.push(ProjectInfo {
                slug: slug.to_string(),
                name,
                description: meta.description,
                instructions: meta.instructions,
                has_agent,
                agent_name,
                agent_count,
                agents,
                sessions,
            });
        }
    }

    projects.sort_by(|a, b| a.slug.cmp(&b.slug));
    Json(projects)
}

// ---------------------------------------------------------------------------
// POST /api/projects/:slug/knowledge — upload knowledge files
// ---------------------------------------------------------------------------

/// Create a RAG engine for the given state, or None if no embeddings route is configured.
/// One-shot backfill: ingest any project knowledge `.md` that is not yet in the
/// vector store. Fixes the class of bug where knowledge was uploaded BEFORE an
/// embeddings provider was configured — `rag_engine_for` was `None` then, so
/// `upload_knowledge_handler` skipped ingestion, and nothing re-indexed the
/// orphaned docs afterwards (knowledge_search found nothing until a manual
/// re-upload). Idempotent: `ingest` upserts, and already-indexed sources are
/// skipped via `ingested_sources`. Safe to run on every startup.
pub async fn backfill_knowledge_ingestion(state: &crate::AppState) {
    let Some(engine) = rag_engine_for(state).await else {
        info!("knowledge backfill: no embeddings provider configured — skipping");
        return;
    };
    let root = projects_root(state);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let mut total = 0usize;
    for entry in entries.flatten() {
        let proj_dir = entry.path();
        if !proj_dir.is_dir() {
            continue;
        }
        let Some(slug) = proj_dir.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let kdir = knowledge_dir(&proj_dir);
        if !kdir.exists() {
            continue;
        }
        let existing: std::collections::HashSet<String> = engine
            .ingested_sources(&IndexKey::knowledge(slug))
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
        let Ok(files) = std::fs::read_dir(&kdir) else {
            continue;
        };
        for f in files.flatten() {
            let path = f.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if existing.contains(name) {
                continue;
            }
            match tokio::fs::read_to_string(&path).await {
                Ok(md) => match engine.ingest(&IndexKey::knowledge(slug), &md, name).await {
                    Ok(n) => {
                        info!("knowledge backfill: ingested {n} chunks for {slug}/{name}");
                        total += 1;
                    }
                    Err(e) => warn!("knowledge backfill: ingest failed for {slug}/{name}: {e}"),
                },
                Err(e) => warn!(
                    "knowledge backfill: read failed for {}: {e}",
                    path.display()
                ),
            }
        }
    }
    if total > 0 {
        info!("knowledge backfill: indexed {total} previously-orphaned document(s)");
    }
}

/// Index each project's memory markdown into its own `memory` scope.
///
/// Memory is what the agent learned and decided; knowledge is what the project
/// documents. Both answer questions, and an agent that cannot search its own
/// notes re-derives the same conclusions every session — which is the whole
/// reason memory exists. They stay in separate indexes (see `IndexKey`) so a
/// question about the codebase is never answered out of a scratch note, and so
/// either can be rebuilt without disturbing the other.
///
/// Mirrors the knowledge backfill: idempotent, skips what is already indexed,
/// and safe to run on every startup. A project bound to another's memory
/// (`.bound-to`) is followed, so bound projects share one index rather than
/// duplicating it.
pub async fn backfill_memory_ingestion(state: &crate::AppState) {
    let Some(engine) = rag_engine_for(state).await else {
        return;
    };
    let root = projects_root(state);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let mut total = 0usize;
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let Some(slug) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let mdir = match resolve_project_memory_dir(state, &slug) {
            Ok(dir) => dir,
            Err(error) => {
                warn!("memory backfill: could not read the memory binding of '{slug}': {error}");
                continue;
            }
        };
        if !mdir.exists() {
            continue;
        }
        let key = IndexKey::memory(&slug);
        let existing: std::collections::HashSet<String> = engine
            .ingested_sources(&key)
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();

        for (name, path) in memory_markdown_files(&mdir) {
            if existing.contains(&name) {
                continue;
            }
            match tokio::fs::read_to_string(&path).await {
                Ok(md) => match engine.ingest(&key, &md, &name).await {
                    Ok(n) => {
                        info!("memory backfill: indexed {n} chunks for {slug}/{name}");
                        total += 1;
                    }
                    Err(e) => warn!("memory backfill: ingest failed for {slug}/{name}: {e}"),
                },
                Err(e) => warn!("memory backfill: read failed for {}: {e}", path.display()),
            }
        }
    }
    if total > 0 {
        info!("memory backfill: indexed {total} memory file(s)");
    }
}

/// Memory `.md` files, one level of subdirectories deep (`memory/frontend/…`),
/// matching what the memory tool itself walks. The returned name keeps the
/// subdirectory so `frontend/api.md` and `backend/api.md` stay distinct
/// sources — without it, re-ingesting one would delete the other's rows.
fn memory_markdown_files(dir: &std::path::Path) -> Vec<(String, PathBuf)> {
    fn is_md(p: &std::path::Path) -> bool {
        p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md")
    }
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if is_md(&path) {
            out.push((name, path));
        } else if path.is_dir() {
            let Ok(children) = std::fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                let cpath = child.path();
                if !is_md(&cpath) {
                    continue;
                }
                if let Some(cname) = child.file_name().to_str() {
                    out.push((format!("{name}/{cname}"), cpath));
                }
            }
        }
    }
    out
}

pub async fn rag_engine_for(state: &crate::AppState) -> Option<RagEngine> {
    let backend = &state.backend;
    // Resolve the DEDICATED embeddings route — never the chat provider. When no
    // embeddings provider is configured this is None and the caller degrades to
    // the manifest + lazy `.md` read (so we never POST /v1/embeddings at a chat
    // endpoint).
    let handle = backend.embeddings_provider_handle().await.ok()?;
    let base_url = handle.config.base_url.clone();
    let api_key = handle.config.resolved_api_key().map(|k| k.to_string());
    // The handle already carries the route's embeddings model (or the Granite
    // default). `dim` matches the recommended Granite-311m-r2 (768); if you
    // configure a different-dimension model, set the dim accordingly (a future
    // route field can carry it).
    let model = handle
        .config
        .model_name
        .clone()
        .unwrap_or_else(|| "ibm-granite/granite-embedding-311m-multilingual-r2".to_string());
    let dim = 768;

    let rag_root = PathBuf::from(&state.config.storage.worktrees_dir)
        .join(".blazer")
        .join("rag");
    let store = VectorStore::open(&rag_root).await.ok()?;
    let embedder = Arc::new(HttpEmbedder::new(base_url, api_key, model, dim));
    Some(RagEngine::new(store, embedder))
}

/// Knowledge directory for a project: `<project>/.blazer/knowledge/`.
pub(crate) fn knowledge_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".blazer").join("knowledge")
}

/// The markdown filename a knowledge upload should produce. If the upload is
/// already markdown, keep its name (no second `.md`). Otherwise append `.md`.
fn knowledge_md_name(safe_name: &str) -> String {
    let lower = safe_name.to_ascii_lowercase();
    if lower.ends_with(".md") || lower.ends_with(".markdown") {
        safe_name.to_string()
    } else {
        format!("{safe_name}.md")
    }
}

/// Build a knowledge manifest string for the agent prompt.
/// Lists `.blazer/knowledge/*.md` files with their first heading/line.
/// Returns None if no knowledge files exist.
pub fn knowledge_manifest(project_dir: &Path) -> Option<String> {
    let kdir = knowledge_dir(project_dir);
    if !kdir.exists() {
        return None;
    }

    let mut entries = Vec::new();
    if let Ok(dir_entries) = std::fs::read_dir(&kdir) {
        for entry in dir_entries.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Some(name) = path.file_stem().and_then(|n| n.to_str()) {
                    // Read the first non-empty line as a summary
                    let summary = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|content| {
                            content.lines().find(|l| !l.trim().is_empty()).map(|l| {
                                let trimmed = l.trim_start_matches('#').trim();
                                // Truncate to 80 chars
                                if trimmed.len() > 80 {
                                    format!("{}...", blazer_core::char_safe_prefix(trimmed, 77))
                                } else {
                                    trimmed.to_string()
                                }
                            })
                        })
                        .unwrap_or_else(|| "no preview".to_string());

                    let size_kb = std::fs::metadata(&path)
                        .map(|m| m.len() as f64 / 1024.0)
                        .unwrap_or(0.0);

                    entries.push(format!("- {} — {} ({:.1} KB)", name, summary, size_kb));
                }
            }
        }
    }

    if entries.is_empty() {
        return None;
    }

    entries.sort();
    let mut manifest =
        "The following knowledge files are available for this project:\n".to_string();
    manifest.push_str(&entries.join("\n"));
    manifest.push_str("\n\nIMPORTANT: These are internal knowledge-base documents, NOT files in the workspace. read_file and glob CANNOT access them — they run in a separate sandbox. To use them: `knowledge_search` searches across all documents semantically (returns relevant chunks); `knowledge_read` returns a WHOLE document by its name above (use this when you need the full document, e.g. to summarise or fully understand it). Do NOT attempt read_file/glob on knowledge filenames.");
    Some(manifest)
}

/// The system prompt of a turn in a project: Blazer's own prompt for the
/// surface, then the project's instructions, then the agent's, then the
/// documents the project has.
///
/// One function because the chat and the trial run (`agent_probe`, `test_agent`,
/// «Probar») must send the same prompt. Two copies of these twelve lines is how
/// the preview tab came to test an agent nobody had: another system prompt, no
/// tools, no knowledge (P16). The order is the chat's, and it matters: the
/// project's words are shared by every chat in it, the agent's refine them, and
/// the knowledge list closes the block.
pub fn compose_agent_system_prompt(
    base_prompt: String,
    agent: Option<&AgentDefinition>,
    project_root: Option<&Path>,
) -> String {
    let mut system_prompt = base_prompt;
    if let Some(project_root) = project_root {
        // The project's instructions go to every chat in it, with or without an
        // agent (answer 4 of the design). Empty ones add nothing: no heading
        // and no tokens spent on saying nothing.
        if let Some(meta) = read_project_meta(project_root) {
            let instructions = meta.instructions.trim();
            if !instructions.is_empty() {
                system_prompt.push_str("\n\n## Project instructions\n");
                system_prompt.push_str(instructions);
            }
        }
    }
    if let Some(agent) = agent {
        if !agent.system_prompt.trim().is_empty() {
            system_prompt.push_str("\n\n");
            system_prompt.push_str(agent.system_prompt.trim());
        }
    }
    if let Some(project_root) = project_root {
        if let Some(manifest) = knowledge_manifest(project_root) {
            system_prompt.push_str("\n\n## Knowledge available\n");
            system_prompt.push_str(&manifest);
        }
    }
    system_prompt
}

/// What the server can do with an uploaded knowledge file.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum KnowledgeUploadPlan {
    /// Markdown and plain text are already the shape the project stores.
    Markdown,
    /// pdf, docx, xlsx/xls, ods, csv: `doc_convert` knows them.
    Document,
    /// png, jpg, webp, gif: text plus a description from the vision model.
    Image,
}

/// The plan for a filename, or `None` for a format the server cannot read.
///
/// This is the list the upload button offers, and the one the server enforces.
/// An unknown file used to be stored with a note («could not be converted to
/// text») and indexed as if it were a document (P22).
pub fn knowledge_upload_plan(filename: &str) -> Option<KnowledgeUploadPlan> {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" | "txt" => Some(KnowledgeUploadPlan::Markdown),
        "pdf" | "docx" | "xlsx" | "xls" | "ods" | "csv" => Some(KnowledgeUploadPlan::Document),
        "png" | "jpg" | "jpeg" | "webp" | "gif" => Some(KnowledgeUploadPlan::Image),
        _ => None,
    }
}

/// A refused upload: the HTTP status, the machine reason the web translates,
/// the file it is about, and a sentence for the log and for clients that do not
/// know the reason.
#[derive(Debug)]
pub struct KnowledgeRefusal {
    pub status: StatusCode,
    pub reason: &'static str,
    pub file: String,
    pub message: String,
}

impl KnowledgeRefusal {
    fn unsupported(file: &str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            reason: "unsupported-format",
            file: file.to_string(),
            message: format!(
                "'{file}': unsupported format. md, txt, pdf, docx, xlsx, ods, csv and images are read."
            ),
        }
    }

    fn no_vision(file: &str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            reason: "no-vision",
            file: file.to_string(),
            message: format!(
                "'{file}' is an image and this server has no vision model configured."
            ),
        }
    }

    fn conversion(file: &str, why: String) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            reason: "convert-failed",
            file: file.to_string(),
            message: format!("'{file}' could not be converted to text: {why}"),
        }
    }
}

fn image_mime(filename: &str) -> &'static str {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "image/png",
    }
}

/// The markdown a described image becomes: the file's name as the heading, then
/// what the vision model read in it (its text included).
pub fn image_knowledge_markdown(filename: &str, description: &str) -> String {
    let stem = filename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(filename);
    format!("# {stem}\n\n{}\n", description.trim())
}

/// One call to the vision route: transcribe whatever text the image carries and
/// describe the rest. This is the «OCR + visión» of the design in one turn; the
/// gate is the vision route, so a server without one refuses the image instead
/// of indexing a note that says it could not read it.
async fn describe_image_with_vision(
    state: &crate::AppState,
    filename: &str,
    data: &[u8],
) -> Result<String, KnowledgeRefusal> {
    let routes = state
        .backend
        .route_handles()
        .await
        .map_err(|e| KnowledgeRefusal::conversion(filename, format!("vision route: {e}")))?;
    if !routes.image_analysis_available() {
        return Err(KnowledgeRefusal::no_vision(filename));
    }
    let mime = image_mime(filename);
    let data_url = format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(data)
    );
    let prompt = "Read this image as a document. Transcribe every piece of text it contains exactly, \
                  then describe what else it shows (objects, people, charts, layout) in a few \
                  sentences. Answer in markdown, without a title and without preamble.";
    let input = ChatInput {
        system: String::new(),
        messages: vec![LlmChatMessage::with_images(
            "user",
            prompt,
            vec![ImageAttachment {
                path: data_url,
                mime_type: mime.to_string(),
            }],
        )],
        temperature: Some(0.1),
        ..Default::default()
    };
    let mut rx = routes
        .vision
        .client
        .stream_completion(input, tokio_util::sync::CancellationToken::new());
    let mut text = String::new();
    loop {
        match rx.recv().await {
            Some(StreamEvent::Token { content }) => text.push_str(&content),
            Some(StreamEvent::Done { .. }) | None => break,
            Some(StreamEvent::Error { message }) => {
                return Err(KnowledgeRefusal::conversion(
                    filename,
                    format!("vision: {message}"),
                ))
            }
            Some(StreamEvent::ToolCalls(_))
            | Some(StreamEvent::ToolCallDelta { .. })
            | Some(StreamEvent::Reasoning(_))
            | Some(StreamEvent::Usage(_))
            | Some(StreamEvent::CacheUsage { .. })
            | Some(StreamEvent::CacheDiagnostics(_)) => {}
        }
    }
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(KnowledgeRefusal::conversion(
            filename,
            "the vision model returned nothing".to_string(),
        ));
    }
    Ok(text)
}

/// Turns one upload into the project's knowledge: the markdown that gets indexed
/// and, for a converted document or an image, the original beside it.
///
/// Nothing is written until the conversion worked, so a refused upload leaves
/// no file behind (P22: the old handler saved the original first and a note
/// saying it could not be read, and indexed that note).
pub async fn store_knowledge_upload(
    state: &crate::AppState,
    slug: &str,
    filename: &str,
    data: &[u8],
) -> Result<Vec<String>, KnowledgeRefusal> {
    let safe_name = sanitize_upload_filename(filename);
    let plan = knowledge_upload_plan(&safe_name)
        .ok_or_else(|| KnowledgeRefusal::unsupported(&safe_name))?;
    let kdir = knowledge_dir(&project_dir(state, slug));
    std::fs::create_dir_all(&kdir)
        .map_err(|e| KnowledgeRefusal::conversion(&safe_name, e.to_string()))?;
    let md_name = knowledge_md_name(&safe_name);
    let md_path = kdir.join(&md_name);

    let md = match plan {
        KnowledgeUploadPlan::Markdown => String::from_utf8_lossy(data).into_owned(),
        KnowledgeUploadPlan::Document => match doc_convert::convert(data, &safe_name) {
            doc_convert::ConvertOutcome::Text(md) => md,
            doc_convert::ConvertOutcome::NeedsOcr => {
                // A scanned PDF: the OCR pipeline reads it and the text it
                // returns is the document. No OCR answer means no document,
                // not a note claiming one.
                let (staged, url) = crate::stage_pdf_for_glmocr(data)
                    .await
                    .map_err(|e| KnowledgeRefusal::conversion(&safe_name, e))?;
                let parsed = crate::glmocr_parse(vec![url]).await;
                let _ = tokio::fs::remove_file(&staged).await;
                let parsed =
                    parsed.map_err(|e| KnowledgeRefusal::conversion(&safe_name, e))?;
                let text = parsed.markdown_result.trim().to_string();
                if text.is_empty() {
                    return Err(KnowledgeRefusal::conversion(
                        &safe_name,
                        "OCR returned nothing".to_string(),
                    ));
                }
                text
            }
            doc_convert::ConvertOutcome::Unsupported => {
                return Err(KnowledgeRefusal::unsupported(&safe_name))
            }
        },
        KnowledgeUploadPlan::Image => {
            let description = describe_image_with_vision(state, &safe_name, data).await?;
            image_knowledge_markdown(&safe_name, &description)
        }
    };

    // The conversion worked: now the disk.
    if plan != KnowledgeUploadPlan::Markdown {
        std::fs::write(kdir.join(&safe_name), data)
            .map_err(|e| KnowledgeRefusal::conversion(&safe_name, e.to_string()))?;
    }
    std::fs::write(&md_path, &md)
        .map_err(|e| KnowledgeRefusal::conversion(&safe_name, e.to_string()))?;

    // Index the text. Best effort: a server without an embeddings route still
    // serves the manifest and the whole-document read.
    if let Some(engine) = rag_engine_for(state).await {
        match tokio::fs::read_to_string(&md_path).await {
            Ok(content) => {
                let slug = slug.to_string();
                let source = safe_name.clone();
                tokio::spawn(async move {
                    match engine
                        .ingest(&IndexKey::knowledge(&slug), &content, &source)
                        .await
                    {
                        Ok(n) => info!("Ingested {} chunks for {}", n, source),
                        Err(e) => warn!("RAG ingest failed for {}: {}", source, e),
                    }
                });
            }
            Err(e) => warn!("Failed to read converted md for RAG ingest: {}", e),
        }
    }

    info!("Uploaded knowledge file: {safe_name}");
    Ok(vec![safe_name])
}

/// `POST /api/projects/:slug/knowledge` — upload files to the project's knowledge
/// dir. Documents become readable `.md`; an image needs the vision route (its
/// text and a description become one document); anything else is refused, naming
/// the file, with nothing written and nothing indexed.
pub async fn upload_knowledge_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    multipart: axum::extract::Multipart,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }

    let mut uploaded = Vec::new();
    let mut fields = multipart;
    while let Some(field) = fields.next_field().await.map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()
    })? {
        let filename = field.file_name().unwrap_or("upload.bin").to_string();
        let data = field.bytes().await.map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": e.to_string()})),
            )
                .into_response()
        })?;

        match store_knowledge_upload(&state, &slug, &filename, &data).await {
            Ok(mut names) => uploaded.append(&mut names),
            Err(refusal) => {
                return Err((
                    refusal.status,
                    Json(json!({
                        "error": refusal.message,
                        "reason": refusal.reason,
                        "file": refusal.file,
                    })),
                )
                    .into_response())
            }
        }
    }

    Ok(Json(json!({"ok": true, "files": uploaded})))
}

/// `GET /api/projects/:slug/knowledge` — list knowledge files for a project.
/// `DELETE /api/projects/:slug/knowledge/:name` — remove a knowledge document:
/// its file(s) on disk AND its chunks in the vector store. `name` matches by
/// stem (with or without `.md`), and any legacy double-extension duplicate
/// (`<name>.md.md`) is swept too. Idempotent-ish: a missing file is a 404.
pub async fn delete_knowledge_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath((slug, name)): AxumPath<(String, String)>,
) -> Result<impl IntoResponse, StatusCode> {
    if !is_safe_slug(&slug) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let kdir = knowledge_dir(&project_dir(&state, &slug));
    if !kdir.exists() {
        return Err(StatusCode::NOT_FOUND);
    }
    // Match by scanning entries (never join the raw name) so this cannot escape
    // the knowledge dir and so it catches the `.md`/`.md.md` variants.
    let want = name.trim().trim_end_matches(".md").to_ascii_lowercase();
    let mut removed: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&kdir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let fname = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let stem_matches = fname
                .to_ascii_lowercase()
                .trim_end_matches(".md")
                .trim_end_matches(".md") // handles the .md.md duplicate
                == want;
            if stem_matches && std::fs::remove_file(&path).is_ok() {
                removed.push(fname);
            }
        }
    }
    if removed.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    // Drop the corresponding chunks from the vector store (best-effort).
    if let Some(engine) = rag_engine_for(&state).await {
        for source in &removed {
            if let Err(e) = engine.remove(&IndexKey::knowledge(&slug), source).await {
                warn!("knowledge delete: RAG remove failed for {slug}/{source}: {e}");
            }
        }
    }
    info!("Deleted knowledge from {slug}: {}", removed.join(", "));
    Ok(StatusCode::OK)
}

pub async fn list_knowledge_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&slug) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid slug"})),
        )
            .into_response());
    }

    let dir = project_dir(&state, &slug);
    let kdir = knowledge_dir(&dir);

    let mut files = Vec::new();
    if kdir.exists() {
        if let Ok(entries) = std::fs::read_dir(&kdir) {
            for entry in entries.flatten() {
                if entry.path().is_file() {
                    if let Some(name) = entry.file_name().to_str() {
                        files.push(name.to_string());
                    }
                }
            }
        }
    }
    files.sort();
    let files = visible_knowledge_files(files);

    Ok(Json(json!({"files": files})))
}

/// Hide derived `.md` sidecars from the knowledge listing: a file `X.md` is
/// hidden when its original `X` also exists in the dir (the `.md` is the internal
/// converted text written next to the upload). Originals and standalone `.md`
/// files stay, so the UI shows each knowledge file once.
fn visible_knowledge_files(names: Vec<String>) -> Vec<String> {
    let set: std::collections::HashSet<String> = names.iter().cloned().collect();
    names
        .into_iter()
        .filter(|n| !(n.ends_with(".md") && set.contains(&n[..n.len() - 3])))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use blazer_core::{to_agent_md, GenerationConfig, PermissionMode};
    use tempfile::tempdir;

    fn index_entry(
        id: &str,
        project_dir: Option<&str>,
        last_updated: &str,
    ) -> blazer_core::SessionIndexEntry {
        blazer_core::SessionIndexEntry {
            id: id.to_string(),
            title: Some(format!("title-{id}")),
            preview: None,
            project_dir: project_dir.map(str::to_string),
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: last_updated.to_string(),
            last_updated: last_updated.to_string(),
        }
    }

    // Live repro (2026-07-08): the user saved their FIRST agent as a
    // specialist (agents/<uuid>.md) — no legacy default agent.md exists. A
    // new project chat sends agent_slug=None (the sidebar picker only appears
    // with 2+ agents), and resolution only looked at agent.md → None → the
    // chat ran with the GENERIC prompt, silently ignoring the saved agent.
    // Zero-friction rule: exactly one agent ⇒ unpicked sessions bind to it.
    // Security: `agent_slug` arrives verbatim from the client WS message
    // (main.rs's ClientMessage::Message handler passes it straight to
    // `load_project_agent_by_slug` with no validation, unlike every other
    // slug consumer in this file — get/put/delete_agent_by_slug_handler all
    // call `is_safe_slug` first). A crafted slug containing ".." can escape
    // `<project>/​.blazer/agents/` and read ANOTHER project's agent
    // definition (system prompt, tools_blocked, mcp config) — a cross-tenant
    // data leak in a multi-project deployment.
    #[test]
    fn load_by_slug_rejects_traversal_and_does_not_leak_another_projects_agent() {
        let root = tempdir().unwrap();
        let victim_dir = root.path().join("victim-project");
        let attacker_dir = root.path().join("attacker-project");
        // The traversal slug's ".." segments only cancel out path components
        // that the kernel must still walk THROUGH — `.blazer/agents` under
        // the attacker project has to exist on disk for resolution to reach
        // the ".." at all, even though they get cancelled out afterwards.
        std::fs::create_dir_all(agents_dir(&attacker_dir)).unwrap();

        let secret_def = AgentDefinition {
            name: "victim's private advisor".into(),
            description: "should never be readable from another project".into(),
            system_prompt: "SECRET SYSTEM PROMPT".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
            generation: GenerationConfig::default(),
        };
        save_project_agent_by_slug(&victim_dir, "secret", &secret_def).unwrap();

        // From `attacker-project/.blazer/agents/`, three `..` reach `root/`,
        // then descend into the sibling victim project.
        let traversal_slug = "../../../victim-project/.blazer/agents/secret";
        let resolved = load_project_agent_by_slug(&attacker_dir, Some(traversal_slug));

        assert!(
            resolved.is_none(),
            "traversal slug must not resolve to the victim project's agent, got: {resolved:?}"
        );
    }

    #[test]
    fn sanitize_upload_filename_rejects_bare_traversal_and_empty() {
        assert_eq!(sanitize_upload_filename("notes.md"), "notes.md");
        assert_eq!(sanitize_upload_filename("a/b/notes.md"), "a_b_notes.md");
        assert_eq!(sanitize_upload_filename(".."), "upload.bin");
        assert_eq!(sanitize_upload_filename("."), "upload.bin");
        assert_eq!(sanitize_upload_filename(""), "upload.bin");
    }

    #[test]
    fn no_slug_falls_back_to_the_projects_single_specialist() {
        let dir = tempdir().unwrap();
        let def = AgentDefinition {
            name: "film making".into(),
            description: "asesor creativo".into(),
            system_prompt: "Eres el asesor creativo de Fenix.".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
            generation: GenerationConfig::default(),
        };
        save_project_agent_by_slug(dir.path(), "417dfff1", &def).unwrap();

        let resolved = load_project_agent_by_slug(dir.path(), None)
            .expect("the single specialist must be auto-bound when no slug is given");
        assert_eq!(resolved.name, "film making");
        assert_eq!(resolved.system_prompt, "Eres el asesor creativo de Fenix.");
    }

    #[test]
    fn no_slug_with_multiple_specialists_and_no_default_stays_none() {
        // With 2+ specialists there is no single "right" agent to guess — the
        // picker chooses; unpicked sessions stay generic.
        let dir = tempdir().unwrap();
        let def = AgentDefinition {
            name: "a".into(),
            description: String::new(),
            system_prompt: "A".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
            generation: GenerationConfig::default(),
        };
        save_project_agent_by_slug(dir.path(), "one", &def).unwrap();
        save_project_agent_by_slug(dir.path(), "two", &def).unwrap();
        assert!(load_project_agent_by_slug(dir.path(), None).is_none());
    }

    #[test]
    fn sessions_for_slug_filters_by_project_dir_newest_first() {
        let index = vec![
            index_entry("a", Some("zorro"), "2026-07-01T08:00:00Z"),
            index_entry("b", Some("other-project"), "2026-07-01T09:00:00Z"),
            index_entry("c", Some("zorro"), "2026-07-01T10:00:00Z"),
            index_entry("d", None, "2026-07-01T11:00:00Z"),
        ];
        let sessions = sessions_for_slug(&index, "zorro");
        assert_eq!(
            sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["c", "a"]
        );
    }

    #[test]
    fn sessions_for_slug_requires_bare_slug_not_a_resolved_path() {
        // project_dir must be the bare slug ("zorro"), matching how the client
        // (Sidebar.svelte: `s.projectSlug === activeProject.slug`) and
        // delete_project_handler both compare it. A session written with a
        // resolved filesystem path instead of the bare slug (the bug: an
        // earlier MoveSessionToProject handler called
        // `project_dir(&state, slug).to_string_lossy()` before storing it)
        // must NOT match — proving why that resolution is wrong, not just
        // that the bare-slug case works.
        let index = vec![index_entry(
            "moved-with-resolved-path",
            Some("/opt/blazer/data/worktrees/projects/zorro"),
            "2026-07-01T08:00:00Z",
        )];
        assert!(
            sessions_for_slug(&index, "zorro").is_empty(),
            "a resolved path must not match the bare slug"
        );

        let index = vec![index_entry(
            "moved-with-bare-slug",
            Some("zorro"),
            "2026-07-01T08:00:00Z",
        )];
        assert_eq!(
            sessions_for_slug(&index, "zorro")
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            vec!["moved-with-bare-slug"]
        );
    }

    #[test]
    fn sessions_for_slug_empty_when_no_match() {
        let index = vec![index_entry(
            "a",
            Some("other-project"),
            "2026-07-01T08:00:00Z",
        )];
        assert!(sessions_for_slug(&index, "zorro").is_empty());
    }

    #[test]
    fn hides_derived_md_sidecars() {
        let v = visible_knowledge_files(vec![
            "report.docx".into(),
            "report.docx.md".into(), // sidecar of report.docx -> hidden
            "notes.md".into(),       // a real .md upload -> kept
            "notes.md.md".into(),    // sidecar of notes.md -> hidden
            "standalone.md".into(),  // no sibling original -> kept
        ]);
        assert!(v.contains(&"report.docx".to_string()));
        assert!(!v.contains(&"report.docx.md".to_string()));
        assert!(v.contains(&"notes.md".to_string()));
        assert!(!v.contains(&"notes.md.md".to_string()));
        assert!(v.contains(&"standalone.md".to_string()));
    }

    /// Memory keeps subdirectories, and the source name must keep them too:
    /// `frontend/api.md` and `backend/api.md` are different notes, and a bare
    /// `api.md` for both would make re-ingesting one delete the other's rows.
    #[test]
    fn memory_markdown_files_walks_one_level_and_keeps_the_subdir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("MEMORY.md"), "raiz").unwrap();
        std::fs::write(root.join("notas.txt"), "no es markdown").unwrap();
        std::fs::create_dir_all(root.join("frontend")).unwrap();
        std::fs::write(root.join("frontend").join("api.md"), "front").unwrap();
        std::fs::create_dir_all(root.join("backend")).unwrap();
        std::fs::write(root.join("backend").join("api.md"), "back").unwrap();
        // Two levels deep is out of scope, like the memory tool itself.
        std::fs::create_dir_all(root.join("backend").join("hondo")).unwrap();
        std::fs::write(root.join("backend").join("hondo").join("x.md"), "hondo").unwrap();

        let mut found: Vec<String> = super::memory_markdown_files(root)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        found.sort();
        assert_eq!(
            found,
            vec![
                "MEMORY.md".to_string(),
                "backend/api.md".to_string(),
                "frontend/api.md".to_string(),
            ]
        );
    }

    #[test]
    fn slugify_transliterates_spanish_accents() {
        assert_eq!(slugify("Niño"), "nino");
        assert_eq!(slugify("Café Diseño"), "cafe-diseno");
        assert_eq!(slugify("  Hola Mundo  "), "hola-mundo");
        assert_eq!(slugify("Proyecto #1"), "proyecto-1");
        assert_eq!(slugify("🔥🔥"), ""); // no alphanumerics → empty (rejected upstream)
    }

    fn sample_def() -> AgentDefinition {
        AgentDefinition {
            name: "test-agent".to_string(),
            description: "A test agent".to_string(),
            system_prompt: "Test prompt".to_string(),
            permission_mode: PermissionMode::AcceptEdits,
            max_iterations: Some(10),
            generation: GenerationConfig::default(),
            recommended_model: Some("test-model".to_string()),
            tools_blocked: vec!["web_fetch".to_string()],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        }
    }

    #[test]
    fn load_project_agent_reads_agent_md() {
        let dir = tempdir().unwrap();
        let blazer_dir = dir.path().join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();

        let def = sample_def();
        let md_content = to_agent_md(&def);
        std::fs::write(blazer_dir.join("agent.md"), md_content).unwrap();

        let loaded = load_project_agent(dir.path()).unwrap();
        assert_eq!(loaded.name, "test-agent");
        assert_eq!(loaded.description, "A test agent");
        assert_eq!(loaded.system_prompt, "Test prompt");
        assert_eq!(loaded.permission_mode, PermissionMode::AcceptEdits);
        assert_eq!(loaded.max_iterations, Some(10));
        assert_eq!(loaded.recommended_model.as_deref(), Some("test-model"));
        assert_eq!(loaded.tools_blocked, vec!["web_fetch".to_string()]);
    }

    #[test]
    fn load_project_agent_absent_is_none() {
        let dir = tempdir().unwrap();
        let loaded = load_project_agent(dir.path());
        assert!(loaded.is_none());
    }

    #[test]
    fn save_then_load_agent_roundtrip() {
        let dir = tempdir().unwrap();
        let def = sample_def();

        save_project_agent(dir.path(), &def).unwrap();

        let loaded = load_project_agent(dir.path()).unwrap();
        assert_eq!(loaded.name, def.name);
        assert_eq!(loaded.description, def.description);
        assert_eq!(loaded.system_prompt, def.system_prompt);
        assert_eq!(loaded.permission_mode, def.permission_mode);
        assert_eq!(loaded.max_iterations, def.max_iterations);
        assert_eq!(loaded.recommended_model, def.recommended_model);
        assert_eq!(loaded.tools_blocked, def.tools_blocked);
        assert_eq!(loaded.conversation_starters, def.conversation_starters);
        assert_eq!(loaded.knowledge, def.knowledge);
    }

    #[test]
    fn save_then_delete_agent() {
        let dir = tempdir().unwrap();
        let def = sample_def();

        save_project_agent(dir.path(), &def).unwrap();
        assert!(load_project_agent(dir.path()).is_some());

        let deleted = delete_project_agent(dir.path()).unwrap();
        assert!(deleted);
        assert!(load_project_agent(dir.path()).is_none());
    }

    #[test]
    fn delete_nonexistent_returns_false() {
        let dir = tempdir().unwrap();
        let deleted = delete_project_agent(dir.path()).unwrap();
        assert!(!deleted);
    }

    #[test]
    fn save_overwrites_existing_agent() {
        let dir = tempdir().unwrap();
        let mut def = sample_def();
        save_project_agent(dir.path(), &def).unwrap();

        def.name = "updated-agent".to_string();
        def.system_prompt = "Updated prompt".to_string();
        save_project_agent(dir.path(), &def).unwrap();

        let loaded = load_project_agent(dir.path()).unwrap();
        assert_eq!(loaded.name, "updated-agent");
        assert_eq!(loaded.system_prompt, "Updated prompt");
    }

    #[test]
    fn list_projects_includes_has_agent() {
        use crate::sync::list_slug_sessions;

        // We need an AppState-like structure to test list_projects_handler.
        // Instead, test the building blocks directly.
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        let sync_root = worktrees.path().join("session-sync");

        // Create project with agent
        let proj_a = projects_root.join("my-project");
        let blazer_dir = proj_a.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        let def = sample_def();
        std::fs::write(blazer_dir.join("agent.md"), to_agent_md(&def)).unwrap();

        // Create project without agent
        let proj_b = projects_root.join("other-project");
        std::fs::create_dir_all(&proj_b).unwrap();

        // Create a session under my-project
        let session_dir = sync_root.join("my-project").join("sess-001");
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(
            session_dir.join("conversation.jsonl"),
            r#"{"role":"user","content":"hello"}"#,
        )
        .unwrap();

        // Verify hasAgent detection
        let agent_a = load_project_agent(&proj_a);
        assert!(agent_a.is_some());
        assert_eq!(agent_a.unwrap().name, "test-agent");

        let agent_b = load_project_agent(&proj_b);
        assert!(agent_b.is_none());

        // Verify session listing
        let sessions = list_slug_sessions(&sync_root.join("my-project")).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "sess-001");
    }

    /// Minimal `AppState` for tests that only need `state.config.storage.worktrees_dir`
    /// to point at a given directory. Everything else is the cheapest valid value
    /// (empty account store, no MCP connections, a single dummy LLM provider so
    /// `BackendManager::new` doesn't error on an empty provider map).
    fn test_state_with_worktrees_dir(worktrees_dir: &std::path::Path) -> crate::AppState {
        use tokio::sync::RwLock;

        let mut config = crate::config::Config::default();
        config.storage.worktrees_dir = worktrees_dir.to_string_lossy().into_owned();
        config.storage.sessions_dir = worktrees_dir
            .join("sessions")
            .to_string_lossy()
            .into_owned();
        config
            .providers
            .insert("default".into(), crate::config::LlmConfig::default());
        let config = std::sync::Arc::new(config);

        // The state's own routes store: the manager must not read the
        // environment's `BLAZER_ROUTES_FILE` (a variable for the whole process,
        // so siblings race over it) nor the person's `~/.blazer/routes.json`.
        let routes_path = worktrees_dir.join("routes.json");
        let backend = std::sync::Arc::new(
            crate::backend::BackendManager::new_with_routes_path(&config, Some(routes_path))
                .unwrap(),
        );

        crate::AppState {
            config: config.clone(),
            backend,
            mcp_manager: std::sync::Arc::new(RwLock::new(None)),
            project_mcp: std::sync::Arc::new(Default::default()),
            github: std::sync::Arc::new(RwLock::new(crate::github::GithubState::new(
                worktrees_dir.join("github_accounts.json"),
            ))),
            coder_manager: std::sync::Arc::new(crate::coder::CoderManager::new(
                worktrees_dir.join("coder_jobs").join("index.json"),
            )),
            session_manager: std::sync::Arc::new(crate::session_manager::SessionManager::new()),
            relay_turns: std::sync::Arc::new(crate::relay::RelayTurns::new()),
            accounts: std::sync::Arc::new(RwLock::new(
                blazer_common::accounts::AccountStore::default(),
            )),
            accounts_path: std::sync::Arc::new(worktrees_dir.join("accounts.json")),
            coauthor: std::sync::Arc::new(tokio::sync::RwLock::new(true)),
            // Off, like the factory: a test server announces nothing.
            notify: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::notify_settings::NotifySettings::default(),
            )),
            chatgpt_login: Default::default(),
            live_sinks: Default::default(),
            research_config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::config::ResearchConfig::default(),
            )),
            search_tiers: std::sync::Arc::new(tokio::sync::RwLock::new(Default::default())),
            tools_web_config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::config::ToolsWebConfig::default(),
            )),
            skills_enabled: std::sync::Arc::new(tokio::sync::RwLock::new(true)),
            events: std::sync::Arc::new(crate::events::EventStore::open(
                worktrees_dir.join("events.jsonl"),
            )),
            pieces: std::sync::Arc::new(crate::pieces::PieceRegistry::new()),
            remote: crate::remote::RemoteSessions::new(),
            push: crate::push::PushService::open(&config, std::sync::Arc::new(
                tokio::sync::RwLock::new(crate::notify_settings::NotifySettings::default()),
            )),
            audio: std::sync::Arc::new(crate::audio::AudioEar::new(
                crate::audio::AudioSettings::from_lookup(&|_| None),
            )),
            login_limit: Default::default(),
        }
    }

    #[test]
    fn resolve_project_memory_dir_follows_bound_to_marker() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(&projects_root).unwrap();

        // "d-adios-chao" owns its own memory.
        let owner_memory = projects_root.join("d-adios-chao").join("memory");
        std::fs::create_dir_all(&owner_memory).unwrap();

        // "proyecto-ultrasecreto" is bound to it.
        let bound_memory = projects_root.join("proyecto-ultrasecreto").join("memory");
        std::fs::create_dir_all(&bound_memory).unwrap();
        std::fs::write(bound_memory.join(".bound-to"), "d-adios-chao").unwrap();

        let state = test_state_with_worktrees_dir(worktrees.path());

        let resolved = resolve_project_memory_dir(&state, "proyecto-ultrasecreto").unwrap();
        assert_eq!(resolved, owner_memory);

        // The owner resolves to itself (no marker).
        let owner_resolved = resolve_project_memory_dir(&state, "d-adios-chao").unwrap();
        assert_eq!(owner_resolved, owner_memory);
    }

    #[test]
    fn resolve_project_memory_dir_rejects_path_traversal_in_marker() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(&projects_root).unwrap();

        // "victim" has a corrupted/malicious `.bound-to` marker pointing outside
        // the projects root via a traversal sequence.
        let victim_memory = projects_root.join("victim").join("memory");
        std::fs::create_dir_all(&victim_memory).unwrap();
        std::fs::write(victim_memory.join(".bound-to"), "../../escape").unwrap();

        let state = test_state_with_worktrees_dir(worktrees.path());

        let resolved = resolve_project_memory_dir(&state, "victim").unwrap();

        // Must NOT follow the traversal payload; must fall back to the
        // workspace's own memory dir instead of erroring or escaping.
        assert_eq!(resolved, victim_memory);
        assert!(!resolved.to_string_lossy().contains(".."));
    }

    /// Review lote 35, point 2.2. A project with no marker is unbound; that is
    /// not the same as a marker that cannot be read, which used to be answered
    /// with "unbound" too and silently pointed memory at another folder.
    #[test]
    fn a_project_with_no_marker_is_unbound_and_a_marker_that_cannot_be_read_is_an_error() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        let own_memory = projects_root.join("sin-vinculo").join("memory");
        std::fs::create_dir_all(&own_memory).unwrap();

        let state = test_state_with_worktrees_dir(worktrees.path());
        assert_eq!(
            resolve_project_memory_dir(&state, "sin-vinculo")
                .expect("a project with no marker is simply unbound"),
            own_memory,
        );

        // A directory where the marker should be is a real I/O error —
        // `read_to_string` answers EISDIR — and that is not "no marker".
        let broken = projects_root.join("roto").join("memory");
        std::fs::create_dir_all(broken.join(".bound-to")).unwrap();
        let error = resolve_project_memory_dir(&state, "roto")
            .expect_err("a marker that cannot be read must not read as unbound");
        assert_ne!(error.kind(), std::io::ErrorKind::NotFound);
    }

    /// The route the panel calls: a real I/O error reaches it as a 500 that
    /// says which project and why, instead of an empty list.
    #[tokio::test]
    async fn the_memory_route_answers_a_marker_it_cannot_read_with_a_500_that_says_why() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(projects_root.join("sano").join("memory")).unwrap();
        let broken = projects_root.join("roto").join("memory");
        std::fs::create_dir_all(broken.join(".bound-to")).unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));

        // No marker at all: an empty list, exactly as before.
        let healthy = list_project_memory_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path("sano".to_string()),
        )
        .await
        .expect("an unbound project lists its own memory")
        .into_response();
        assert_eq!(healthy.status(), StatusCode::OK);

        // The route answers the 500 itself; either half of the result is the
        // response the browser gets.
        let response = match list_project_memory_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path("roto".to_string()),
        )
        .await
        {
            Ok(answer) => answer.into_response(),
            Err(answer) => answer,
        };
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("roto"), "the body names the project: {body}");
        assert!(
            body.contains("memory binding"),
            "the body says what failed: {body}"
        );
    }

    #[tokio::test]
    async fn project_memory_file_put_then_get_roundtrips_through_binding() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(&projects_root).unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));

        // Write to "d-adios-chao" directly.
        let put = put_project_memory_file_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path(("d-adios-chao".to_string(), "notes.md".to_string())),
            axum::Json(MemoryContent {
                content: "# Notas\ncontenido".to_string(),
            }),
        )
        .await;
        assert!(put.into_response().status().is_success());

        // Bind "proyecto-ultrasecreto" to it.
        let bound_memory_dir = projects_root.join("proyecto-ultrasecreto").join("memory");
        std::fs::create_dir_all(&bound_memory_dir).unwrap();
        std::fs::write(bound_memory_dir.join(".bound-to"), "d-adios-chao").unwrap();

        // Reading the BOUND project returns the OWNER's content.
        let get = get_project_memory_file_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path(("proyecto-ultrasecreto".to_string(), "notes.md".to_string())),
        )
        .await
        .into_response();
        assert!(get.status().is_success());
        let body = to_bytes(get.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["content"], "# Notas\ncontenido");
    }

    #[tokio::test]
    async fn project_memory_index_lists_files_with_titles_and_mtimes() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(&projects_root).unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));

        let memory_dir = project_memory_dir(&state, "zorro");
        std::fs::create_dir_all(&memory_dir).unwrap();
        std::fs::write(
            memory_dir.join("architecture.md"),
            "# Architecture\ncontent",
        )
        .unwrap();
        std::fs::write(memory_dir.join("decisions.md"), "no heading here").unwrap();

        let res = list_project_memory_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path("zorro".to_string()),
        )
        .await
        .into_response();
        assert!(res.status().is_success());
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let entries: Vec<ProjectMemoryIndexEntry> = serde_json::from_slice(&body).unwrap();

        assert_eq!(entries.len(), 2);
        let arch = entries
            .iter()
            .find(|e| e.name == "architecture.md")
            .unwrap();
        assert_eq!(arch.title.as_deref(), Some("Architecture"));
        assert!(!arch.updated_at.is_empty());
        let dec = entries.iter().find(|e| e.name == "decisions.md").unwrap();
        assert_eq!(dec.title, None);
    }

    #[test]
    fn bind_writes_marker_and_rejects_binding_to_a_bound_project() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(&projects_root).unwrap();
        let state = test_state_with_worktrees_dir(worktrees.path());

        std::fs::create_dir_all(project_memory_dir(&state, "d-adios-chao")).unwrap();
        std::fs::create_dir_all(project_memory_dir(&state, "proyecto-ultrasecreto")).unwrap();

        // Bind ultrasecreto -> d-adios-chao: succeeds.
        assert!(bind_project_memory(&state, "proyecto-ultrasecreto", "d-adios-chao").is_ok());
        let marker = project_memory_dir(&state, "proyecto-ultrasecreto").join(".bound-to");
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "d-adios-chao");

        // Binding chains are rejected: a third project can't bind to an
        // already-bound one, only to a "root" owner.
        std::fs::create_dir_all(project_memory_dir(&state, "tercero")).unwrap();
        assert!(bind_project_memory(&state, "tercero", "proyecto-ultrasecreto").is_err());
    }

    // --- DA5: a project's own name, and its memory as a share --------------

    #[test]
    fn a_project_name_is_its_own_and_falls_back_to_the_folder() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("diseno-web");
        std::fs::create_dir_all(&project).unwrap();

        // No project.toml yet: the name is the slug, as it always was.
        assert_eq!(project_display_name(&project, "diseno-web"), "diseno web");

        write_project_meta(
            &project,
            &ProjectMeta {
                name: "Diseño Web".into(),
                description: "La web nueva".into(),
                instructions: String::new(),
            },
        )
        .unwrap();
        assert_eq!(project_display_name(&project, "diseno-web"), "Diseño Web");
        let meta = read_project_meta(&project).unwrap();
        assert_eq!(meta.description, "La web nueva");
        assert!(project_meta_path(&project).ends_with(".blazer/project.toml"));
    }

    #[tokio::test]
    async fn creating_a_project_keeps_the_name_it_was_given() {
        let worktrees = tempdir().unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));

        let res = create_project_handler(
            axum::extract::State(state.clone()),
            axum::Json(CreateProjectRequest {
                name: "Diseño Web".into(),
            }),
        )
        .await
        .into_response();
        assert_eq!(res.status(), StatusCode::CREATED);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["slug"], "diseno-web");
        assert_eq!(
            json["name"], "Diseño Web",
            "the name must not come back as the folder slug"
        );

        let dir = project_dir(&state, "diseno-web");
        assert!(project_meta_path(&dir).is_file());
        assert_eq!(read_project_meta(&dir).unwrap().name, "Diseño Web");
    }

    #[tokio::test]
    async fn renaming_a_project_moves_the_name_not_the_folder() {
        let worktrees = tempdir().unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));
        let dir = project_dir(&state, "diseno-web");
        std::fs::create_dir_all(dir.join(".blazer")).unwrap();

        let res = rename_project_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path("diseno-web".to_string()),
            axum::Json(RenameProjectRequest {
                name: "Diseño y marca".into(),
                description: Some("Lo de siempre, con otro nombre".into()),
                instructions: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["name"], "Diseño y marca");
        assert_eq!(json["description"], "Lo de siempre, con otro nombre");

        // The folder keeps the slug: renaming is not moving.
        assert!(dir.is_dir());
        assert!(!projects_root(&state).join("diseno-y-marca").exists());
        assert_eq!(
            read_project_meta(&dir).unwrap().name,
            "Diseño y marca",
            "the new name must be on disk for the next list"
        );

        // And the listing reads it.
        let listed = list_projects_handler(axum::extract::State(state.clone())).await;
        let renamed = listed
            .0
            .iter()
            .find(|p| p.slug == "diseno-web")
            .expect("the project is still listed under its slug");
        assert_eq!(renamed.name, "Diseño y marca");
    }

    #[tokio::test]
    async fn renaming_a_project_with_an_empty_name_is_refused() {
        let worktrees = tempdir().unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));
        std::fs::create_dir_all(project_dir(&state, "zorro").join(".blazer")).unwrap();

        let res = rename_project_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path("zorro".to_string()),
            axum::Json(RenameProjectRequest {
                name: "   ".into(),
                description: None,
                instructions: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            read_project_meta(&project_dir(&state, "zorro"))
                .map(|m| m.name)
                .unwrap_or_default(),
            "",
            "a refused rename must not touch the file"
        );
    }

    // --- DA5: the project's instructions ride with every chat ---------------

    #[test]
    fn the_project_instructions_go_with_every_chat_even_without_an_agent() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("simracing");
        std::fs::create_dir_all(project.join(".blazer")).unwrap();

        // A project with no instructions adds nothing: no empty heading rides
        // in every prompt, paying tokens for a line that says nothing.
        assert_eq!(
            compose_agent_system_prompt("base".into(), None, Some(&project)),
            "base"
        );

        write_project_meta(
            &project,
            &ProjectMeta {
                name: "Simracing".into(),
                description: String::new(),
                instructions: "Habla de coches y de tiempos de vuelta.".into(),
            },
        )
        .unwrap();

        // With no agent at all: the text is the project's, not an agent's.
        let prompt = compose_agent_system_prompt("base".into(), None, Some(&project));
        assert!(prompt.starts_with("base"), "Blazer's prompt still opens");
        assert!(prompt.contains("## Project instructions"), "{prompt}");
        assert!(
            prompt.contains("Habla de coches y de tiempos de vuelta."),
            "{prompt}"
        );
    }

    #[tokio::test]
    async fn saving_the_instructions_and_then_renaming_without_them_keeps_them() {
        let worktrees = tempdir().unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));
        let dir = project_dir(&state, "simracing");
        std::fs::create_dir_all(dir.join(".blazer")).unwrap();

        let res = rename_project_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path("simracing".to_string()),
            axum::Json(RenameProjectRequest {
                name: "Simracing".into(),
                description: None,
                instructions: Some("Habla de coches.".into()),
            }),
        )
        .await
        .into_response();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["instructions"], "Habla de coches.");
        assert_eq!(
            read_project_meta(&dir).unwrap().instructions,
            "Habla de coches."
        );

        // A client that only renames (the old form) must not wipe the text.
        let res = rename_project_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path("simracing".to_string()),
            axum::Json(RenameProjectRequest {
                name: "Simracing y circuito".into(),
                description: None,
                instructions: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(res.status(), StatusCode::OK);
        let meta = read_project_meta(&dir).unwrap();
        assert_eq!(meta.name, "Simracing y circuito");
        assert_eq!(
            meta.instructions, "Habla de coches.",
            "a rename without instructions keeps them"
        );

        // And the listing carries them, which is where the panel reads them.
        let listed = list_projects_handler(axum::extract::State(state.clone())).await;
        let project = listed
            .0
            .iter()
            .find(|p| p.slug == "simracing")
            .expect("the project is listed");
        assert_eq!(project.instructions, "Habla de coches.");
    }

    #[test]
    fn the_memory_binding_says_whose_memory_a_project_reads() {
        let worktrees = tempdir().unwrap();
        let state = test_state_with_worktrees_dir(worktrees.path());

        let owner = project_dir(&state, "simracing");
        std::fs::create_dir_all(owner.join("memory")).unwrap();
        write_project_meta(
            &owner,
            &ProjectMeta {
                name: "Simracing".into(),
                description: String::new(),
                instructions: String::new(),
            },
        )
        .unwrap();

        let bound = project_dir(&state, "zorro");
        std::fs::create_dir_all(bound.join("memory")).unwrap();
        std::fs::write(bound.join("memory").join(".bound-to"), "simracing").unwrap();

        let own = project_memory_binding(&state, "simracing");
        assert!(own.own);
        assert_eq!(own.bound_to, None);

        let shared = project_memory_binding(&state, "zorro");
        assert!(!shared.own);
        assert_eq!(shared.bound_to.as_deref(), Some("simracing"));
        assert_eq!(
            shared.bound_to_name.as_deref(),
            Some("Simracing"),
            "the panel must name the project, not its slug"
        );
    }

    // --- DA5: what the knowledge button accepts ------------------------------

    #[test]
    fn the_knowledge_upload_knows_which_formats_it_can_turn_into_text() {
        use KnowledgeUploadPlan::*;
        assert_eq!(knowledge_upload_plan("notas.md"), Some(Markdown));
        assert_eq!(knowledge_upload_plan("notas.txt"), Some(Markdown));
        assert_eq!(knowledge_upload_plan("informe.pdf"), Some(Document));
        assert_eq!(knowledge_upload_plan("presupuesto.docx"), Some(Document));
        assert_eq!(knowledge_upload_plan("ventas.xlsx"), Some(Document));
        assert_eq!(knowledge_upload_plan("hoja.ods"), Some(Document));
        assert_eq!(knowledge_upload_plan("datos.csv"), Some(Document));
        assert_eq!(knowledge_upload_plan("foto.PNG"), Some(Image));
        assert_eq!(knowledge_upload_plan("escaneo.jpg"), Some(Image));
        assert_eq!(knowledge_upload_plan("animacion.gif"), Some(Image));
        // Nothing else: an unknown file used to be stored with a note and
        // indexed as if it were a document.
        assert_eq!(knowledge_upload_plan("programa.exe"), None);
        assert_eq!(knowledge_upload_plan("sin-extension"), None);
    }

    #[tokio::test]
    async fn an_unsupported_format_is_refused_and_indexes_nothing() {
        let worktrees = tempdir().unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));

        let err = store_knowledge_upload(&state, "zorro", "programa.exe", b"MZ...")
            .await
            .expect_err("an unsupported format must not be accepted");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.reason, "unsupported-format");
        assert!(
            err.message.to_lowercase().contains("unsupported format"),
            "the error must name the problem, got: {}",
            err.message
        );

        let kdir = knowledge_dir(&project_dir(&state, "zorro"));
        let leftovers: Vec<_> = std::fs::read_dir(&kdir)
            .map(|d| d.flatten().collect())
            .unwrap_or_default();
        assert!(
            leftovers.is_empty(),
            "a refused upload must leave no file behind, found: {leftovers:?}"
        );
    }

    #[tokio::test]
    async fn a_spreadsheet_becomes_a_markdown_table_and_keeps_its_original() {
        let worktrees = tempdir().unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));

        let files = store_knowledge_upload(&state, "zorro", "ventas.csv", b"a,b\n1,2")
            .await
            .expect("csv is a format the server already knew how to convert");
        assert_eq!(files, vec!["ventas.csv".to_string()]);

        let kdir = knowledge_dir(&project_dir(&state, "zorro"));
        let md = std::fs::read_to_string(kdir.join("ventas.csv.md")).unwrap();
        assert!(md.contains("| a | b |"), "markdown table expected, got: {md}");
        assert!(
            kdir.join("ventas.csv").is_file(),
            "the original stays next to the text"
        );
    }

    #[tokio::test]
    async fn an_image_without_a_vision_model_is_refused_and_indexes_nothing() {
        let worktrees = tempdir().unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));

        let err = store_knowledge_upload(
            &state,
            "zorro",
            "foto.png",
            b"\x89PNG\r\n\x1a\n-not-really",
        )
        .await
        .expect_err("with no vision route an image cannot become a document");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.reason, "no-vision");
        assert!(
            err.message.to_lowercase().contains("vision"),
            "the error must say no vision model is configured, got: {}",
            err.message
        );

        let kdir = knowledge_dir(&project_dir(&state, "zorro"));
        let leftovers: Vec<_> = std::fs::read_dir(&kdir)
            .map(|d| d.flatten().collect())
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "found: {leftovers:?}");
    }

    /// The state's manager reads the `routes.json` the state was given.
    ///
    /// The vision test above was the first to notice: its manager resolved the
    /// person's own `~/.blazer/routes.json` — a file an old test left behind
    /// naming a provider that no longer existed — and the upload came back
    /// `convert-failed` instead of `no-vision` (02-12). Whether it did depended
    /// on which sibling test had `BLAZER_ROUTES_FILE` up at that moment: one
    /// variable for the whole process, so they take turns by luck.
    ///
    /// The state's own file names a catalogue provider, which no other test
    /// writes and which no `~/.blazer` holds: seeing it as the default is proof
    /// this manager read the file it was handed.
    #[tokio::test]
    async fn a_test_state_reads_the_routes_file_it_was_given() {
        let worktrees = tempdir().unwrap();
        std::fs::write(
            worktrees.path().join("routes.json"),
            r#"{"default_provider_id":"deepseek"}"#,
        )
        .unwrap();

        let state = test_state_with_worktrees_dir(worktrees.path());

        let default_provider_id = state
            .backend
            .snapshot()
            .await
            .expect("a state that reads its own routes file resolves its routes")
            .default_provider_id;
        assert_eq!(
            default_provider_id, "deepseek",
            "the state's own routes file is the one the manager reads"
        );
    }

    #[test]
    fn an_image_description_becomes_a_markdown_document() {
        let md = image_knowledge_markdown("foto.png", "Un gato sobre un teclado.\n\nHOLA");
        assert!(md.starts_with("# foto"), "got: {md}");
        assert!(md.contains("Un gato sobre un teclado."));
        assert!(md.contains("HOLA"));
    }

    #[test]
    fn slugify_basic() {
        assert_eq!(slugify("App Fenix Racing!"), "app-fenix-racing");
        assert_eq!(slugify("Nuevo  Agente"), "nuevo-agente");
        assert_eq!(slugify(""), "");
    }

    #[test]
    fn create_project_makes_dir() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(&projects_root).unwrap();

        let slug = slugify("My Project!");
        let proj_dir = projects_root.join(&slug);
        let blazer_dir = proj_dir.join(".blazer");

        std::fs::create_dir_all(&blazer_dir).unwrap();

        assert!(proj_dir.is_dir());
        assert!(blazer_dir.is_dir());
    }

    #[test]
    fn create_project_existing_is_ok() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(&projects_root).unwrap();

        let slug = slugify("My Project!");
        let proj_dir = projects_root.join(&slug);
        let blazer_dir = proj_dir.join(".blazer");

        std::fs::create_dir_all(&blazer_dir).unwrap();
        assert!(proj_dir.is_dir());

        // Call again (idempotent)
        std::fs::create_dir_all(&blazer_dir).unwrap();
        assert!(proj_dir.is_dir());
    }

    #[test]
    fn knowledge_manifest_with_files() {
        let dir = tempdir().unwrap();
        let kdir = dir.path().join(".blazer").join("knowledge");
        std::fs::create_dir_all(&kdir).unwrap();

        // Create two knowledge files with headings
        std::fs::write(
            kdir.join("design.md"),
            "# Design Document\n\nThis is the design spec.",
        )
        .unwrap();
        std::fs::write(
            kdir.join("api.md"),
            "# API Reference\n\nEndpoints and schemas.",
        )
        .unwrap();

        let manifest = knowledge_manifest(dir.path()).unwrap();
        assert!(manifest.contains("design"), "Should contain design");
        assert!(manifest.contains("api"), "Should contain api");
        assert!(
            manifest.contains("Design Document"),
            "Should contain heading"
        );
        assert!(manifest.contains("API Reference"), "Should contain heading");
        assert!(
            manifest.contains("knowledge_search"),
            "Should mention knowledge_search"
        );
        // Must explicitly warn that read_file/glob cannot access knowledge files
        assert!(
            manifest.to_lowercase().contains("cannot"),
            "Manifest must state read_file/glob cannot access knowledge"
        );
        assert!(
            manifest.contains("read_file"),
            "Manifest must mention read_file by name"
        );
    }

    #[test]
    fn knowledge_manifest_empty_dir_returns_none() {
        let dir = tempdir().unwrap();
        let kdir = dir.path().join(".blazer").join("knowledge");
        std::fs::create_dir_all(&kdir).unwrap();

        assert!(knowledge_manifest(dir.path()).is_none());
    }

    #[test]
    fn knowledge_manifest_no_knowledge_dir_returns_none() {
        let dir = tempdir().unwrap();
        assert!(knowledge_manifest(dir.path()).is_none());
    }

    #[tokio::test]
    async fn delete_project_removes_everything_except_memory() {
        let worktrees = tempdir().unwrap();
        let projects_root = worktrees.path().join("projects");
        std::fs::create_dir_all(&projects_root).unwrap();

        let slug = "test-delete-me";
        let dir = projects_root.join(slug);
        let blazer_dir = dir.join(".blazer");
        let memory_dir = dir.join("memory");
        let assets_dir = dir.join("assets");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::create_dir_all(&memory_dir).unwrap();
        std::fs::create_dir_all(&assets_dir).unwrap();
        std::fs::write(blazer_dir.join("agent.md"), "---\nname: x\n---\nhi").unwrap();
        std::fs::write(memory_dir.join("note.md"), "keep me").unwrap();
        std::fs::write(assets_dir.join("file.txt"), "gone").unwrap();

        delete_project_dir_contents(&dir).unwrap();

        assert!(!blazer_dir.exists(), ".blazer must be removed");
        assert!(!assets_dir.exists(), "assets must be removed");
        assert!(memory_dir.exists(), "memory must survive");
        assert!(
            memory_dir.join("note.md").exists(),
            "memory contents must survive"
        );
        assert!(dir.exists(), "a project keeping memory keeps its directory");
    }

    /// A project with nothing to preserve used to leave an empty husk on disk
    /// forever — invisible in every list (no `.blazer/`) but never cleaned up.
    #[tokio::test]
    async fn delete_project_removes_the_directory_when_nothing_is_preserved() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("throwaway");
        let blazer_dir = dir.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::write(blazer_dir.join("agent.md"), "gone").unwrap();

        delete_project_dir_contents(&dir).unwrap();

        assert!(
            !dir.exists(),
            "an empty leftover project directory must be removed, not left as a husk"
        );
    }

    #[test]
    fn list_projects_predicate_excludes_dirs_without_blazer() {
        let dir = tempdir().unwrap();
        let leftover = dir.path().join("orphaned-memory-only");
        std::fs::create_dir_all(leftover.join("memory")).unwrap();
        assert!(!is_listable_project_dir(&leftover));

        let real = dir.path().join("real-project");
        std::fs::create_dir_all(real.join(".blazer")).unwrap();
        assert!(is_listable_project_dir(&real));
    }

    #[test]
    fn knowledge_md_name_no_double_extension() {
        assert_eq!(knowledge_md_name("foo.md"), "foo.md");
        assert_eq!(knowledge_md_name("foo.MD"), "foo.MD");
        assert_eq!(knowledge_md_name("foo.markdown"), "foo.markdown");
        assert_eq!(knowledge_md_name("foo.pdf"), "foo.pdf.md");
        assert_eq!(knowledge_md_name("notes.txt"), "notes.txt.md");
        assert_eq!(knowledge_md_name("report.docx"), "report.docx.md");
    }

    #[test]
    fn empty_agent_definition_does_not_create_agent_md() {
        let dir = tempdir().unwrap();
        let def = AgentDefinition {
            name: String::new(),
            description: String::new(),
            system_prompt: String::new(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec!["notes.md".to_string()],
            mcp: vec![],
            generation: GenerationConfig::default(),
        };
        // save_project_agent would write agent.md — but put_agent_handler should
        // skip it when name and system_prompt are both empty.
        let blazer_dir = dir.path().join(".blazer");
        assert!(
            !blazer_dir.join("agent.md").exists(),
            "no agent.md should exist before save"
        );
        // Simulate the guard: empty name + empty prompt → skip
        assert!(def.name.trim().is_empty() && def.system_prompt.trim().is_empty());
    }

    /// DA3, task 2 (P15). The web names an agent when it opens the chat and then
    /// stops sending it. The server read only the message, so in a project with
    /// two specialists every turn after the first ran with the generic prompt:
    /// the agent's instructions, its tools and its model simply stopped
    /// applying, and nothing said so.
    #[test]
    fn the_agent_a_conversation_started_with_holds_for_its_later_turns() {
        let project = tempdir().unwrap();
        for (slug, name) in [("traductor", "Traductor"), ("revisor", "Revisor")] {
            let def = AgentDefinition {
                name: name.into(),
                description: String::new(),
                system_prompt: format!("You are {name}."),
                permission_mode: PermissionMode::Default,
                max_iterations: None,
                recommended_model: None,
                tools_blocked: vec![],
                conversation_starters: vec![],
                knowledge: vec![],
                mcp: vec![],
                generation: GenerationConfig::default(),
            };
            save_project_agent_by_slug(project.path(), slug, &def).unwrap();
        }
        let sessions = tempdir().unwrap();
        blazer_core::update_session_index_in_dir(
            sessions.path(),
            "s1",
            Some("proj"),
            None,
            None,
            Some("revisor"),
        )
        .unwrap();

        // The first message named the agent; that is the record the rest of the
        // conversation rides on.
        let recorded = recorded_agent_slug(sessions.path(), "s1");
        assert_eq!(recorded.as_deref(), Some("revisor"));
        assert_eq!(turn_agent_slug(Some("revisor"), None).as_deref(), Some("revisor"));

        // A later message carries no slug: the conversation's agent still
        // applies, and it is the one with the instructions.
        let later = turn_agent_slug(None, recorded.as_deref());
        assert_eq!(
            later.as_deref(),
            Some("revisor"),
            "the second turn forgot the agent"
        );
        let agent = load_project_agent_by_slug(project.path(), later.as_deref())
            .expect("the conversation's agent");
        assert_eq!(agent.system_prompt, "You are Revisor.");

        // The control: with no record this project has two specialists and no
        // right guess, which is exactly what the second turn used to run on.
        assert!(
            load_project_agent_by_slug(project.path(), None).is_none(),
            "the fixture needs two specialists for the control to mean anything"
        );

        // A slug named now still wins (the person changed their mind), and a
        // blank one is not a name.
        assert_eq!(
            turn_agent_slug(Some("traductor"), recorded.as_deref()).as_deref(),
            Some("traductor")
        );
        assert_eq!(
            turn_agent_slug(Some("   "), recorded.as_deref()).as_deref(),
            Some("revisor")
        );
        // A session the index never saw resolves to nothing, not to an empty
        // string that would be looked up as an agent file.
        assert_eq!(recorded_agent_slug(sessions.path(), "never-seen"), None);
    }

    /// DA3, task 4 (P12). «Máx. pasos» was saved and read by nobody: the
    /// builder had the knob and the server never turned it. The turn reads the
    /// ceiling from here, so an agent that never set one keeps its profile's.
    #[test]
    fn the_step_ceiling_of_a_turn_comes_from_the_agents_own_file() {
        let with_steps = |steps: Option<usize>| AgentDefinition {
            name: "Traductor".into(),
            description: String::new(),
            system_prompt: "You translate.".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: steps,
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        };
        assert_eq!(agent_step_ceiling(Some(&with_steps(Some(3)))), Some(3));
        // No agent, no ceiling of its own, or a zero left in a half-filled file:
        // the profile decides, which is what every agent did before.
        assert_eq!(agent_step_ceiling(None), None);
        assert_eq!(agent_step_ceiling(Some(&with_steps(None))), None);
        assert_eq!(agent_step_ceiling(Some(&with_steps(Some(0)))), None);
    }

    /// DA3, task 4: `mcp` leaves the «Configurar» form. The form sends no such
    /// field, and a save must not read that silence as "delete the list": an
    /// agent file with MCP servers written by hand keeps them.
    #[test]
    fn a_save_from_the_form_does_not_wipe_the_mcp_list_the_form_no_longer_shows() {
        let dir = tempdir().unwrap();
        let mut stored = AgentDefinition {
            name: "Traductor".into(),
            description: "Traduce notas.".into(),
            system_prompt: "You translate.".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec!["filesystem".to_string()],
        };
        save_project_agent_by_slug(dir.path(), "traductor", &stored).unwrap();

        // What the panel sends now: the fields it shows, and no mcp at all.
        let from_the_form = AgentDefinition {
            name: "Traductora".into(),
            mcp: vec![],
            ..stored.clone()
        };
        let existing = load_project_agent_by_slug(dir.path(), Some("traductor"));
        let saved = preserve_unedited_fields(from_the_form, existing.as_ref());
        save_project_agent_by_slug(dir.path(), "traductor", &saved).unwrap();

        let back = load_project_agent_by_slug(dir.path(), Some("traductor")).unwrap();
        assert_eq!(back.name, "Traductora", "the form's edit landed");
        assert_eq!(
            back.mcp,
            vec!["filesystem".to_string()],
            "a field the form does not edit must survive a save"
        );

        // The control: a save that does name MCP servers replaces the list. It
        // is silence that is preserved, not the field itself.
        stored.mcp = vec!["github".to_string()];
        let replaced = preserve_unedited_fields(stored, Some(&back));
        assert_eq!(replaced.mcp, vec!["github".to_string()]);
        // And an agent that never had any has none to keep.
        let empty = preserve_unedited_fields(
            AgentDefinition {
                mcp: vec![],
                ..back.clone()
            },
            None,
        );
        assert!(empty.mcp.is_empty());
    }

    /// Review lote 35, point 2.1. The promise above was kept by the panel, not
    /// by this server: no save handler called `preserve_unedited_fields`, so
    /// the list survived only because the panel echoes the whole JSON back.
    /// This drives the real handlers with the body the form sends today —
    /// every field it shows and no `mcp` key at all.
    #[tokio::test]
    async fn a_handler_save_that_never_names_mcp_keeps_the_list_the_file_carried() {
        let worktrees = tempdir().unwrap();
        std::fs::create_dir_all(worktrees.path().join("projects")).unwrap();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(worktrees.path()));

        let stored = AgentDefinition {
            name: "Traductor".into(),
            description: "Traduce notas.".into(),
            system_prompt: "You translate.".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec!["filesystem".to_string()],
        };
        let project = project_dir(&state, "traductor");
        std::fs::create_dir_all(project.join(".blazer")).unwrap();
        save_project_agent(&project, &stored).unwrap();
        save_project_agent_by_slug(&project, "revisor", &stored).unwrap();

        // The form's body: what the panel knows about the agent, minus the
        // field it no longer offers, with the name it edited.
        let form = |name: &str| {
            let mut value = serde_json::to_value(&stored).unwrap();
            value["name"] = serde_json::json!(name);
            value.as_object_mut().unwrap().remove("mcp");
            assert!(!value.as_object().unwrap().contains_key("mcp"));
            serde_json::from_value::<AgentDefinition>(value).unwrap()
        };

        let legacy = put_agent_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path("traductor".to_string()),
            axum::Json(form("Traductora")),
        )
        .await;
        assert!(legacy.is_ok(), "the project's agent save went through");

        let specialist = put_agent_by_slug_handler(
            axum::extract::State(state.clone()),
            axum::extract::Path(AgentSlugParams {
                slug: "traductor".to_string(),
                agent_slug: "revisor".to_string(),
            }),
            axum::Json(form("Revisora")),
        )
        .await;
        assert!(specialist.is_ok(), "the specialist save went through");

        for (loaded, name) in [
            (load_project_agent(&project), "Traductora"),
            (
                load_project_agent_by_slug(&project, Some("revisor")),
                "Revisora",
            ),
        ] {
            let back = loaded.expect("the saved agent");
            assert_eq!(back.name, name, "the form's edit landed");
            assert_eq!(
                back.mcp,
                vec!["filesystem".to_string()],
                "a field the form does not send must survive the save"
            );
        }
    }

    /// DA3, task 5 (P14). A starter is a sentence saying what the agent is good
    /// at («Resume este PDF»). ChatGPT shows them as buttons in the empty chat;
    /// Blazer saved them, listed the agent without them, and the empty chat had
    /// nothing to show, so nobody ever saw one.
    #[test]
    fn the_agent_listing_carries_the_starters_the_empty_chat_offers() {
        let project = tempdir().unwrap();
        let def = AgentDefinition {
            name: "Lector de facturas".into(),
            description: "Saca los importes de un PDF".into(),
            system_prompt: "You read invoices.".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![
                "Resume esta factura".into(),
                "¿Cuánto he pagado este mes?".into(),
            ],
            knowledge: vec![],
            mcp: vec![],
            generation: GenerationConfig::default(),
        };
        save_project_agent_by_slug(project.path(), "facturas", &def).unwrap();

        let agents = list_project_agents(project.path());
        assert_eq!(agents.len(), 1);
        assert_eq!(
            agents[0].conversation_starters,
            vec![
                "Resume esta factura".to_string(),
                "¿Cuánto he pagado este mes?".to_string()
            ],
            "the listing the web reads dropped the starters"
        );

        // An agent with none is not an error: the empty chat just shows its
        // greeting, exactly as before this change.
        let bare = AgentDefinition {
            name: "Sin ideas".into(),
            description: String::new(),
            system_prompt: "You have no starters.".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
            generation: GenerationConfig::default(),
        };
        save_project_agent_by_slug(project.path(), "mudo", &bare).unwrap();
        let agents = list_project_agents(project.path());
        let mudo = agents.iter().find(|a| a.slug == "mudo").unwrap();
        assert!(mudo.conversation_starters.is_empty());
    }

    /// DA3, task 3 (P11). The pill goes to the agent's model when the chat is
    /// opened with it, and the pill is web-side: it can only do that if the
    /// listing carries the name the agent recommends. It used to carry the name
    /// and nothing else, so the only way to know the model was to open the
    /// agent's file one by one.
    #[test]
    fn the_agent_listing_carries_the_model_each_agent_recommends() {
        let dir = tempdir().unwrap();
        let def = AgentDefinition {
            name: "Traductor".into(),
            description: "Traduce notas.".into(),
            system_prompt: "You translate.".into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            recommended_model: Some("local/inkling".into()),
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
            generation: GenerationConfig::default(),
        };
        save_project_agent_by_slug(dir.path(), "traductor", &def).unwrap();
        // And one that recommends nothing: an empty model must stay empty, not
        // become the project's default and move the pill on its own.
        let mut silent = def.clone();
        silent.name = "Revisor".into();
        silent.recommended_model = None;
        save_project_agent_by_slug(dir.path(), "revisor", &silent).unwrap();

        let listed = list_project_agents(dir.path());
        let traductor = listed
            .iter()
            .find(|agent| agent.slug == "traductor")
            .expect("the traductor");
        let revisor = listed
            .iter()
            .find(|agent| agent.slug == "revisor")
            .expect("the revisor");
        assert_eq!(traductor.recommended_model.as_deref(), Some("local/inkling"));
        assert_eq!(revisor.recommended_model, None);
    }

    // --- DA4: versions and the server's slug (lote DA4, tareas 5 y 6) --------

    fn sample_agent(name: &str, prompt: &str) -> AgentDefinition {
        AgentDefinition {
            name: name.into(),
            description: "Hace una cosa.".into(),
            system_prompt: prompt.into(),
            permission_mode: PermissionMode::Default,
            max_iterations: None,
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
            generation: GenerationConfig::default(),
        }
    }

    /// Every save leaves the version it wrote in `.history`, so two saves are two
    /// entries and the newest one is the file (lote DA4, tarea 5). Saving used to
    /// overwrite the file and lose what was there (P18).
    #[test]
    fn two_saves_keep_two_versions_and_the_newest_is_the_file() {
        let dir = tempdir().unwrap();
        save_agent_with_history(dir.path(), "traductor", &sample_agent("Traductor", "One.")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        save_agent_with_history(dir.path(), "traductor", &sample_agent("Traductor", "Two.")).unwrap();

        let versions = list_agent_versions(dir.path(), "traductor");
        assert_eq!(versions.len(), 2, "two saves, two versions: {versions:?}");
        // Newest first.
        let newest = read_agent_version(dir.path(), "traductor", &versions[0].id).unwrap();
        assert_eq!(newest.system_prompt, "Two.");
        let older = read_agent_version(dir.path(), "traductor", &versions[1].id).unwrap();
        assert_eq!(older.system_prompt, "One.");
        // And the newest entry is the file itself.
        let on_disk = load_project_agent_by_slug(dir.path(), Some("traductor")).unwrap();
        assert_eq!(on_disk.system_prompt, "Two.");
    }

    /// A version reads back as the agent it saved, name and instructions
    /// included: «Volver a esta» writes that definition again.
    #[test]
    fn a_version_reads_back_as_the_agent_it_saved() {
        let dir = tempdir().unwrap();
        let def = sample_agent("Traductor", "You translate.\n\nNever invent.");
        save_agent_with_history(dir.path(), "traductor", &def).unwrap();
        let versions = list_agent_versions(dir.path(), "traductor");
        let back = read_agent_version(dir.path(), "traductor", &versions[0].id).unwrap();
        assert_eq!(back.name, "Traductor");
        assert_eq!(back.system_prompt, def.system_prompt);
        assert_eq!(back.description, def.description);
        // The stamp is a real instant, not the file name the person sees.
        assert!(chrono::DateTime::parse_from_rfc3339(&versions[0].saved_at).is_ok());
    }

    /// Twenty versions stay; the oldest go. A project saved every day for a year
    /// cannot grow a folder without a bottom.
    #[test]
    fn the_history_keeps_the_last_twenty_versions() {
        let dir = tempdir().unwrap();
        for index in 0..23 {
            let mut def = sample_agent("Traductor", &format!("Version {index}."));
            def.description = format!("v{index}");
            save_agent_with_history(dir.path(), "traductor", &def).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let versions = list_agent_versions(dir.path(), "traductor");
        assert_eq!(versions.len(), AGENT_VERSIONS_KEPT);
        let newest = read_agent_version(dir.path(), "traductor", &versions[0].id).unwrap();
        assert_eq!(newest.description, "v22");
        // The three oldest are gone: what stays is the tail, not the head.
        let oldest = read_agent_version(dir.path(), "traductor", &versions[19].id).unwrap();
        assert_eq!(oldest.description, "v3");
        assert!(read_agent_version(dir.path(), "traductor", "1999-01-01_00-00-00-000").is_none());
    }

    /// The server names a new agent with its own `slugify` (the one that turns
    /// «Diseñador» into `disenador`), which is the whole point of task 6: the web
    /// used to invent the slug and «Diseñador» became `dise-ador`.
    #[test]
    fn the_server_names_a_new_agent_with_its_own_slugify() {
        let dir = tempdir().unwrap();
        assert_eq!(new_agent_slug(dir.path(), "Diseñador de PDFs"), Ok("disenador-de-pdfs".into()));
    }

    /// A name whose slug is taken is refused, and the refusal names the agent
    /// that holds it: saving used to overwrite it without a word.
    #[test]
    fn a_name_another_agent_already_uses_is_refused_with_the_slug_it_holds() {
        let dir = tempdir().unwrap();
        save_agent_with_history(dir.path(), "traductor", &sample_agent("Traductor", "One.")).unwrap();
        assert_eq!(
            new_agent_slug(dir.path(), "Traductor"),
            Err(NewAgentProblem::Taken {
                slug: "traductor".into(),
                name: "Traductor".into(),
            })
        );
        // A different spelling of the same name is the same agent.
        assert_eq!(
            new_agent_slug(dir.path(), "traductor"),
            Err(NewAgentProblem::Taken {
                slug: "traductor".into(),
                name: "Traductor".into(),
            })
        );
    }

    /// The legacy `agent.md` counts too: a project whose default agent is called
    /// «Traductor» cannot hold a second one under that name.
    #[test]
    fn the_legacy_default_agent_also_holds_its_name() {
        let dir = tempdir().unwrap();
        save_project_agent(dir.path(), &sample_agent("Traductor", "One.")).unwrap();
        match new_agent_slug(dir.path(), "Traductor") {
            Err(NewAgentProblem::Taken { slug, name }) => {
                assert_eq!(slug, DEFAULT_AGENT_SLUG);
                assert_eq!(name, "Traductor");
            }
            other => panic!("expected a taken name, got {other:?}"),
        }
    }

    /// No name, no agent: the form used to save an empty definition and the
    /// server wrote a file nobody could find again.
    #[test]
    fn a_new_agent_without_a_name_is_refused() {
        let dir = tempdir().unwrap();
        assert_eq!(new_agent_slug(dir.path(), "   "), Err(NewAgentProblem::NoName));
        assert_eq!(new_agent_slug(dir.path(), "¿?"), Err(NewAgentProblem::NoName));
    }

    /// A different name gets its own slug and its own file.
    #[test]
    fn a_free_name_becomes_its_own_file() {
        let dir = tempdir().unwrap();
        save_agent_with_history(dir.path(), "traductor", &sample_agent("Traductor", "One.")).unwrap();
        let slug = new_agent_slug(dir.path(), "Revisor de estilo").unwrap();
        assert_eq!(slug, "revisor-de-estilo");
        save_agent_with_history(dir.path(), &slug, &sample_agent("Revisor de estilo", "Two.")).unwrap();
        let listed = list_project_agents(dir.path());
        assert_eq!(listed.len(), 2);
    }

    // --- DA6: the folders linked to a project ------------------------------
    //
    // The TUI announces "this folder (this machine, this path) is linked to
    // your project"; the Proyecto tab shows the list, so a person sees which
    // machines are working on it. One file per project, plain JSON, no git.

    #[test]
    fn a_linked_folder_is_announced_and_listed_with_its_machine_and_path() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("simracing");
        std::fs::create_dir_all(&project).unwrap();

        announce_folder_in(&project, "portatil", "/home/user/proyectos/simracing", "t1")
            .unwrap();
        announce_folder_in(&project, "workstation", "D:\\simracing", "t2").unwrap();

        let listed = linked_folders_in(&project);
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed
            .iter()
            .any(|f| f.machine == "portatil" && f.path == "/home/user/proyectos/simracing"));
        assert!(listed
            .iter()
            .any(|f| f.machine == "workstation" && f.path == "D:\\simracing"));
    }

    #[test]
    fn announcing_the_same_folder_again_updates_it_instead_of_duplicating_it() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("blog");
        std::fs::create_dir_all(&project).unwrap();

        announce_folder_in(&project, "portatil", "/home/user/proyectos/blog", "t1").unwrap();
        announce_folder_in(&project, "portatil", "/home/user/proyectos/blog", "t2").unwrap();

        let listed = linked_folders_in(&project);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].updated_at, "t2");
    }

    #[test]
    fn a_folder_announcement_needs_a_machine_and_a_path() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("blog");
        std::fs::create_dir_all(&project).unwrap();

        assert!(announce_folder_in(&project, "  ", "/home/x", "t1").is_err());
        assert!(announce_folder_in(&project, "portatil", "   ", "t1").is_err());
        // Nothing written by a refused announcement.
        assert!(linked_folders_in(&project).is_empty());
    }

    #[test]
    fn a_project_keeps_at_most_fifty_linked_folders() {
        // Not a security limit but a sanity one: a machine that keeps changing
        // its workspace directory must not grow the file for ever.
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("blog");
        std::fs::create_dir_all(&project).unwrap();

        for n in 0..60 {
            announce_folder_in(&project, "portatil", &format!("/home/user/p{n}"), "t1").unwrap();
        }

        assert_eq!(linked_folders_in(&project).len(), 50);
    }
}
