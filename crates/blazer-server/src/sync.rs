// sync.rs — "git remote for sessions".
//
// The server acts as a remote for sessions so a user can continue work on
// another machine (Linux <-> Windows). Sessions are grouped under a *slug* and
// clients push/pull them selectively. This extends the single-session
// export/import in `sessions.rs` with a per-slug holding area and a multi-session
// bundle format.
//
// Endpoints (all behind the auth middleware, mounted in main.rs):
//   GET  /api/sync/:slug/sessions        — list sessions stored under the slug
//   POST /api/sync/:slug/push            — upload a bundle (.tar.zst), newest-wins
//   GET  /api/sync/:slug/pull[?ids=a,b]  — download selected (or all) as a bundle
//
// Conflict policy: a session is append-only (conversation.jsonl). When the same
// id exists on both sides with divergence, the MORE RECENTLY MODIFIED copy wins
// (by conversation.jsonl mtime), and the decision is reported. Byte-identical
// copies are a no-op. We deliberately do NOT merge jsonl line-by-line.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::{
    body::{Body, Bytes},
    extract::{Path as AxumPath, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use blazer_core::is_safe_session_id;
use serde::Deserialize;
use serde_json::json;

use crate::sessions::is_safe_archive_entry;

/// A slug is a single, safe path segment — same shape as a session id (no
/// traversal, no separators). `session_dir`/`join` do not sanitize, so every slug
/// from input is validated before it touches the filesystem.
pub fn is_safe_slug(slug: &str) -> bool {
    is_safe_session_id(slug)
}

/// Root holding area for synced sessions: `<worktrees_dir>/session-sync`.
fn sync_root(state: &crate::AppState) -> PathBuf {
    PathBuf::from(&state.config.storage.worktrees_dir).join("session-sync")
}

/// Directory for a single slug's sessions. Caller MUST have validated `slug`.
pub fn slug_dir(state: &crate::AppState, slug: &str) -> PathBuf {
    sync_root(state).join(slug)
}

/// Same decompressed-size cap as the single-session import (zstd-bomb guard).
const MAX_BUNDLE_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;

// ---------------------------------------------------------------------------
// GET /api/sync   — list the available slugs
// ---------------------------------------------------------------------------

pub async fn list_slugs_handler(State(state): State<Arc<crate::AppState>>) -> impl IntoResponse {
    let root = sync_root(&state);
    let mut slugs: Vec<serde_json::Value> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(slug) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_safe_slug(slug) {
                continue;
            }
            let count = list_slug_sessions(&path).map(|v| v.len()).unwrap_or(0);
            slugs.push(json!({ "slug": slug, "sessions": count }));
        }
    }
    slugs.sort_by(|a, b| {
        a.get("slug")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .cmp(b.get("slug").and_then(|v| v.as_str()).unwrap_or(""))
    });
    Json(json!({ "slugs": slugs })).into_response()
}

// ---------------------------------------------------------------------------
// GET /api/sync/:slug/sessions
// ---------------------------------------------------------------------------

pub async fn list_sync_sessions_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> impl IntoResponse {
    if !is_safe_slug(&slug) {
        return bad_request("invalid slug");
    }
    let dir = slug_dir(&state, &slug);
    match list_slug_sessions(&dir) {
        Ok(sessions) => Json(json!({ "slug": slug, "sessions": sessions })).into_response(),
        Err(e) => internal_error(e.to_string()),
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSessionInfo {
    pub id: String,
    pub title: Option<String>,
    pub updated_at: String,
    pub size_bytes: u64,
}

pub fn list_slug_sessions(dir: &Path) -> anyhow::Result<Vec<SyncSessionInfo>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !is_safe_session_id(&id) {
            continue;
        }
        let convo = path.join("conversation.jsonl");
        let updated_at = convo
            .metadata()
            .and_then(|m| m.modified())
            .map(chrono::DateTime::<chrono::Utc>::from)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_default();
        out.push(SyncSessionInfo {
            title: first_user_preview(&convo),
            id,
            updated_at,
            size_bytes: dir_size_bytes(&path),
        });
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(out)
}

/// Best-effort one-line title: the first user message's text, truncated. Cheap —
/// reads only until the first `"role":"user"` line. Returns None on any problem.
fn first_user_preview(convo: &Path) -> Option<String> {
    let text = std::fs::read_to_string(convo).ok()?;
    for line in text.lines() {
        let value: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let is_user = value.get("role").and_then(|r| r.as_str()) == Some("user")
            || value.get("type").and_then(|t| t.as_str()) == Some("user_message");
        if !is_user {
            continue;
        }
        let content = value
            .get("content")
            .and_then(|c| c.as_str())
            .or_else(|| value.get("text").and_then(|t| t.as_str()))?;
        let trimmed: String = content.split_whitespace().collect::<Vec<_>>().join(" ");
        if trimmed.is_empty() {
            continue;
        }
        return Some(trimmed.chars().take(80).collect());
    }
    None
}

fn dir_size_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            total += dir_size_bytes(&entry.path());
        } else if let Ok(meta) = entry.metadata() {
            total += meta.len();
        }
    }
    total
}

// ---------------------------------------------------------------------------
// POST /api/sync/:slug/push   (client/local -> server remote)
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PushOutcome {
    id: String,
    /// "written" (new or newer), "skipped_older", or "unchanged".
    result: String,
}

pub async fn push_sync_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    body: Bytes,
) -> impl IntoResponse {
    if !is_safe_slug(&slug) {
        return bad_request("invalid slug");
    }
    let dest = slug_dir(&state, &slug);
    if let Err(e) = std::fs::create_dir_all(&dest) {
        return internal_error(format!("creating slug dir: {e}"));
    }
    // One request body is one .tar.zst bundle carrying one or more sessions.
    match ingest_bundle(&body, &dest).await {
        Ok(outcomes) => Json(json!({ "slug": slug, "pushed": outcomes })).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

/// Decompress a bundle into a temp dir, then merge each session into `dest` with
/// the newest-wins policy. Returns one outcome per session in the bundle.
async fn ingest_bundle(data: &[u8], dest: &Path) -> anyhow::Result<Vec<PushOutcome>> {
    let staging = dest.join(format!(".incoming-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&staging)?;
    let result = (|| {
        extract_bundle_to(data, &staging, MAX_BUNDLE_UNPACKED_BYTES)?;
        merge_sessions(&staging, dest)
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Unpack a `.tar.zst` bundle under `base`. Every entry is validated against
/// Zip-Slip (`is_safe_archive_entry`) and the total decompressed size is capped.
fn extract_bundle_to(data: &[u8], base: &Path, max_unpacked_bytes: u64) -> anyhow::Result<()> {
    use std::io::Write;
    use tar::Archive;
    use zstd::stream::read::Decoder;

    let cursor = std::io::Cursor::new(data);
    let decoder = Decoder::new(cursor)?;
    let mut archive = Archive::new(decoder);

    let mut total_written: u64 = 0;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let entry_path = entry.path()?.to_path_buf();
        if !is_safe_archive_entry(&entry_path) {
            anyhow::bail!("unsafe archive entry: {}", entry_path.display());
        }
        let out_path = base.join(&entry_path);
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Preserve the original mtime so the newest-wins conflict policy reflects
        // when the session was actually edited, not when it was unpacked here.
        let entry_mtime = entry.header().mtime().ok();
        let remaining = max_unpacked_bytes.saturating_sub(total_written);
        let mut limited = std::io::Read::take(&mut entry, remaining + 1);
        let mut out = std::fs::File::create(&out_path)?;
        let written = std::io::copy(&mut limited, &mut out)?;
        out.flush()?;
        if let Some(secs) = entry_mtime {
            let _ = out.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs));
        }
        total_written = total_written.saturating_add(written);
        if total_written > max_unpacked_bytes {
            anyhow::bail!(
                "bundle exceeds the {}MB decompressed limit",
                max_unpacked_bytes / (1024 * 1024)
            );
        }
    }
    Ok(())
}

/// Merge every top-level `<session-id>/` dir from `staging` into `dest` applying
/// newest-wins (by conversation.jsonl mtime). Byte-identical → unchanged.
fn merge_sessions(staging: &Path, dest: &Path) -> anyhow::Result<Vec<PushOutcome>> {
    let mut outcomes = Vec::new();
    for entry in std::fs::read_dir(staging)?.flatten() {
        let incoming = entry.path();
        if !incoming.is_dir() {
            continue;
        }
        let Some(id) = incoming
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !is_safe_session_id(&id) {
            continue;
        }
        let target = dest.join(&id);
        let result = if !target.exists() {
            move_replace(&incoming, &target)?;
            "written"
        } else {
            match compare_sessions(&incoming, &target) {
                SessionRelation::Identical => "unchanged",
                SessionRelation::IncomingNewer => {
                    move_replace(&incoming, &target)?;
                    "written"
                }
                SessionRelation::IncomingOlderOrSame => "skipped_older",
            }
        };
        outcomes.push(PushOutcome {
            id,
            result: result.to_string(),
        });
    }
    Ok(outcomes)
}

enum SessionRelation {
    Identical,
    IncomingNewer,
    IncomingOlderOrSame,
}

/// Compare two session dirs by their conversation.jsonl: identical bytes → no-op;
/// otherwise the more recently modified wins.
fn compare_sessions(incoming: &Path, existing: &Path) -> SessionRelation {
    let inc = incoming.join("conversation.jsonl");
    let exi = existing.join("conversation.jsonl");
    if let (Ok(a), Ok(b)) = (std::fs::read(&inc), std::fs::read(&exi)) {
        if a == b {
            return SessionRelation::Identical;
        }
    }
    let inc_mtime = mtime(&inc);
    let exi_mtime = mtime(&exi);
    if inc_mtime > exi_mtime {
        SessionRelation::IncomingNewer
    } else {
        SessionRelation::IncomingOlderOrSame
    }
}

fn mtime(path: &Path) -> std::time::SystemTime {
    path.metadata()
        .and_then(|m| m.modified())
        .unwrap_or(std::time::UNIX_EPOCH)
}

/// Replace `target` with `src` (remove the old dir first so a smaller new session
/// doesn't leave stale files behind).
fn move_replace(src: &Path, target: &Path) -> anyhow::Result<()> {
    if target.exists() {
        std::fs::remove_dir_all(target)?;
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, target) {
        Ok(()) => Ok(()),
        // rename across dirs on the same fs should work; fall back to copy on EXDEV.
        Err(_) => {
            copy_dir_recursive(src, target)?;
            Ok(())
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)?.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// GET /api/sync/:slug/pull   (server remote -> client/local)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct PullQuery {
    /// Comma-separated session ids to pull. Absent/empty → all sessions in the slug.
    ids: Option<String>,
}

pub async fn pull_sync_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    Query(query): Query<PullQuery>,
) -> impl IntoResponse {
    if !is_safe_slug(&slug) {
        return bad_request("invalid slug");
    }
    let dir = slug_dir(&state, &slug);
    if !dir.exists() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "slug not found" })),
        )
            .into_response();
    }

    // Resolve the requested ids (validated) or fall back to every session.
    let requested: Option<Vec<String>> = query.ids.as_deref().map(|raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    });
    let mut ids: Vec<String> = match requested {
        Some(list) if !list.is_empty() => list,
        _ => match list_slug_sessions(&dir) {
            Ok(sessions) => sessions.into_iter().map(|s| s.id).collect(),
            Err(e) => return internal_error(e.to_string()),
        },
    };
    ids.retain(|id| is_safe_session_id(id) && dir.join(id).is_dir());
    if ids.is_empty() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no matching sessions to pull" })),
        )
            .into_response();
    }

    match build_bundle(&dir, &ids) {
        Ok(bytes) => {
            let filename = format!("sync-{}-{}.tar.zst", &slug[..slug.len().min(12)], ids.len());
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/zstd")
                .header(
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{filename}\""),
                )
                .header(header::CONTENT_LENGTH, bytes.len())
                .body(Body::from(bytes))
                .unwrap()
                .into_response()
        }
        Err(e) => internal_error(e.to_string()),
    }
}

/// Build a multi-session `.tar.zst` bundle: each session dir is added with its
/// `<id>/...` root, so the same archive shape as the single-session export — just
/// with several roots. Extractable by `extract_bundle_to`.
fn build_bundle(slug_dir: &Path, ids: &[String]) -> anyhow::Result<Vec<u8>> {
    use tar::Builder;
    use zstd::stream::write::Encoder;

    let buf = Vec::new();
    let mut encoder = Encoder::new(buf, 3)?;
    {
        let mut tar = Builder::new(&mut encoder);
        for id in ids {
            let session_path = slug_dir.join(id);
            if !session_path.is_dir() {
                continue;
            }
            append_dir_recursive(&mut tar, &session_path, slug_dir)?;
        }
        tar.into_inner()?;
    }
    Ok(encoder.finish()?)
}

fn append_dir_recursive<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    dir: &Path,
    base: &Path,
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

// ---------------------------------------------------------------------------
// Small response helpers
// ---------------------------------------------------------------------------

fn bad_request(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response()
}

fn internal_error(msg: String) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": msg })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tar::{Builder, Header};
    use zstd::stream::write::Encoder;

    fn make_bundle(sessions: &[(&str, &[(&str, &[u8])])]) -> Vec<u8> {
        let buf = Vec::new();
        let mut enc = Encoder::new(buf, 1).unwrap();
        {
            let mut tar = Builder::new(&mut enc);
            for (id, files) in sessions {
                for (rel, body) in *files {
                    let mut header = Header::new_gnu();
                    header.set_path(format!("{id}/{rel}")).unwrap();
                    header.set_size(body.len() as u64);
                    header.set_mtime(2_000_000_000);
                    header.set_cksum();
                    tar.append(&header, &body[..]).unwrap();
                }
            }
            tar.finish().unwrap();
        }
        enc.finish().unwrap()
    }

    #[test]
    fn slug_guard_matches_session_id_rules() {
        assert!(is_safe_slug("my-project"));
        assert!(is_safe_slug("550e8400-e29b-41d4-a716-446655440000"));
        assert!(!is_safe_slug("../etc"));
        assert!(!is_safe_slug("a/b"));
        assert!(!is_safe_slug(""));
    }

    #[test]
    fn push_then_pull_roundtrip_with_assets_and_selective() {
        let tmp = std::env::temp_dir().join(format!("blazer-sync-{}", uuid::Uuid::new_v4()));
        let dest = tmp.join("slug");
        std::fs::create_dir_all(&dest).unwrap();

        // Push two sessions, each with conversation.jsonl + an asset.
        let bundle = make_bundle(&[
            (
                "sess-a",
                &[
                    (
                        "conversation.jsonl",
                        b"{\"role\":\"user\",\"content\":\"hi a\"}\n",
                    ),
                    ("assets/a.txt", b"asset-a"),
                ],
            ),
            (
                "sess-b",
                &[(
                    "conversation.jsonl",
                    b"{\"role\":\"user\",\"content\":\"hi b\"}\n",
                )],
            ),
        ]);
        let outcomes = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(ingest_bundle(&bundle, &dest))
            .unwrap();
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes.iter().all(|o| o.result == "written"));
        assert!(dest.join("sess-a/assets/a.txt").exists());

        // List sees both, with a derived title.
        let listed = list_slug_sessions(&dest).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed
            .iter()
            .any(|s| s.id == "sess-a" && s.title.as_deref() == Some("hi a")));

        // Selective pull of just sess-a → bundle contains only sess-a (+ asset).
        let bytes = build_bundle(&dest, &["sess-a".to_string()]).unwrap();
        let check = tmp.join("check");
        std::fs::create_dir_all(&check).unwrap();
        extract_bundle_to(&bytes, &check, MAX_BUNDLE_UNPACKED_BYTES).unwrap();
        assert!(check.join("sess-a/assets/a.txt").exists());
        assert!(!check.join("sess-b").exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn push_conflict_newest_wins_and_identical_is_noop() {
        let tmp = std::env::temp_dir().join(format!("blazer-sync-{}", uuid::Uuid::new_v4()));
        let dest = tmp.join("slug");
        std::fs::create_dir_all(&dest).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();

        // Seed an existing session with an OLD mtime (year ~2001).
        let existing = dest.join("sess-x");
        std::fs::create_dir_all(&existing).unwrap();
        let convo = existing.join("conversation.jsonl");
        std::fs::write(&convo, b"old\n").unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&convo)
            .unwrap()
            .set_modified(old)
            .unwrap();

        // Incoming with a NEWER mtime (the bundle sets mtime 2_000_000_000) wins.
        let bundle = make_bundle(&[("sess-x", &[("conversation.jsonl", b"new and longer\n")])]);
        let outcomes = rt.block_on(ingest_bundle(&bundle, &dest)).unwrap();
        assert_eq!(outcomes[0].result, "written");
        assert_eq!(
            std::fs::read(existing.join("conversation.jsonl")).unwrap(),
            b"new and longer\n"
        );

        // Pushing the very same bytes again → unchanged (no-op).
        let same = make_bundle(&[("sess-x", &[("conversation.jsonl", b"new and longer\n")])]);
        let outcomes = rt.block_on(ingest_bundle(&same, &dest)).unwrap();
        assert_eq!(outcomes[0].result, "unchanged");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extract_rejects_zip_slip_entry() {
        let tmp = std::env::temp_dir().join(format!("blazer-sync-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        // The tar *writer* refuses `..` paths, but a first segment that is not a
        // valid session id is just as unsafe (it is not rooted at a known id) and
        // must be rejected by our reader guard.
        let buf = Vec::new();
        let mut enc = Encoder::new(buf, 1).unwrap();
        {
            let mut tar = Builder::new(&mut enc);
            let body = b"evil";
            let mut header = Header::new_gnu();
            header.set_path("bad id/conversation.jsonl").unwrap();
            header.set_size(body.len() as u64);
            header.set_cksum();
            tar.append(&header, &body[..]).unwrap();
            tar.finish().unwrap();
        }
        let bundle = enc.finish().unwrap();
        let res = extract_bundle_to(&bundle, &tmp, MAX_BUNDLE_UNPACKED_BYTES);
        assert!(res.is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
