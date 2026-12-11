// sessions.rs — REST API for session management.
//
// Endpoints:
//   GET    /api/sessions              — list all sessions (index); `?archived=1`
//                                       is the ones put away (D6)
//   DELETE /api/sessions/:id          — hard-delete a session dir + index entry
//   POST   /api/sessions/:id/archive  — put a session away / take it back (D6)
//   GET    /api/sessions/:id/export   — download session as .tar.zst (pull)
//   POST   /api/sessions/import       — upload session .tar.zst (push)
//
// A folder that is a copy of another computer's session (it has
// `remote-copy.json`) may only be archived or deleted by that computer — a TUI
// says who it is with `install_id`, and the web with `browser`.

use axum::{
    body::Body,
    extract::{Multipart, Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use blazer_core::{
    cleanup_tool_output_session, is_safe_session_id, load_protocol_sessions,
    load_session_index_in_dir, remove_from_session_index_in_dir, session_dir,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{path::PathBuf, sync::Arc};
use tracing::warn;

use crate::remote::REMOTE_ORIGIN;
use blazer_common::remote_session::RemoteSessionState;
use crate::{legacy_sessions_dir, sessions_dir};

/// The file a copy leaves in its folder, next to `conversation.jsonl`: who
/// wrote it and what the browser last saw (see [`RemoteCopyMarker`]).
pub(crate) const REMOTE_COPY_FILE: &str = "remote-copy.json";

pub fn remote_copy_marker_path(dir: &std::path::Path, session_id: &str) -> std::path::PathBuf {
    session_dir(dir, session_id).join(REMOTE_COPY_FILE)
}

/// D6 — the marker an archived session leaves in its own folder.
///
/// Archiving is not deleting: every file stays where it is and the session
/// simply stops appearing in the list. `{"archived": false}` takes the marker
/// away and it comes back, which is what makes it safe to offer.
pub(crate) const ARCHIVED_FILE: &str = "archived.json";

pub fn archived_marker_path(dir: &std::path::Path, session_id: &str) -> std::path::PathBuf {
    session_dir(dir, session_id).join(ARCHIVED_FILE)
}

/// Whether this session is archived (out of the ordinary list).
pub fn session_is_archived(dir: &std::path::Path, session_id: &str) -> bool {
    archived_marker_path(dir, session_id).is_file()
}

/// Which installation is asking. A copy belongs to the computer that wrote it,
/// and only that one may archive or delete it; a session of the server's own
/// has no such marker and belongs to whoever is logged in.
#[derive(Debug, Default, Deserialize)]
pub struct OwnerQuery {
    #[serde(default)]
    pub install_id: Option<String>,
    /// D6 from the web: a browser has no installation of its own, so it says
    /// `?browser=1` instead of leaving `install_id` out — which is what a TUI
    /// that forgot its identity looks like.
    #[serde(default, deserialize_with = "query_flag")]
    pub browser: bool,
}

/// `GET /api/sessions` (the ordinary list) and `?archived=1` (the archived
/// ones), so recovering is a list too and not a guess.
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    #[serde(default, deserialize_with = "query_flag")]
    pub archived: bool,
}

/// A flag in a query string. `serde_urlencoded` only knows `true`/`false` for a
/// `bool`, and the web writes `?archived=1` (`web/src/lib/remote/copies.ts`),
/// so `1` and its friends are understood here on purpose.
fn query_flag<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Flag;
    impl serde::de::Visitor<'_> for Flag {
        type Value = bool;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("1, 0, true, false, yes, no, on or off")
        }

        fn visit_bool<E>(self, value: bool) -> Result<bool, E> {
            Ok(value)
        }

        fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<bool, E> {
            match value.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Ok(true),
                "" | "0" | "false" | "no" | "off" => Ok(false),
                _ => Err(E::invalid_value(
                    serde::de::Unexpected::Str(value),
                    &self,
                )),
            }
        }
    }
    deserializer.deserialize_any(Flag)
}

/// What `POST /api/sessions/{id}/archive` accepts.
#[derive(Debug, Deserialize)]
pub struct ArchiveRequest {
    #[serde(default = "archived_by_default")]
    pub archived: bool,
    /// The installation asking; checked against the copy's own marker.
    #[serde(default)]
    pub install_id: Option<String>,
    /// The web asking: no installation, it is the account itself.
    #[serde(default)]
    pub browser: bool,
}

fn archived_by_default() -> bool {
    true
}

/// What a caller is asking to do with a copy: archiving can be undone, deleting
/// cannot, and only a computer that synced the copy may delete it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyAction {
    Archive,
    Delete,
}

/// The refusal for a caller that does not own this copy, if there is one.
///
/// `None` means "go ahead": the session is the server's own, the installation
/// asking is one of the copy's owners, or the caller is a browser — which is
/// the account itself and may put a copy away and bring it back, but never
/// delete it: that stays with the computers that synced it (decision
/// 2026-12-11, 20.4).
fn owner_refusal(
    dir: &std::path::Path,
    id: &str,
    caller_install: Option<&str>,
    from_browser: bool,
    action: CopyAction,
) -> Option<Response> {
    let (_, marker) = remote_copy(dir, id)?;
    if from_browser {
        if action == CopyAction::Archive {
            return None;
        }
        return Some(
            (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "from the web a copy can only be archived: deleting it for good is \
                              done on a computer that has synced it",
                    "owner_install": marker.install_id,
                })),
            )
                .into_response(),
        );
    }
    let caller = caller_install.unwrap_or_default().trim();
    if marker.owns(caller) {
        return None;
    }
    Some(
        (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "only a computer that has synced this copy can do that",
                "owner_install": marker.install_id,
            })),
        )
            .into_response(),
    )
}

/// The marker a copy of a session owned by another computer leaves in its
/// folder: who wrote it, and what the browser last saw. The folder itself is an
/// ordinary session here (the list, the export and the delete work on it); this
/// is what makes it possible to read it, and to say on which computer it runs,
/// after the server restarts and the live registry is empty again.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RemoteCopyMarker {
    pub machine: String,
    /// The computer that wrote this copy last, as it named itself.
    pub install_id: String,
    /// Every computer that has synced this copy, in the order they arrived.
    /// Whoever syncs it becomes one of its owners (decision 2026-12-11, 20.4):
    /// the laptop that takes a session over from the workstation may put it
    /// away or delete it afterwards, exactly like the one it came from.
    ///
    /// Absent from copies written before it existed: those own their copy
    /// through `install_id` alone (`owner_installs`).
    #[serde(default)]
    pub owners: Vec<String>,
    pub title: String,
    pub workspace: String,
    pub permission_mode: String,
    /// The owner number the copy was written under. A `/take` after the server
    /// restarted reads it here, so the next owner gets a number above the last
    /// one used instead of starting again at 1.
    #[serde(default = "first_owner_number")]
    pub owner_epoch: u64,
    /// When its owner last uploaded it, RFC 3339. Absent from copies written
    /// before it existed, and then the index's timestamp is used.
    #[serde(default)]
    pub uploaded_at: String,
    /// From the last compaction on, exactly as the owner sent it.
    pub messages: Vec<blazer_common::protocol::ChatMessage>,
}

impl RemoteCopyMarker {
    /// The computers that own this copy: the ones listed, plus the one that
    /// wrote it (a marker from before owners existed has only that one).
    pub(crate) fn owner_installs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for install in self.owners.iter().chain(std::iter::once(&self.install_id)) {
            let install = install.trim();
            if !install.is_empty() && !out.iter().any(|known| known == install) {
                out.push(install.to_string());
            }
        }
        out
    }

    /// Whether this copy is `install`'s to put away or delete.
    pub(crate) fn owns(&self, install: &str) -> bool {
        let install = install.trim();
        !install.is_empty() && self.owner_installs().iter().any(|own| own == install)
    }

    /// The owners this copy has once `install` uploads it again: everyone it
    /// had, and the new one at the end.
    pub(crate) fn owners_after_an_upload(&self, install: &str) -> Vec<String> {
        let mut out = self.owner_installs();
        let install = install.trim();
        if !install.is_empty() && !out.iter().any(|known| known == install) {
            out.push(install.to_string());
        }
        out
    }
}

fn first_owner_number() -> u64 {
    1
}

fn read_remote_copy_marker(
    dir: &std::path::Path,
    session_id: &str,
) -> Option<RemoteCopyMarker> {
    let raw = std::fs::read_to_string(remote_copy_marker_path(dir, session_id)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// A copy stored here: what it says about itself, and the title the index has
/// for it. `None` when there is no copy (or it is unreadable).
pub(crate) fn remote_copy(
    dir: &std::path::Path,
    session_id: &str,
) -> Option<(String, RemoteCopyMarker)> {
    let marker = read_remote_copy_marker(dir, session_id)?;
    let title = load_session_index_in_dir(dir)
        .ok()
        .and_then(|entries| {
            entries
                .into_iter()
                .find(|entry| entry.id == session_id)
                .and_then(|entry| entry.title)
        })
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| marker.title.clone());
    Some((title, marker))
}

/// When the owner last uploaded `session_id`, RFC 3339. The marker carries it;
/// a copy written before it did falls back to the index, which is stamped on
/// every upload.
pub(crate) fn remote_copy_uploaded_at(
    dir: &std::path::Path,
    session_id: &str,
    marker: &RemoteCopyMarker,
) -> Option<String> {
    if !marker.uploaded_at.trim().is_empty() {
        return Some(marker.uploaded_at.clone());
    }
    load_session_index_in_dir(dir)
        .ok()?
        .into_iter()
        .find(|entry| entry.id == session_id)
        .map(|entry| entry.last_updated)
}

/// The copy of a session as an offer, for `/take` on a session the registry
/// does not know — after a server restart, or when its computer is away.
pub(crate) fn remote_copy_offer(
    dir: &std::path::Path,
    session_id: &str,
) -> Option<(blazer_common::remote_session::RemoteSessionInfo, Option<String>)> {
    let (title, marker) = remote_copy(dir, session_id)?;
    let uploaded_at = remote_copy_uploaded_at(dir, session_id, &marker);
    let info = blazer_common::remote_session::RemoteSessionInfo {
        session_id: session_id.to_string(),
        title,
        machine: marker.machine.clone(),
        workspace: marker.workspace.clone(),
        model: None,
        permission_mode: marker.permission_mode.clone(),
        install_id: marker.install_id.clone(),
        owner_epoch: marker.owner_epoch,
        state: RemoteSessionState::Idle,
    };
    Some((info, uploaded_at))
}

/// Write a copy that arrived from its owner: the folder, replaced whole, plus
/// the marker that says where it came from.
///
/// The bundle is unpacked next to the session and swapped in, so a failed
/// upload never leaves half a session where a good copy used to be.
pub(crate) async fn store_remote_copy(
    state: &Arc<crate::AppState>,
    marker: RemoteCopyMarker,
    bundle: Vec<u8>,
    session_id: &str,
) -> anyhow::Result<()> {
    if !is_safe_session_id(session_id) {
        anyhow::bail!("invalid session id");
    }
    let dir = sessions_dir(&state.config);
    std::fs::create_dir_all(&dir)?;
    // Every computer that syncs this copy becomes one of its owners, so the
    // list of owners is the old one plus whoever is uploading now — never only
    // the last one (decision 2026-12-11, 20.4).
    let marker = match read_remote_copy_marker(&dir, session_id) {
        Some(previous) => RemoteCopyMarker {
            owners: previous.owners_after_an_upload(&marker.install_id),
            ..marker
        },
        None => marker,
    };
    let staging = dir.join(format!(".incoming-{session_id}"));
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(&staging)?;
    let extracted = extract_session_archive(&bundle, &staging).await;
    if let Err(error) = extracted {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    let staged_session = staging.join(session_id);
    if !staged_session.is_dir() {
        let _ = std::fs::remove_dir_all(&staging);
        anyhow::bail!("the bundle carries no {session_id} folder");
    }
    let marker_json = serde_json::to_string(&marker)?;
    std::fs::write(staged_session.join(REMOTE_COPY_FILE), marker_json)?;

    let current = session_dir(&dir, session_id);
    if current.exists() {
        std::fs::remove_dir_all(&current)?;
    }
    std::fs::rename(&staged_session, &current)?;
    let _ = std::fs::remove_dir_all(&staging);

    // The list reads the index, so the copy has to be in it — and marked as
    // belonging to another computer.
    let _ = blazer_core::update_session_index_in_dir(
        &dir,
        session_id,
        None,
        Some(marker.title.trim()),
        None,
        None,
    );
    let _ = blazer_core::set_session_origin_in_dir(&dir, session_id, REMOTE_ORIGIN);
    Ok(())
}

/// True when a tar entry path is safe to unpack under the sessions dir: it must be
/// relative (no root/prefix), free of `..` components, and rooted at a valid
/// session-id segment. Rejecting this prevents Zip-Slip — an uploaded archive
/// whose entries climb out of the sessions root and overwrite arbitrary files.
/// Pure — unit-tested. (Note: the `tar` *writer* refuses `..` paths, but the tar
/// format permits them and other tools/languages emit them, so the *reader* must
/// validate independently.)
pub(crate) fn is_safe_archive_entry(entry_path: &std::path::Path) -> bool {
    use std::path::Component;
    let mut components = entry_path.components();
    let Some(Component::Normal(first)) = components.next() else {
        return false;
    };
    if entry_path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return false;
    }
    is_safe_session_id(&first.to_string_lossy())
}

// ---------------------------------------------------------------------------
// GET /api/sessions
// ---------------------------------------------------------------------------

/// Returns the sessions index as JSON.
/// Includes title, preview, timestamps — everything in index.json.
///
/// Sessions whose owner is another computer are not on disk here: they come
/// from the remote registry, live, and they leave the list when their owner
/// disconnects (live mode keeps nothing).
pub async fn list_sessions_handler(
    State(state): State<Arc<crate::AppState>>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    match session_rows(&state) {
        Ok(rows) => {
            let dir = sessions_dir(&state.config);
            let sessions: Vec<serde_json::Value> = rows
                .into_iter()
                .filter(|row| row_is_archived(&dir, row) == query.archived)
                .collect();
            Json(json!({ "sessions": sessions })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// Whether a listing row is archived. Only the filesystem knows: the marker
/// lives in the session's own folder, so it survives a restart and travels with
/// the session.
fn row_is_archived(dir: &std::path::Path, row: &serde_json::Value) -> bool {
    row.get("id")
        .and_then(|id| id.as_str())
        .is_some_and(|id| session_is_archived(dir, id))
}

/// Every session row the server would show, before archived ones are chosen
/// between: the disk's index with the copies' own data folded in, and the live
/// remote sessions on top.
fn session_rows(state: &Arc<crate::AppState>) -> Result<Vec<serde_json::Value>, String> {
    let dir = sessions_dir(&state.config);
    let mut entries = load_session_index_in_dir(&dir).map_err(|e| e.to_string())?;
    // The on-disk index predates ephemeral sessions and can contain
    // stale incognito entries. Protocol loading is authoritative and
    // deliberately excludes ephemeral sessions.
    if let Ok(visible_sessions) = load_protocol_sessions(&dir) {
        let visible_ids = visible_sessions
            .into_iter()
            .map(|session| session.id)
            .collect::<std::collections::HashSet<_>>();
        entries.retain(|entry| visible_ids.contains(&entry.id));
    }
    entries.sort_by(|a, b| b.last_updated.cmp(&a.last_updated));
    let mut sessions = serde_json::to_value(&entries)
        .ok()
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    // A copy of a session that lives on somebody else's computer is an
    // ordinary entry here, and the live registry publishes the same
    // session while its owner is connected: one row, not two, and the
    // live one wins because it knows what the session is doing.
    let known = state.remote.known_ids();
    for row in sessions.iter_mut() {
        let Some(id) = row.get("id").and_then(|id| id.as_str()).map(str::to_string) else {
            continue;
        };
        if known.contains(&id) {
            *row = serde_json::Value::Null;
            continue;
        }
        if row.get("origin").and_then(|origin| origin.as_str()) != Some(REMOTE_ORIGIN) {
            continue;
        }
        if let Some((_, marker)) = remote_copy(&dir, &id) {
            row["machine"] = json!(marker.machine);
            // Its owner is not connected: that is what makes the web
            // draw it grey and read-only.
            row["connected"] = json!(false);
            row["state"] = json!(RemoteSessionState::Idle.as_str());
            row["workspace"] = json!(marker.workspace);
            // What another computer needs to list it as something it
            // could bring: whose it is, that there is a copy, and when
            // it last came up.
            row["install_id"] = json!(marker.install_id);
            row["has_copy"] = json!(true);
            row["uploaded_at"] = match remote_copy_uploaded_at(&dir, &id, &marker) {
                Some(uploaded_at) => json!(uploaded_at),
                None => serde_json::Value::Null,
            };
        }
    }
    sessions.retain(|row| !row.is_null());
    sessions.extend(state.remote.list());
    Ok(sessions)
}

/// `POST /api/sessions/{id}/archive` — `{"archived": true}` takes a session out
/// of the ordinary list, `{"archived": false}` puts it back. Nothing is
/// deleted: every file stays in the folder, which is what makes it safe.
///
/// A copy of another computer's session is the owner's to archive: the TUI that
/// wrote it says so with `install_id`, and the web with `browser` — which may
/// put it away but never delete it (`CopyAction`).
pub async fn archive_session_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(id): Path<String>,
    Json(body): Json<ArchiveRequest>,
) -> Response {
    if !is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    let dir = sessions_dir(&state.config);
    if let Some(refusal) = owner_refusal(
        &dir,
        &id,
        body.install_id.as_deref(),
        body.browser,
        CopyAction::Archive,
    ) {
        return refusal;
    }
    if !session_dir(&dir, &id).is_dir() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such session" })),
        )
            .into_response();
    }
    let marker = archived_marker_path(&dir, &id);
    let outcome = if body.archived {
        std::fs::write(
            &marker,
            serde_json::to_vec(&json!({
                "archived_at": blazer_core::session::now_ts(),
                "install_id": body.install_id,
            }))
            .unwrap_or_default(),
        )
    } else {
        match std::fs::remove_file(&marker) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    };
    match outcome {
        Ok(()) => Json(json!({ "id": id, "archived": body.archived })).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("could not archive: {error}") })),
        )
            .into_response(),
    }
}

pub async fn delete_session_files(
    state: &Arc<crate::AppState>,
    id: &str,
) -> Result<(), std::io::Error> {
    let dir = sessions_dir(&state.config);

    // Delete session directory (conversation.jsonl + assets/ + memory/)
    let sdir = session_dir(&dir, id);
    if sdir.exists() {
        std::fs::remove_dir_all(&sdir)?;
    }

    // Legacy flat .jsonl (in case migration hadn't run yet)
    let legacy = dir.join(format!("{}.jsonl", id));
    if legacy.exists() {
        let _ = std::fs::remove_file(&legacy);
    }

    // Remove from index
    let _ = remove_from_session_index_in_dir(&dir, id);

    let legacy_dir = legacy_sessions_dir(&state.config);
    if legacy_dir != dir {
        let legacy_session_dir = session_dir(&legacy_dir, id);
        if legacy_session_dir.exists() {
            let _ = std::fs::remove_dir_all(&legacy_session_dir);
        }
        let legacy_flat = legacy_dir.join(format!("{}.jsonl", id));
        if legacy_flat.exists() {
            let _ = std::fs::remove_file(&legacy_flat);
        }
        let _ = remove_from_session_index_in_dir(&legacy_dir, id);
    }

    // Also clean up any separate worktrees_dir entry (legacy)
    let wt = PathBuf::from(&state.config.storage.worktrees_dir)
        .join("sessions")
        .join(id);
    if wt.exists() {
        let _ = std::fs::remove_dir_all(&wt);
    }

    // Drop the persistent tool-output log for this session.
    let _ = cleanup_tool_output_session(id);

    // Forget the durable runner-workspace binding so the map doesn't keep stale ids.
    crate::runner::forget_session_binding(&PathBuf::from(&state.config.storage.worktrees_dir), id);

    // And the live swarm entry, for the same reason: a deleted conversation is
    // not a coordinator anything can reach any more.
    blazer_core::swarm_registry::forget_session(id);

    // The language servers it was the only user of go with it: they index a
    // project on behalf of a conversation, and that conversation is gone.
    blazer_core::lsp::registry::release_session(id);

    Ok(())
}

pub async fn delete_session_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(id): Path<String>,
    Query(owner): Query<OwnerQuery>,
) -> impl IntoResponse {
    if !is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    // D6 — a copy belongs to the computers that synced it: no spectator deletes
    // somebody else's work. A browser (`?browser=1`) is the account, not a
    // computer: from the web a copy is archived and recovered, and deleting it
    // for good is left to an owner (decision 2026-12-11, 20.4).
    if let Some(refusal) = owner_refusal(
        &sessions_dir(&state.config),
        &id,
        owner.install_id.as_deref(),
        owner.browser,
        CopyAction::Delete,
    ) {
        return refusal;
    }
    match delete_session_files(&state, &id).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "deleted": id }))).into_response(),
        Err(e) => {
            warn!("Failed to delete session dir for {}: {}", id, e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Failed to delete: {}", e) })),
            )
                .into_response()
        }
    }
}
// ---------------------------------------------------------------------------
// GET /api/sessions/:id/export  (pull: local → this server archive)
// ---------------------------------------------------------------------------
//
// Streams the session directory as a .tar.zstd archive.
// Archive layout:
//   <id>/conversation.jsonl
//   <id>/assets/<file>
//   <id>/memory/<file>

pub async fn export_session_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    if !is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    let dir = sessions_dir(&state.config);
    let sdir = session_dir(&dir, &id);

    if !sdir.exists() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Session not found" })),
        )
            .into_response();
    }

    // Build the tar.zstd in memory (sessions are typically small enough)
    let archive = match build_session_archive(&id, &sdir).await {
        Ok(bytes) => bytes,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };

    let filename = format!("session-{}.tar.zst", &id[..id.len().min(8)]);

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/zstd")
        .header(
            header::CONTENT_DISPOSITION,
            blazer_common::content_disposition("attachment", &filename),
        )
        .header(header::CONTENT_LENGTH, archive.len())
        .body(Body::from(archive))
        .unwrap()
        .into_response()
}

// ---------------------------------------------------------------------------
// POST /api/sessions/import  (push: archive → this server)
// ---------------------------------------------------------------------------
//
// Accepts a .tar.zst archive (same format as /export) as multipart upload and
// extracts it into sessions_dir. The session id is the archive's own first path
// segment, so importing a conversation that is already here would write over
// it — and a copy is what somebody keeps to protect a conversation, not what
// eats it. A name that exists is therefore a conflict (409) unless the request
// says `?overwrite=true`, which is the flag this endpoint promised and did not
// have. Nothing is written before that is decided: a refused import leaves every
// conversation exactly as it was.
//
// An archive is refused whole when one of its entries climbs out of sessions_dir
// (`is_safe_archive_entry`) or when it unpacks past the size cap.

/// `POST /api/sessions/import?overwrite=true`.
#[derive(Debug, Default, Deserialize)]
pub struct ImportQuery {
    /// Replace a conversation that is already here. Off by default: an import
    /// that overwrites silently is how a restore destroys what it restores.
    #[serde(default, deserialize_with = "query_flag")]
    pub overwrite: bool,
}

pub async fn import_session_handler(
    State(state): State<Arc<crate::AppState>>,
    Query(query): Query<ImportQuery>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    let dir = sessions_dir(&state.config);

    let mut uploads: Vec<(String, Vec<u8>)> = Vec::new();
    let mut errors = Vec::new();

    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        match field.bytes().await {
            Ok(bytes) => uploads.push((name, bytes.to_vec())),
            Err(e) => errors.push(format!("Failed to read field '{}': {}", name, e)),
        }
    }

    // Names first, writing second. The ids come from the archive itself, so the
    // answer to "does this exist?" is known before a single entry is unpacked.
    let mut conflicts: Vec<String> = Vec::new();
    let mut named: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, data) in uploads {
        match archive_session_ids(&data).await {
            Ok(ids) => {
                if !query.overwrite {
                    for id in ids {
                        if dir.join(&id).exists() && !conflicts.contains(&id) {
                            conflicts.push(id);
                        }
                    }
                }
                named.push((name, data));
            }
            Err(e) => errors.push(format!("{}: {}", name, e)),
        }
    }

    if !conflicts.is_empty() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "a conversation with that id is already here",
                // The client says this in the reader's language, and offers the
                // two ways out: replace it, or save it under another name.
                "code": "session_exists",
                "conflicts": conflicts,
            })),
        )
            .into_response();
    }

    let mut imported = Vec::new();
    for (name, data) in named {
        match extract_session_archive(&data, &dir).await {
            Ok(session_id) => imported.push(session_id),
            Err(e) => errors.push(format!("{}: {}", name, e)),
        }
    }

    if imported.is_empty() && !errors.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "errors": errors }))).into_response();
    }

    (
        StatusCode::OK,
        Json(json!({
            "imported": imported,
            "errors": errors,
        })),
    )
        .into_response()
}

/// The session ids an archive would write, read without writing anything.
///
/// The paths get the same guards the extraction applies — an entry that climbs
/// out of the sessions folder is refused here too, so a conflict answer cannot
/// be talked over by an archive that is unsafe anyway.
async fn archive_session_ids(data: &[u8]) -> anyhow::Result<Vec<String>> {
    use tar::Archive;
    use zstd::stream::read::Decoder;

    let decoder = Decoder::new(std::io::Cursor::new(data))?;
    let mut archive = Archive::new(decoder);
    let mut ids: Vec<String> = Vec::new();
    for entry in archive.entries()? {
        let entry = entry?;
        let entry_path = entry.path()?.to_path_buf();
        if !is_safe_archive_entry(&entry_path) {
            anyhow::bail!("unsafe archive entry: {}", entry_path.display());
        }
        let id = entry_path
            .components()
            .next()
            .map(|component| component.as_os_str().to_string_lossy().to_string())
            .unwrap_or_default();
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

// ---------------------------------------------------------------------------
// GET/POST /api/sessions/:id/prefs  (how the chat is held: pair and mode)
// ---------------------------------------------------------------------------
//
// Lote 192. The pair a web chat runs on and the mode its turns ask in used to
// live on the browser that chose them (the pair in its `localStorage`, the mode
// in memory), so the same conversation opened on a phone came up with another
// model and another mode. They belong to the conversation: this reads them from
// its transcript and writes them into it, which is what makes "the same chat"
// mean the same thing on every device.

use blazer_core::session::SessionPrefs;

/// A prefs write. Every field is optional and only the ones present are
/// written: the model modal sends the pair, the mode chip sends the mode, and
/// neither restates the other.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefsBody {
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
}

/// What the chat is told about a conversation's prefs, in the web's spelling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrefsAnswer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

fn prefs_answer(prefs: SessionPrefs) -> PrefsAnswer {
    PrefsAnswer {
        provider_id: prefs.provider_id,
        model: prefs.model,
        mode: prefs.mode,
    }
}

/// The five modes `normalize_client_mode` understands: the only names a chat can
/// send back, so the only ones worth storing.
fn known_client_mode(mode: &str) -> bool {
    matches!(mode, "chat" | "ask" | "edit" | "auto" | "plan")
}

/// What the server holds for a conversation, or `None` when it holds no such
/// conversation (a chat the browser minted an id for but never sent).
pub(crate) fn read_session_prefs(dir: &std::path::Path, id: &str) -> Option<SessionPrefs> {
    if !is_safe_session_id(id) {
        return None;
    }
    let path = blazer_core::session::session_file_path(dir, id);
    path.is_file()
        .then(|| blazer_core::session::load_session_prefs_in_dir(dir, id))
}

/// Write what a conversation remembers, and answer what it holds now.
///
/// An unknown mode is refused instead of folded: a name the chat cannot send
/// back would come out as a chip nobody can press.
pub(crate) fn write_session_prefs(
    dir: &std::path::Path,
    id: &str,
    prefs: SessionPrefs,
) -> anyhow::Result<SessionPrefs> {
    if !is_safe_session_id(id) {
        anyhow::bail!("invalid session id");
    }
    let mode = prefs
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .map(|mode| {
            if !known_client_mode(mode) {
                anyhow::bail!("unknown chat mode: {mode}");
            }
            Ok(mode.to_string())
        })
        .transpose()?;
    let sane = SessionPrefs {
        provider_id: prefs
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
        model: prefs
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string),
        mode,
    };
    let mut store = blazer_core::SessionStore::new_in_dir(dir, id)?;
    store.append_prefs(&sane)?;
    Ok(blazer_core::session::load_session_prefs_in_dir(dir, id))
}

pub async fn session_prefs_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    if !is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    match read_session_prefs(&sessions_dir(&state.config), &id) {
        Some(prefs) => (StatusCode::OK, Json(prefs_answer(prefs))).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "session not found" })),
        )
            .into_response(),
    }
}

pub async fn set_session_prefs_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PrefsBody>,
) -> impl IntoResponse {
    if !is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    let dir = sessions_dir(&state.config);
    if !blazer_core::session::session_file_path(&dir, &id).is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "session not found" })),
        )
            .into_response();
    }
    let prefs = SessionPrefs {
        provider_id: body.provider_id,
        model: body.model,
        mode: body.mode,
    };
    match write_session_prefs(&dir, &id, prefs) {
        Ok(saved) => (StatusCode::OK, Json(prefs_answer(saved))).into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// POST /api/sessions/:id/rename
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
pub struct RenameRequest {
    pub title: String,
}

/// Rename a session and lock the title so auto-naming never overrides it.
pub async fn rename_session_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(id): Path<String>,
    Json(body): Json<RenameRequest>,
) -> impl IntoResponse {
    if !is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    let title = body.title.trim().to_string();
    if title.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "title must not be empty" })),
        )
            .into_response();
    }
    let dir = sessions_dir(&state.config);
    let mut store = match blazer_core::SessionStore::new_in_dir(&dir, &id) {
        Ok(store) => store,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    };
    if let Err(e) = store.append_locked_title(&title) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    (StatusCode::OK, Json(json!({ "title": title }))).into_response()
}

// ---------------------------------------------------------------------------
// GET /api/sessions/:id/status  (`/status` of the web chat)
// ---------------------------------------------------------------------------
//
// What the chat's status card shows: the mode the session runs in, how much
// context it holds, and where compaction would fire. Read-only: it measures and
// writes nothing, and it calls no model.

use blazer_core::context_metrics::{compute_context_window_metrics, AUTO_PCT};

#[derive(Debug, Default, serde::Deserialize)]
pub struct StatusQuery {
    /// The pair the next turn will be sent with. Its model is what fixes the
    /// window the figures are a share of; absent, the active route answers.
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

/// The session's picture, as `/status` draws it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionStatus {
    /// The mode the session was created in, when its transcript says.
    pub mode: Option<String>,
    /// Messages of the conversation, from the last compaction on.
    pub messages: usize,
    /// What the card shows as "context used": the provider's own count of the
    /// last call when there is one, the estimate over the transcript otherwise.
    pub used_tokens: usize,
    /// true = the provider counted it, false = estimated here.
    pub real: bool,
    pub estimated_tokens: usize,
    pub max_context_tokens: usize,
    pub auto_compact_at_tokens: usize,
    pub last_input_tokens: Option<u64>,
    /// How this server contains the commands of a web workspace, when that is
    /// not what its bubblewrap jail does (lot 197, decision 12). The card shows
    /// it as its own row so «modo auto» cannot read as «contained».
    pub sandbox: SandboxStatus,
}

/// How the commands of a web workspace are contained, as the `/status` card
/// says it.
///
/// The web chat's shell runs in `blazer-runner`'s bubblewrap jail, and a
/// published product has to say when that is not true — a server without
/// bubblewrap, or a platform that never had it. `state` is the state's own
/// name, not a phrase: the card is what puts a sentence around it, in the two
/// languages (`web/src/lib/chat/statusCard.ts`).
///
/// `no-platform` is its own value on purpose (lot 197, decision 12): on Windows
/// and macOS there is no jail to install and none to turn on, and a card that
/// said «no jail» for that and for a missing `bwrap` would send somebody looking
/// for a package that cannot help.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SandboxStatus {
    /// `jailed` | `off` | `unusable` | `no-platform`.
    pub state: &'static str,
    /// The OS this server runs on, as `serverPlatform` already names it.
    pub platform: &'static str,
}

impl SandboxStatus {
    /// From what the machine answered about itself. Pure: the platform and the
    /// probe are arguments, so a test does not depend on the box it runs on.
    pub(crate) fn of(
        platform: blazer_core::tools::jail::Platform,
        bubblewrap: bool,
    ) -> Self {
        use blazer_core::tools::jail::{state, JailState, JailStatus};
        let probe = if bubblewrap {
            JailStatus::Ready
        } else {
            JailStatus::Missing
        };
        let state = match state(&probe, platform) {
            JailState::Active => "jailed",
            JailState::Off => "off",
            JailState::Unusable(_) => "unusable",
            JailState::NoPlatform(_) => "no-platform",
        };
        Self {
            state,
            platform: platform.os(),
        }
    }

    /// The same for this server: its platform and its own `bwrap` probe.
    pub(crate) fn here() -> Self {
        Self::of(
            blazer_core::tools::jail::Platform::here(),
            crate::host_capabilities::bubblewrap_available(),
        )
    }
}

/// [`SessionStatus`] from a transcript. Pure, and the only place the card's
/// arithmetic lives: the figures come from `compute_context_window_metrics`, the
/// same function the TUI's header and `/status` read, so the two surfaces cannot
/// disagree about what "context used" means.
pub(crate) fn status_report_from_entries(
    entries: &[blazer_core::SessionEntry],
    max_context_tokens: usize,
    sandbox: SandboxStatus,
) -> SessionStatus {
    use blazer_core::SessionEntry;

    let mode = entries.iter().rev().find_map(|entry| match entry {
        SessionEntry::SessionMeta { mode, .. } => mode
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        _ => None,
    });
    // Only what the model still sees: the last compaction's summary stands in
    // for everything above it.
    let start = blazer_core::session::last_compaction_index(entries).unwrap_or(0);
    let messages = entries[start..]
        .iter()
        .filter(|entry| {
            matches!(
                entry,
                SessionEntry::User { .. } | SessionEntry::Assistant { .. }
            )
        })
        .count();
    let last_input_tokens = entries.iter().rev().find_map(|entry| match entry {
        SessionEntry::LlmCallUsage { input_tokens, .. } => Some(*input_tokens),
        _ => None,
    });
    let metrics = compute_context_window_metrics(
        entries,
        max_context_tokens,
        None,
        None,
        AUTO_PCT,
        last_input_tokens.map(|tokens| tokens as usize),
    );
    SessionStatus {
        mode,
        messages,
        used_tokens: last_input_tokens
            .map(|tokens| tokens as usize)
            .unwrap_or(metrics.estimated_context_tokens),
        real: last_input_tokens.is_some(),
        estimated_tokens: metrics.estimated_context_tokens,
        max_context_tokens: metrics.max_context_tokens,
        auto_compact_at_tokens: metrics.auto_compact_threshold_tokens,
        last_input_tokens,
        sandbox,
    }
}

pub async fn session_status_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(id): Path<String>,
    Query(query): Query<StatusQuery>,
) -> impl IntoResponse {
    if !is_safe_session_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    // The window belongs to the model the next turn goes with. A pair that does
    // not resolve gets the DEFAULT window, never the active route's: the card
    // measures one model and a card measured against whatever provider some
    // other session used last is a wrong number wearing a right one's clothes.
    let max_context_tokens = match state
        .backend
        .provider_handle_for_request(query.provider_id.as_deref(), query.model.as_deref())
        .await
    {
        Ok(handle) => handle.config.context_size_for_active_model() as usize,
        Err(error) => {
            warn!(
                session = %id,
                %error,
                "status asked for a pair that did not resolve; the card shows the default window"
            );
            blazer_core::compaction::CompactionConfig::default().max_context_tokens
        }
    };
    let path = blazer_core::session::session_file_path(&sessions_dir(&state.config), &id);
    if !path.is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "session not found" })),
        )
            .into_response();
    }
    let entries = match blazer_core::session::load_entries_from_path(&path) {
        Ok(entries) => entries,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": error.to_string() })),
            )
                .into_response()
        }
    };
    (
        StatusCode::OK,
        Json(status_report_from_entries(
            &entries,
            max_context_tokens,
            SandboxStatus::here(),
        )),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Archive helpers
// ---------------------------------------------------------------------------

/// Build a .tar.zstd of a session directory in memory.
async fn build_session_archive(
    _session_id: &str,
    session_dir_path: &std::path::Path,
) -> anyhow::Result<Vec<u8>> {
    use tar::Builder;
    use zstd::stream::write::Encoder;

    let buf = Vec::new();
    let mut zstd_encoder = Encoder::new(buf, 3)?;
    let mut tar = Builder::new(&mut zstd_encoder);

    // Recursively add all files under session_dir_path, with paths relative
    // to the parent of session_dir_path so the archive root is `<id>/`.
    let parent = session_dir_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("session dir has no parent"))?;

    append_dir_recursive(&mut tar, session_dir_path, parent)?;

    tar.into_inner()?;
    Ok(zstd_encoder.finish()?)
}

fn append_dir_recursive<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    dir: &std::path::Path,
    base: &std::path::Path,
) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        let rel = path.strip_prefix(base)?;
        if path.is_dir() {
            tar.append_dir(rel, &path)?;
            append_dir_recursive(tar, &path, base)?;
        } else {
            tar.append_path_with_name(&path, rel)?;
        }
    }
    Ok(())
}

/// Extract a .tar.zstd session archive into `sessions_dir`.
/// Returns the session_id extracted from the archive root directory.
/// Cap on total bytes written when unpacking an imported session archive. A
/// small .tar.zst can decompress to gigabytes (zstd ratio ~1000:1); without this
/// a single authenticated upload could fill the server's disk (DoS). Sessions are
/// jsonl + assets — 512MB is generous.
const MAX_IMPORT_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;

async fn extract_session_archive(
    data: &[u8],
    sessions_dir: &std::path::Path,
) -> anyhow::Result<String> {
    extract_session_archive_capped(data, sessions_dir, MAX_IMPORT_UNPACKED_BYTES).await
}

async fn extract_session_archive_capped(
    data: &[u8],
    sessions_dir: &std::path::Path,
    max_unpacked_bytes: u64,
) -> anyhow::Result<String> {
    use std::io::Write;
    use tar::Archive;
    use zstd::stream::read::Decoder;

    let cursor = std::io::Cursor::new(data);
    let decoder = Decoder::new(cursor)?;
    let mut archive = Archive::new(decoder);

    let mut session_id: Option<String> = None;
    let mut total_written: u64 = 0;

    for entry in archive.entries()? {
        let mut entry = entry?;
        let entry_path = entry.path()?.to_path_buf();

        // Reject Zip-Slip: an entry path with `..`, a root/prefix component, or an
        // unsafe first segment could write outside sessions_dir when joined. The
        // archive is attacker-controlled (uploaded via POST /api/sessions/import),
        // so unpack() of a path like `../../../etc/cron.d/x` would be arbitrary
        // file write.
        if !is_safe_archive_entry(&entry_path) {
            anyhow::bail!("unsafe archive entry: {}", entry_path.display());
        }
        let id_str = entry_path
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .unwrap_or_default();
        if session_id.is_none() {
            session_id = Some(id_str);
        }

        let dest = sessions_dir.join(&entry_path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Copy with a hard cap on total decompressed bytes (zstd-bomb guard),
        // instead of entry.unpack() which writes unbounded.
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&dest)?;
            continue;
        }
        let remaining = max_unpacked_bytes.saturating_sub(total_written);
        let mut limited = std::io::Read::take(&mut entry, remaining + 1);
        let mut out = std::fs::File::create(&dest)?;
        let written = std::io::copy(&mut limited, &mut out)?;
        out.flush()?;
        total_written = total_written.saturating_add(written);
        if total_written > max_unpacked_bytes {
            let _ = std::fs::remove_file(&dest);
            anyhow::bail!(
                "archive exceeds the {}MB decompressed limit",
                max_unpacked_bytes / (1024 * 1024)
            );
        }
    }

    session_id.ok_or_else(|| anyhow::anyhow!("Archive is empty or malformed"))
}

#[cfg(test)]
mod import_tests {
    //! Importing is restoring: bringing back a conversation that is already
    //! here used to write over it without a word, so the copy ate the thing it
    //! was meant to protect. The api answers 409 now, and only `?overwrite=true`
    //! — what the code's own comment promised — replaces it.

    use super::*;
    use axum::{
        body::Body,
        http::{header, Request},
        routing::post,
        Router,
    };
    use tower::ServiceExt;

    const BOUNDARY: &str = "blazer-test-boundary";

    /// One `.tar.zst` holding `<id>/conversation.jsonl` — the shape `/export`
    /// writes and `/import` reads.
    fn archive(session_id: &str, body: &str) -> Vec<u8> {
        use tar::{Builder, Header};
        use zstd::stream::write::Encoder;
        let buf = Vec::new();
        let mut enc = Encoder::new(buf, 1).unwrap();
        {
            let mut tar = Builder::new(&mut enc);
            let bytes = body.as_bytes();
            let mut header = Header::new_gnu();
            header
                .set_path(format!("{session_id}/conversation.jsonl"))
                .unwrap();
            header.set_size(bytes.len() as u64);
            header.set_cksum();
            tar.append(&header, bytes).unwrap();
            tar.finish().unwrap();
        }
        enc.finish().unwrap()
    }

    fn multipart(data: &[u8]) -> (String, Vec<u8>) {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
                 filename=\"session.tar.zst\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
        (format!("multipart/form-data; boundary={BOUNDARY}"), body)
    }

    fn app(state: Arc<crate::AppState>) -> Router {
        Router::new()
            .route("/api/sessions/import", post(import_session_handler))
            .with_state(state)
    }

    async fn import(app: &Router, data: &[u8], uri: &str) -> (StatusCode, serde_json::Value) {
        let (content_type, body) = multipart(data);
        let request = Request::post(uri)
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// A conversation that is already here is not replaced by an import that
    /// did not say to.
    #[tokio::test]
    async fn an_existing_conversation_is_a_conflict() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            worktrees.path(),
        ));
        let dir = sessions_dir(&state.config);
        let existing = dir.join("sess-viva");
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::write(existing.join("conversation.jsonl"), b"la de antes\n").unwrap();
        let app = app(Arc::clone(&state));

        let (status, answer) = import(
            &app,
            &archive("sess-viva", "la de fuera\n"),
            "/api/sessions/import",
        )
        .await;

        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["code"], "session_exists");
        assert_eq!(answer["conflicts"][0], "sess-viva");
        assert_eq!(
            std::fs::read_to_string(existing.join("conversation.jsonl")).unwrap(),
            "la de antes\n",
            "a refused import must not touch the conversation it found"
        );
    }

    /// With `?overwrite=true` it is a restore, and it replaces.
    #[tokio::test]
    async fn overwriting_is_asked_for() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            worktrees.path(),
        ));
        let dir = sessions_dir(&state.config);
        let existing = dir.join("sess-viva");
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::write(existing.join("conversation.jsonl"), b"la de antes\n").unwrap();
        let app = app(Arc::clone(&state));

        let (status, answer) = import(
            &app,
            &archive("sess-viva", "la de fuera\n"),
            "/api/sessions/import?overwrite=true",
        )
        .await;

        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["imported"][0], "sess-viva");
        assert_eq!(
            std::fs::read_to_string(existing.join("conversation.jsonl")).unwrap(),
            "la de fuera\n"
        );
    }

    /// A name nobody here has is imported without asking anything.
    #[tokio::test]
    async fn a_new_conversation_imports_without_asking() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            worktrees.path(),
        ));
        let app = app(Arc::clone(&state));

        let (status, answer) = import(
            &app,
            &archive("sess-nueva", "hola\n"),
            "/api/sessions/import",
        )
        .await;

        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["imported"][0], "sess-nueva");
        let written = sessions_dir(&state.config).join("sess-nueva/conversation.jsonl");
        assert_eq!(std::fs::read_to_string(written).unwrap(), "hola\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_core::session_dir;

    #[test]
    fn accepts_legitimate_uuid_session_ids() {
        assert!(is_safe_session_id("550e8400-e29b-41d4-a716-446655440000"));
        assert!(is_safe_session_id("sess_abc-123.v2"));
    }

    #[tokio::test]
    async fn extract_rejects_archive_over_unpacked_cap() {
        use tar::{Builder, Header};
        use zstd::stream::write::Encoder;
        // A 1MB entry of highly-compressible zeros → tiny archive, but decompresses
        // to 1MB. With a 64KB test cap the guard must fire (triggers on the
        // DECOMPRESSED size, not the archive size = the zstd-bomb property).
        let body = vec![0u8; 1024 * 1024];
        let buf = Vec::new();
        let mut enc = Encoder::new(buf, 1).unwrap();
        {
            let mut tar = Builder::new(&mut enc);
            let mut header = Header::new_gnu();
            header.set_path("sess-bomb/big.bin").unwrap();
            header.set_size(body.len() as u64);
            header.set_cksum();
            tar.append(&header, &body[..]).unwrap();
            tar.finish().unwrap();
        }
        let archive = enc.finish().unwrap();
        assert!(
            archive.len() < 64 * 1024,
            "archive should be tiny: {}",
            archive.len()
        );

        let tmp = blazer_common::machine_guard::unique_temp_path("blazer-import-test");
        std::fs::create_dir_all(&tmp).unwrap();
        let res = extract_session_archive_capped(&archive, &tmp, 64 * 1024).await;
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(res.is_err(), "should reject: decompresses past the cap");
        assert!(res.unwrap_err().to_string().contains("decompressed limit"));
    }

    #[tokio::test]
    async fn extract_accepts_archive_within_cap() {
        use tar::{Builder, Header};
        use zstd::stream::write::Encoder;
        let body = b"hello session";
        let buf = Vec::new();
        let mut enc = Encoder::new(buf, 1).unwrap();
        {
            let mut tar = Builder::new(&mut enc);
            let mut header = Header::new_gnu();
            header.set_path("sess-ok/conversation.jsonl").unwrap();
            header.set_size(body.len() as u64);
            header.set_cksum();
            tar.append(&header, &body[..]).unwrap();
            tar.finish().unwrap();
        }
        let archive = enc.finish().unwrap();
        let tmp = blazer_common::machine_guard::unique_temp_path("blazer-import-test");
        std::fs::create_dir_all(&tmp).unwrap();
        let id = extract_session_archive_capped(&archive, &tmp, 64 * 1024)
            .await
            .unwrap();
        assert_eq!(id, "sess-ok");
        assert_eq!(
            std::fs::read(tmp.join("sess-ok/conversation.jsonl")).unwrap(),
            body
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_path_traversal_session_ids() {
        // The exact shapes an attacker would send to a destructive endpoint.
        assert!(!is_safe_session_id("../../etc"));
        assert!(!is_safe_session_id(".."));
        assert!(!is_safe_session_id("a/../../b"));
        assert!(!is_safe_session_id("foo/bar"));
        assert!(!is_safe_session_id("foo\\bar"));
        assert!(!is_safe_session_id(""));
        assert!(!is_safe_session_id("."));
    }

    #[test]
    fn rejected_ids_would_otherwise_escape_the_sessions_root() {
        // Demonstrates WHY the guard matters: session_dir does a bare join, so a
        // traversal id produces a path containing `..` components. When the OS
        // resolves that path (e.g. remove_dir_all), it climbs out of the sessions
        // root. `starts_with` is purely lexical and does NOT catch this — only the
        // id guard does, by refusing the `..` components before they ever reach
        // session_dir.
        use std::path::Component;
        let base = std::path::Path::new("/var/lib/blazer/sessions");
        let joined = session_dir(base, "../../../tmp/evil");
        // The joined path carries ParentDir components — the traversal vector.
        assert!(joined
            .components()
            .any(|c| matches!(c, Component::ParentDir)));
        // ...and our guard rejects exactly that id, so it never reaches the join.
        assert!(!is_safe_session_id("../../../tmp/evil"));
    }

    #[test]
    fn archive_entry_guard_rejects_zip_slip() {
        use std::path::Path;
        // Zip-Slip vectors: climb out of the sessions root or use absolute paths.
        assert!(!is_safe_archive_entry(Path::new("../../../tmp/evil.txt")));
        assert!(!is_safe_archive_entry(Path::new(
            "uuid/../../../etc/passwd"
        )));
        assert!(!is_safe_archive_entry(Path::new("/etc/passwd")));
        assert!(!is_safe_archive_entry(Path::new("..")));
        // First segment must be a valid session id, not a stray file.
        assert!(!is_safe_archive_entry(Path::new(
            "bad id/conversation.jsonl"
        )));
    }

    #[test]
    fn archive_entry_guard_accepts_well_formed_entries() {
        use std::path::Path;
        let id = "550e8400-e29b-41d4-a716-446655440000";
        assert!(is_safe_archive_entry(Path::new(&format!(
            "{id}/conversation.jsonl"
        ))));
        assert!(is_safe_archive_entry(Path::new(&format!(
            "{id}/assets/x.png"
        ))));
        assert!(is_safe_archive_entry(Path::new(&format!(
            "{id}/memory/m.md"
        ))));
    }
}

/// D6 — archiving, recovering and deleting a session (a copy of another
/// computer's included), and who is allowed to do it.
#[cfg(test)]
mod archive_tests {
    use super::*;
    use axum::extract::{Path, Query, State};

    fn state() -> (tempfile::TempDir, Arc<crate::AppState>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = crate::project_root_tests::test_state_with_worktrees_dir(dir.path());
        (dir, Arc::new(state))
    }

    /// A session the server lists: a real transcript in the store, which also
    /// writes its index entry.
    fn session(state: &Arc<crate::AppState>, id: &str) {
        let dir = sessions_dir(&state.config);
        let mut store = blazer_core::SessionStore::new_in_dir(&dir, id).expect("a store");
        store
            .append(&blazer_core::SessionEntry::SessionStart {
                session_id: id.to_string(),
                project_dir: None,
                ts: blazer_core::session::now_ts(),
            })
            .expect("the session starts");
        store
            .append(&blazer_core::SessionEntry::User {
                content: "hola".into(),
                ts: blazer_core::session::now_ts(),
                kind: None,
            })
            .expect("a message");
    }

    /// The marker that says the folder belongs to another computer, written by
    /// `install`. Every computer in `owners` owns it, and so does `install`.
    fn copy_marker(state: &Arc<crate::AppState>, id: &str, install: &str) {
        copy_marker_of(state, id, install, &[install]);
    }

    /// The same, for a copy that more than one computer has synced: every one
    /// of them is its owner.
    fn copy_marker_of(state: &Arc<crate::AppState>, id: &str, install: &str, owners: &[&str]) {
        let marker = RemoteCopyMarker {
            machine: "workstation".into(),
            install_id: install.into(),
            owners: owners.iter().map(|owner| owner.to_string()).collect(),
            title: "una copia".into(),
            workspace: "/home/user/project".into(),
            permission_mode: "auto".into(),
            owner_epoch: 3,
            uploaded_at: String::new(),
            messages: Vec::new(),
        };
        std::fs::write(
            remote_copy_marker_path(&sessions_dir(&state.config), id),
            serde_json::to_vec(&marker).unwrap(),
        )
        .expect("the copy marker");
    }

    async fn listed(state: &Arc<crate::AppState>, archived: bool) -> Vec<String> {
        let response = list_sessions_handler(
            State(Arc::clone(state)),
            Query(ListQuery { archived }),
        )
        .await
        .into_response();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("a body");
        let listing: serde_json::Value = serde_json::from_slice(&body).expect("json");
        listing["sessions"]
            .as_array()
            .expect("an array")
            .iter()
            .filter_map(|row| row["id"].as_str().map(str::to_string))
            .collect()
    }

    async fn archive(
        state: &Arc<crate::AppState>,
        id: &str,
        archived: bool,
        install: Option<&str>,
    ) -> StatusCode {
        archive_session_handler(
            State(Arc::clone(state)),
            Path(id.to_string()),
            Json(ArchiveRequest {
                archived,
                install_id: install.map(str::to_string),
                browser: false,
            }),
        )
        .await
        .status()
    }

    #[tokio::test]
    async fn archiving_takes_a_copy_out_of_the_list_and_recovering_brings_it_back() {
        let (_dir, state) = state();
        session(&state, "s1");
        copy_marker(&state, "s1", "inst-workstation");
        assert_eq!(listed(&state, false).await, vec!["s1".to_string()]);

        assert_eq!(archive(&state, "s1", true, Some("inst-workstation")).await, StatusCode::OK);
        assert!(
            listed(&state, false).await.is_empty(),
            "an archived copy stops appearing in the ordinary list"
        );
        assert_eq!(
            listed(&state, true).await,
            vec!["s1".to_string()],
            "and it is in the archived list, so it can be recovered"
        );
        assert!(
            sessions_dir(&state.config).join("s1/conversation.jsonl").is_file(),
            "archiving deletes nothing"
        );

        assert_eq!(
            archive(&state, "s1", false, Some("inst-workstation")).await,
            StatusCode::OK
        );
        assert_eq!(
            listed(&state, false).await,
            vec!["s1".to_string()],
            "recovering puts it back where it was"
        );
    }

    #[tokio::test]
    async fn deleting_a_copy_leaves_no_files_behind() {
        let (_dir, state) = state();
        session(&state, "s2");
        copy_marker(&state, "s2", "inst-workstation");
        let dir = sessions_dir(&state.config);
        assert!(dir.join("s2/conversation.jsonl").is_file());

        let response = delete_session_handler(
            State(Arc::clone(&state)),
            Path("s2".to_string()),
            Query(OwnerQuery {
                install_id: Some("inst-workstation".into()),
                ..OwnerQuery::default()
            }),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::OK);

        assert!(!session_dir(&dir, "s2").exists(), "the folder is gone");
        assert!(
            !archived_marker_path(&dir, "s2").exists(),
            "and its markers with it"
        );
        assert!(
            listed(&state, false).await.is_empty(),
            "nothing is left to list"
        );
    }

    #[tokio::test]
    async fn only_the_computer_that_owns_a_copy_may_archive_or_delete_it() {
        let (_dir, state) = state();
        session(&state, "s3");
        copy_marker(&state, "s3", "inst-workstation");

        assert_eq!(
            archive(&state, "s3", true, Some("inst-otro")).await,
            StatusCode::FORBIDDEN
        );
        assert!(!session_is_archived(&sessions_dir(&state.config), "s3"));

        let response = delete_session_handler(
            State(Arc::clone(&state)),
            Path("s3".to_string()),
            Query(OwnerQuery {
                install_id: Some("inst-otro".into()),
                ..OwnerQuery::default()
            }),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(
            sessions_dir(&state.config).join("s3/conversation.jsonl").is_file(),
            "a spectator deletes nothing"
        );
    }

    /// The two lists the web asks for: `?archived=1` is the spelling it writes
    /// (`web/src/lib/remote/copies.ts`), and `serde_urlencoded` only knows
    /// `true`/`false` for a `bool`, so it has to be understood on purpose.
    #[test]
    fn the_archived_list_understands_the_flag_the_web_writes() {
        let parse = |uri: &str| {
            let uri: axum::http::Uri = uri.parse().expect("a uri");
            let Query(query) = Query::<ListQuery>::try_from_uri(&uri).expect("the query parses");
            query.archived
        };
        assert!(parse("/api/sessions?archived=1"), "the web's `1`");
        assert!(parse("/api/sessions?archived=true"), "and the long spelling");
        assert!(!parse("/api/sessions?archived=0"), "`0` is not archived");
        assert!(!parse("/api/sessions?archived=false"));
        assert!(!parse("/api/sessions"), "and no flag is the ordinary list");
    }

    /// The web is the account, not a computer: it has no installation, and says
    /// so. From the web a copy is only ever put away and brought back — taking
    /// it out for good stays with the computers that synced it (decision
    /// 2026-12-11, 20.4). The shape of the request is half of that contract, so
    /// these go through the real deserializers.
    #[tokio::test]
    async fn the_web_archives_a_copy_and_only_its_own_computers_delete_it() {
        let (_dir, state) = state();
        session(&state, "s4");
        copy_marker(&state, "s4", "inst-workstation");
        let dir = sessions_dir(&state.config);

        let body: ArchiveRequest =
            serde_json::from_value(serde_json::json!({ "archived": true, "browser": true }))
                .expect("the web's archive body parses");
        let response =
            archive_session_handler(State(Arc::clone(&state)), Path("s4".to_string()), Json(body))
                .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "a browser is the account, and archiving is undoable"
        );
        assert!(session_is_archived(&dir, "s4"), "and the copy went away");

        let uri: axum::http::Uri = "/api/sessions/s4?browser=1".parse().expect("a uri");
        let Query(owner) =
            Query::<OwnerQuery>::try_from_uri(&uri).expect("the web's delete query parses");
        let response = delete_session_handler(
            State(Arc::clone(&state)),
            Path("s4".to_string()),
            Query(owner),
        )
        .await
        .into_response();
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "deleting for good belongs to the computer that synced the copy"
        );
        assert!(
            sessions_dir(&state.config).join("s4/conversation.jsonl").is_file(),
            "the copy is still there"
        );

        // And the computer that wrote it may still take it out for good.
        let uri: axum::http::Uri = "/api/sessions/s4?install_id=inst-workstation"
            .parse()
            .expect("a uri");
        let Query(owner) = Query::<OwnerQuery>::try_from_uri(&uri).expect("the owner's query");
        let response = delete_session_handler(
            State(Arc::clone(&state)),
            Path("s4".to_string()),
            Query(owner),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!session_dir(&dir, "s4").exists(), "the copy is gone");
    }

    /// Every computer that syncs a copy becomes one of its owners, not only the
    /// first one: the session came from the workstation, the laptop took it
    /// over and uploaded it again, and from then on both may put it away or
    /// delete it.
    #[tokio::test]
    async fn every_computer_that_synced_a_copy_owns_it() {
        let (_dir, state) = state();
        session(&state, "s5");
        copy_marker_of(
            &state,
            "s5",
            "inst-portatil",
            &["inst-workstation", "inst-portatil"],
        );

        assert_eq!(
            archive(&state, "s5", true, Some("inst-workstation")).await,
            StatusCode::OK,
            "the computer the copy came from still owns it"
        );
        assert_eq!(
            archive(&state, "s5", false, Some("inst-portatil")).await,
            StatusCode::OK,
            "and so does the one that synced it last"
        );

        let uri: axum::http::Uri = "/api/sessions/s5?install_id=inst-portatil"
            .parse()
            .expect("a uri");
        let Query(owner) = Query::<OwnerQuery>::try_from_uri(&uri).expect("the owner's query");
        let response = delete_session_handler(
            State(Arc::clone(&state)),
            Path("s5".to_string()),
            Query(owner),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::OK, "the second owner deletes it");

        // A computer that never synced it is still a spectator.
        session(&state, "s6");
        copy_marker_of(&state, "s6", "inst-portatil", &["inst-workstation", "inst-portatil"]);
        assert_eq!(
            archive(&state, "s6", true, Some("inst-tercero")).await,
            StatusCode::FORBIDDEN
        );
    }

    /// A copy uploaded again by another computer keeps the owners it had: the
    /// marker is merged, never overwritten with only the last one.
    #[test]
    fn an_upload_from_another_computer_adds_an_owner_and_keeps_the_rest() {
        let first = RemoteCopyMarker {
            machine: "workstation".into(),
            install_id: "inst-workstation".into(),
            owners: Vec::new(),
            title: "una copia".into(),
            workspace: String::new(),
            permission_mode: "auto".into(),
            owner_epoch: 1,
            uploaded_at: String::new(),
            messages: Vec::new(),
        };
        let owners = first.owners_after_an_upload("inst-portatil");
        assert_eq!(owners, vec!["inst-workstation", "inst-portatil"]);
        // Uploading again from the same computer does not repeat it.
        let second = RemoteCopyMarker {
            install_id: "inst-portatil".into(),
            owners: owners.clone(),
            ..first.clone()
        };
        assert_eq!(second.owners_after_an_upload("inst-portatil"), owners);
        // A marker written before owners existed still owns its copy.
        assert!(first.owns("inst-workstation"));
        assert!(!first.owns("inst-tercero"));
    }
}

#[cfg(test)]
mod prefs_tests {
    use super::*;
    use blazer_core::session::SessionPrefs;

    // Lote 192: how a web chat is held — the pair it runs on and the mode its
    // turns ask in — belongs to the conversation, on the server, so opening it
    // on a phone shows the same model and the same mode as the PC did.
    #[test]
    fn the_server_saves_and_reads_the_pair_and_the_mode_of_a_chat() {
        let dir = tempfile::tempdir().unwrap();
        let id = "web-chat";
        assert_eq!(
            read_session_prefs(dir.path(), id),
            None,
            "a conversation the server does not hold has no prefs to answer"
        );

        let mut store = blazer_core::SessionStore::new_in_dir(dir.path(), id).unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "hola".into(),
                ts: blazer_core::session::now_ts(),
                kind: None,
            })
            .unwrap();

        let prefs = SessionPrefs {
            provider_id: Some("chatgpt".into()),
            model: Some("gpt-6.2-sol".into()),
            mode: Some("plan".into()),
        };
        let saved = write_session_prefs(dir.path(), id, prefs.clone()).unwrap();
        assert_eq!(saved, prefs);
        assert_eq!(read_session_prefs(dir.path(), id), Some(prefs));
    }

    // A mode the server does not apply is refused instead of stored: the five
    // names are the vocabulary of `normalize_client_mode`, and a stored sixth
    // would come back to a chip that cannot send it.
    #[test]
    fn an_unknown_mode_is_refused_instead_of_stored() {
        let dir = tempfile::tempdir().unwrap();
        let id = "web-chat";
        let mut store = blazer_core::SessionStore::new_in_dir(dir.path(), id).unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "hola".into(),
                ts: blazer_core::session::now_ts(),
                kind: None,
            })
            .unwrap();

        let refused = write_session_prefs(
            dir.path(),
            id,
            SessionPrefs {
                mode: Some("yolo".into()),
                ..SessionPrefs::default()
            },
        );
        assert!(refused.is_err(), "yolo is not one of the chat's modes");
        assert_eq!(
            read_session_prefs(dir.path(), id).and_then(|prefs| prefs.mode),
            None
        );
    }

    // The two halves of what a chat remembers arrive from different places: the
    // model from the selector, the mode from the chip. Writing one must leave
    // the other where it was.
    #[test]
    fn saving_only_the_mode_leaves_the_model_alone() {
        let dir = tempfile::tempdir().unwrap();
        let id = "web-chat";
        let mut store = blazer_core::SessionStore::new_in_dir(dir.path(), id).unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "hola".into(),
                ts: blazer_core::session::now_ts(),
                kind: None,
            })
            .unwrap();
        write_session_prefs(
            dir.path(),
            id,
            SessionPrefs {
                provider_id: Some("local".into()),
                model: Some("ornith".into()),
                mode: Some("auto".into()),
            },
        )
        .unwrap();

        write_session_prefs(
            dir.path(),
            id,
            SessionPrefs {
                mode: Some("ask".into()),
                ..SessionPrefs::default()
            },
        )
        .unwrap();

        let prefs = read_session_prefs(dir.path(), id).unwrap();
        assert_eq!(prefs.mode.as_deref(), Some("ask"));
        assert_eq!(prefs.model.as_deref(), Some("ornith"));
        assert_eq!(prefs.provider_id.as_deref(), Some("local"));
    }
}

/// `/status` in the web chat: what a session holds right now.
///
/// It measures and it changes nothing — no model is called, nothing is
/// written. The numbers come from the same function every other surface
/// derives them from (`compute_context_window_metrics`), so the card cannot
/// disagree with the TUI's `<status>` about what "context used" means.
#[cfg(test)]
mod status_tests {
    use super::*;
    use blazer_core::session::now_ts;
    use blazer_core::SessionEntry;

    fn start(id: &str) -> SessionEntry {
        SessionEntry::SessionStart {
            session_id: id.to_string(),
            project_dir: None,
            ts: now_ts(),
        }
    }

    fn meta_mode(mode: &str) -> SessionEntry {
        SessionEntry::SessionMeta {
            title: None,
            preview: None,
            mode: Some(mode.to_string()),
            ephemeral: None,
            title_locked: None,
            model: None,
            provider_id: None,
            ts: now_ts(),
        }
    }

    fn user(text: &str) -> SessionEntry {
        SessionEntry::User {
            content: text.to_string(),
            ts: now_ts(),
            kind: None,
        }
    }

    fn assistant(text: &str) -> SessionEntry {
        SessionEntry::Assistant {
            content: text.to_string(),
            thinking: None,
            ts: now_ts(),
            input_tokens: None,
            output_tokens: None,
            model: None,
            provider: None,
            kind: None,
        }
    }

    fn usage(input: u64) -> SessionEntry {
        SessionEntry::LlmCallUsage {
            input_tokens: input,
            output_tokens: 10,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            ts: now_ts(),
        }
    }

    fn compaction(part: u32, summary: &str) -> SessionEntry {
        SessionEntry::Compaction {
            summary: summary.to_string(),
            part,
            ts: now_ts(),
            rung: None,
            trigger: None,
            report: None,
            replay_history: None,
        }
    }

    #[test]
    fn a_session_nobody_counted_yet_is_estimated_and_says_so() {
        let entries = vec![
            start("s1"),
            meta_mode("chat"),
            user("hola"),
            assistant("qué tal"),
        ];
        let status = status_report_from_entries(&entries, 200_000, jailed());
        assert_eq!(status.mode.as_deref(), Some("chat"));
        assert_eq!(status.messages, 2);
        assert!(!status.real, "no provider has counted this session yet");
        assert!(status.used_tokens > 0, "the estimate is still a number");
        assert_eq!(status.used_tokens, status.estimated_tokens);
        assert_eq!(status.max_context_tokens, 200_000);
        assert_eq!(status.auto_compact_at_tokens, 180_000);
        assert_eq!(status.last_input_tokens, None);
    }

    #[test]
    fn the_providers_count_of_the_last_call_wins_over_the_estimate() {
        let entries = vec![
            start("s1"),
            meta_mode("chat"),
            user("hola"),
            assistant("qué tal"),
            usage(1_234),
        ];
        let status = status_report_from_entries(&entries, 200_000, jailed());
        assert!(status.real, "the provider counted it");
        assert_eq!(status.used_tokens, 1_234);
        assert_eq!(status.last_input_tokens, Some(1_234));
    }

    #[test]
    fn a_compacted_session_counts_from_the_summary_on() {
        let long = "x".repeat(8_000);
        let entries = vec![
            start("s1"),
            meta_mode("chat"),
            user(&long),
            assistant(&long),
            compaction(1, "lo hablado hasta aquí"),
            user("y luego"),
            assistant("vale"),
        ];
        let status = status_report_from_entries(&entries, 200_000, jailed());
        assert_eq!(
            status.messages, 2,
            "only what follows the marker is still the conversation"
        );
        assert!(
            status.estimated_tokens < 1_000,
            "the summarised turns no longer count: {}",
            status.estimated_tokens
        );
    }

    #[test]
    fn a_session_that_never_named_a_mode_says_none() {
        let entries = vec![start("s1"), user("hola")];
        assert_eq!(status_report_from_entries(&entries, 200_000, jailed()).mode, None);
    }

    /// A server whose commands run in the runner's jail.
    fn jailed() -> SandboxStatus {
        SandboxStatus::of(blazer_core::tools::jail::Platform::Linux, true)
    }

    /// Lot 197, decision 12: the card says how the commands are contained, and
    /// a platform that never had a jail is its own state — not «no jail», which
    /// is what a Linux box without `bwrap` answers.
    #[test]
    fn the_sandbox_row_is_its_own_state_on_a_platform_that_has_none() {
        use blazer_core::tools::jail::Platform;

        assert_eq!(jailed().state, "jailed");
        assert_eq!(jailed().platform, "linux");

        let bare = SandboxStatus::of(Platform::Linux, false);
        assert_eq!(bare.state, "unusable", "Linux has a package to install");

        let windows = SandboxStatus::of(Platform::Windows, false);
        assert_eq!(windows.state, "no-platform");
        assert_eq!(windows.platform, "windows");
        assert_eq!(
            SandboxStatus::of(Platform::MacOs, true).state,
            "no-platform",
            "a probe cannot invent a jail the platform does not have"
        );
    }

    /// The report carries the state, so the card can draw it: a card with the
    /// numbers and no word about the containment would read as contained.
    #[test]
    fn the_status_carries_the_sandbox_it_was_given() {
        let entries = vec![start("s1"), meta_mode("auto"), user("hola")];
        let windows = SandboxStatus::of(blazer_core::tools::jail::Platform::Windows, false);
        let status = status_report_from_entries(&entries, 200_000, windows.clone());
        assert_eq!(status.sandbox, windows);
    }
}
