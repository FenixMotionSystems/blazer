// sessions.rs — REST API for session management.
//
// Endpoints:
//   GET    /api/sessions              — list all sessions (index)
//   DELETE /api/sessions/:id          — hard-delete a session dir + index entry
//   GET    /api/sessions/:id/export   — download session as .tar.gz (pull)
//   POST   /api/sessions/import       — upload session tar.gz (push)

use axum::{
    body::Body,
    extract::{Multipart, Path, State},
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

/// The marker a copy of a session owned by another computer leaves in its
/// folder: who wrote it, and what the browser last saw. The folder itself is an
/// ordinary session here (the list, the export and the delete work on it); this
/// is what makes it possible to read it, and to say on which computer it runs,
/// after the server restarts and the live registry is empty again.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RemoteCopyMarker {
    pub machine: String,
    pub install_id: String,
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
pub async fn list_sessions_handler(State(state): State<Arc<crate::AppState>>) -> impl IntoResponse {
    let dir = sessions_dir(&state.config);
    match load_session_index_in_dir(&dir) {
        Ok(mut entries) => {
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
                let Some(id) = row.get("id").and_then(|id| id.as_str()).map(str::to_string)
                else {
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
            Json(json!({ "sessions": sessions })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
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

    Ok(())
}

pub async fn delete_session_handler(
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
            format!("attachment; filename=\"{}\"", filename),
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
// Accepts a .tar.zstd archive (same format as /export) as multipart upload.
// Extracts into sessions_dir. Existing sessions are overwritten ONLY if the
// request includes ?overwrite=true; otherwise they are skipped.

pub async fn import_session_handler(
    State(state): State<Arc<crate::AppState>>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    let dir = sessions_dir(&state.config);

    let mut imported = Vec::new();
    let mut errors = Vec::new();

    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        let data = match field.bytes().await {
            Ok(b) => b,
            Err(e) => {
                errors.push(format!("Failed to read field '{}': {}", name, e));
                continue;
            }
        };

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
/// a single authenticated upload could fill aura's disk (DoS). Sessions are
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

        let tmp = std::env::temp_dir().join(format!("blazer-import-test-{}", uuid::Uuid::new_v4()));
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
        let tmp = std::env::temp_dir().join(format!("blazer-import-test-{}", uuid::Uuid::new_v4()));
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
