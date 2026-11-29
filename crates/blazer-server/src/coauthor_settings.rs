// The web's switch for the commit signature (`/api/settings/coauthor`).
//
// Remotely — a coder job, the web chat's clone — Blazer is the AUTHOR of the
// commits it makes (GitHub lists only authors under Contributors) and the
// person who launched the job is the co-author. The TUI has had a switch for
// its own half of the signature since 2026-10-31 (`/tools coauthor`, stored
// per session); the coder had none, so the only way to stop crediting was to
// stop using the coder. This is the same switch, one per server, on by
// default.
//
// The value lives in a writable JSON store rather than in server.toml: the
// server never writes its own TOML, and the established way to make a setting
// editable from a surface is the overlay pattern `research::load_settings_store`
// and `skills_api::load_settings_store` use — the store wins when present, an
// `Arc<RwLock<_>>` on AppState is what the coder reads, and a toggle lands on
// the next job instead of needing a restart.

use std::sync::Arc;

use axum::{extract::State, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Persisted value of the switch. `None` means "nobody has touched it", which
/// resolves to ON — the same default the TUI ships.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct CoauthorSettingsStoreFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coauthor: Option<bool>,
}

pub fn load_settings_store() -> CoauthorSettingsStoreFile {
    let Some(path) = blazer_common::llm::writable_coauthor_settings_path() else {
        return CoauthorSettingsStoreFile::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return CoauthorSettingsStoreFile::default();
    };
    // A corrupt store must not silently stop crediting the person: fall back
    // to "no opinion", which resolves to ON.
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_settings_store(store: &CoauthorSettingsStoreFile) -> std::io::Result<()> {
    let Some(path) = blazer_common::llm::writable_coauthor_settings_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(store).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

/// Startup resolution: the stored value wins, otherwise ON. Pure, so the
/// default is testable without touching the filesystem.
pub fn resolve_coauthor(store: &CoauthorSettingsStoreFile) -> bool {
    store.coauthor.unwrap_or(true)
}

/// GET /api/settings/coauthor — the live switch, as the coder reads it.
pub async fn settings_get_handler(State(state): State<Arc<crate::AppState>>) -> impl IntoResponse {
    let coauthor = *state.coauthor.read().await;
    Json(json!({ "coauthor": coauthor }))
}

#[derive(Debug, Deserialize)]
pub struct CoauthorSettingsUpdateRequest {
    pub coauthor: bool,
}

/// POST /api/settings/coauthor — persist and flip the live value. The answer
/// carries the value the server actually holds, plus the write error when
/// there is one: the UI echoes the server's truth instead of the requested
/// value, so a failed write cannot leave the box claiming a setting that
/// never took.
pub async fn settings_update_handler(
    State(state): State<Arc<crate::AppState>>,
    Json(body): Json<CoauthorSettingsUpdateRequest>,
) -> impl IntoResponse {
    let mut store = load_settings_store();
    store.coauthor = Some(body.coauthor);
    let error = save_settings_store(&store).err().map(|e| e.to_string());
    // In memory either way: the person asked for it now, and re-reading the
    // store to decide would make a failed write a silent no-op.
    *state.coauthor.write().await = body.coauthor;
    match error {
        Some(error) => {
            tracing::warn!(error = %error, "coauthor settings store write failed");
            Json(json!({ "coauthor": body.coauthor, "error": error }))
        }
        None => Json(json!({ "coauthor": body.coauthor })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decision Javiju made on 29-11: the web's switch starts ON, exactly
    /// like the TUI's. A server that shipped it OFF would stop crediting the
    /// person by default, which nobody asked for.
    #[test]
    fn the_switch_is_on_until_somebody_turns_it_off() {
        assert!(resolve_coauthor(&CoauthorSettingsStoreFile::default()));
        assert!(resolve_coauthor(&CoauthorSettingsStoreFile {
            coauthor: Some(true)
        }));
        assert!(!resolve_coauthor(&CoauthorSettingsStoreFile {
            coauthor: Some(false)
        }));
    }

    /// The store round-trips, and an unreadable one falls back to ON instead of
    /// turning the signature off behind the person's back.
    #[test]
    fn the_store_round_trips_and_a_broken_one_means_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("coauthor-settings.json");
        let store = CoauthorSettingsStoreFile {
            coauthor: Some(false),
        };
        let text = serde_json::to_string_pretty(&store).unwrap();
        std::fs::write(&path, &text).unwrap();
        let read: CoauthorSettingsStoreFile =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read, store);
        assert_eq!(
            serde_json::from_str::<CoauthorSettingsStoreFile>("not json").unwrap_or_default(),
            CoauthorSettingsStoreFile::default()
        );
    }
}
