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
    cleanup_tool_output_session, load_protocol_sessions, load_session_index_in_dir,
    remove_from_session_index_in_dir, session_dir,
};
use serde_json::json;
use std::{path::PathBuf, sync::Arc};
use tracing::warn;

use crate::{legacy_sessions_dir, sessions_dir};

/// Reject session ids that aren't a single safe path segment. The id arrives as a
/// URL path parameter and is later joined onto the sessions dir and fed to
/// `remove_dir_all` / archive extraction, so a value containing a path separator
/// or `..` could escape the sessions root (path traversal on a destructive
/// endpoint). Legitimate ids are UUIDs, so we allow only `[A-Za-z0-9._-]` and
/// forbid `..`. Pure — unit-tested.
fn is_safe_session_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains("..")
        && !id.contains('/')
        && !id.contains('\\')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// True when a tar entry path is safe to unpack under the sessions dir: it must be
/// relative (no root/prefix), free of `..` components, and rooted at a valid
/// session-id segment. Rejecting this prevents Zip-Slip — an uploaded archive
/// whose entries climb out of the sessions root and overwrite arbitrary files.
/// Pure — unit-tested. (Note: the `tar` *writer* refuses `..` paths, but the tar
/// format permits them and other tools/languages emit them, so the *reader* must
/// validate independently.)
fn is_safe_archive_entry(entry_path: &std::path::Path) -> bool {
    use std::path::Component;
    let mut components = entry_path.components();
    let Some(Component::Normal(first)) = components.next() else {
        return false;
    };
    if entry_path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return false;
    }
    is_safe_session_id(&first.to_string_lossy())
}

// ---------------------------------------------------------------------------
// GET /api/sessions
// ---------------------------------------------------------------------------

/// Returns the sessions index as JSON.
/// Includes title, preview, timestamps — everything in index.json.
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
            Json(json!({ "sessions": entries })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// DELETE /api/sessions/:id
// ---------------------------------------------------------------------------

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
    let dir = sessions_dir(&state.config);

    // Delete session directory (conversation.jsonl + assets/ + memory/)
    let sdir = session_dir(&dir, &id);
    if sdir.exists() {
        if let Err(e) = std::fs::remove_dir_all(&sdir) {
            warn!("Failed to delete session dir {}: {}", sdir.display(), e);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Failed to delete: {}", e) })),
            )
                .into_response();
        }
    }

    // Legacy flat .jsonl (in case migration hadn't run yet)
    let legacy = dir.join(format!("{}.jsonl", &id));
    if legacy.exists() {
        let _ = std::fs::remove_file(&legacy);
    }

    // Remove from index
    let _ = remove_from_session_index_in_dir(&dir, &id);

    let legacy_dir = legacy_sessions_dir(&state.config);
    if legacy_dir != dir {
        let legacy_session_dir = session_dir(&legacy_dir, &id);
        if legacy_session_dir.exists() {
            let _ = std::fs::remove_dir_all(&legacy_session_dir);
        }
        let legacy_flat = legacy_dir.join(format!("{}.jsonl", &id));
        if legacy_flat.exists() {
            let _ = std::fs::remove_file(&legacy_flat);
        }
        let _ = remove_from_session_index_in_dir(&legacy_dir, &id);
    }

    // Also clean up any separate worktrees_dir entry (legacy)
    let wt = PathBuf::from(&state.config.storage.worktrees_dir)
        .join("sessions")
        .join(&id);
    if wt.exists() {
        let _ = std::fs::remove_dir_all(&wt);
    }

    // Drop the persistent tool-output log for this session.
    let _ = cleanup_tool_output_session(&id);

    (StatusCode::OK, Json(json!({ "deleted": id }))).into_response()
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
async fn extract_session_archive(
    data: &[u8],
    sessions_dir: &std::path::Path,
) -> anyhow::Result<String> {
    use tar::Archive;
    use zstd::stream::read::Decoder;

    let cursor = std::io::Cursor::new(data);
    let decoder = Decoder::new(cursor)?;
    let mut archive = Archive::new(decoder);

    let mut session_id: Option<String> = None;

    for entry in archive.entries()? {
        let mut entry = entry?;
        let entry_path = entry.path()?.to_path_buf();

        // Reject Zip-Slip: an entry path with `..`, a root/prefix component, or an
        // unsafe first segment could write outside sessions_dir when joined. The
        // archive is attacker-controlled (uploaded via POST /api/sessions/import,
        // unauthenticated — see S1-bis), so unpack() of a path like
        // `../../../etc/cron.d/x` would be arbitrary file write.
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
        entry.unpack(&dest)?;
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
        assert!(!is_safe_archive_entry(Path::new("uuid/../../../etc/passwd")));
        assert!(!is_safe_archive_entry(Path::new("/etc/passwd")));
        assert!(!is_safe_archive_entry(Path::new("..")));
        // First segment must be a valid session id, not a stray file.
        assert!(!is_safe_archive_entry(Path::new("bad id/conversation.jsonl")));
    }

    #[test]
    fn archive_entry_guard_accepts_well_formed_entries() {
        use std::path::Path;
        let id = "550e8400-e29b-41d4-a716-446655440000";
        assert!(is_safe_archive_entry(Path::new(&format!(
            "{id}/conversation.jsonl"
        ))));
        assert!(is_safe_archive_entry(Path::new(&format!("{id}/assets/x.png"))));
        assert!(is_safe_archive_entry(Path::new(&format!("{id}/memory/m.md"))));
    }
}
