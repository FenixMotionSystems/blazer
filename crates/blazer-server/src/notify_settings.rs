// The notices' switch, one answer for every surface (`/api/settings/notify`).
//
// The decision of 11-12 (6.4), in the owner's words: notices are «desactivados
// por defecto y con interruptor; cuando están encendidos, solo para el Coder,
// las tareas largas y las sesiones que no están en foco; no para el chat
// normal. Igual en la TUI». The lot 211's research fixed the details: a long
// task is a turn (or a Coder job) that took 60 s or more of wall clock and is
// announced when it ends or fails; a permission or a question is announced
// after 15 s with nobody in front of it and taken back when it is answered.
//
// The preference lives in a writable JSON store beside `providers.json`, like
// `coauthor-settings.json` and `skills-settings.json`, so one answer travels
// between the phone, the laptop and the TUI. What stays on each device — the
// browser's permission, its push subscription — is not in here.
//
// Absent means OFF, and a store that cannot be read also means OFF: a notice is
// something the person asked for, and a file that fails to parse is not a yes
// (it is the opposite of the co-author switch, where failing to read must not
// stop crediting anybody).

use std::sync::Arc;

use axum::{extract::State, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// How long a turn or a Coder job has to take to count as «long». A constant of
/// the decision's own research (lote 211), carried in the store so it can be
/// raised without a build — never written by the UI on every save.
pub const DEFAULT_LONG_TASK_SECONDS: u32 = 60;

/// The switch as every surface reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifySettings {
    /// The master switch. OFF unless somebody turned it on.
    pub enabled: bool,
    /// Coder jobs: they are never in front of the person by definition.
    pub coder: bool,
    /// Turns (or jobs) that took `long_task_seconds` or more, announced at the
    /// end — never at half.
    pub long_tasks: bool,
    /// Permissions and questions, after nobody has been in front of them.
    pub permissions: bool,
    pub long_task_seconds: u32,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            coder: true,
            long_tasks: true,
            permissions: true,
            long_task_seconds: DEFAULT_LONG_TASK_SECONDS,
        }
    }
}

/// What the file holds: every field optional, because a file written by an
/// older build has only some of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifySettingsStoreFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coder: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_tasks: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_task_seconds: Option<u32>,
}

/// What is in force: the store wins where it says something, the factory
/// defaults answer the rest. Pure, so both defaults and a half-written file are
/// testable without touching the filesystem.
pub fn resolve_notify(store: &NotifySettingsStoreFile) -> NotifySettings {
    let defaults = NotifySettings::default();
    NotifySettings {
        enabled: store.enabled.unwrap_or(defaults.enabled),
        coder: store.coder.unwrap_or(defaults.coder),
        long_tasks: store.long_tasks.unwrap_or(defaults.long_tasks),
        permissions: store.permissions.unwrap_or(defaults.permissions),
        long_task_seconds: store
            .long_task_seconds
            .filter(|seconds| *seconds > 0)
            .unwrap_or(defaults.long_task_seconds),
    }
}

/// What is in force on this machine right now. A store that cannot be read — no
/// path, no file, broken JSON — is «nobody has said yes», which is the same
/// answer as a store that is not there.
pub fn load_notify() -> NotifySettings {
    let Some(path) = blazer_common::llm::writable_notify_settings_path() else {
        return NotifySettings::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return NotifySettings::default();
    };
    match serde_json::from_str::<NotifySettingsStoreFile>(&text) {
        Ok(store) => resolve_notify(&store),
        Err(error) => {
            tracing::warn!(error = %error, path = %path.display(), "notify settings unreadable: notices stay off");
            NotifySettings::default()
        }
    }
}

pub fn save_notify(store: &NotifySettingsStoreFile) -> std::io::Result<()> {
    let Some(path) = blazer_common::llm::writable_notify_settings_path() else {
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

/// GET /api/settings/notify — the four switches and the threshold, as the TUI
/// and the Coder read them.
pub async fn settings_get_handler(State(state): State<Arc<crate::AppState>>) -> impl IntoResponse {
    let settings = *state.notify.read().await;
    Json(json!({
        "enabled": settings.enabled,
        "coder": settings.coder,
        "long_tasks": settings.long_tasks,
        "permissions": settings.permissions,
        "long_task_seconds": settings.long_task_seconds,
    }))
}

/// A partial update: only the fields in the body change, so a tab that only
/// knows about the master switch cannot flip the three boxes underneath.
#[derive(Debug, Default, Deserialize)]
pub struct NotifySettingsUpdateRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub coder: Option<bool>,
    #[serde(default)]
    pub long_tasks: Option<bool>,
    #[serde(default)]
    pub permissions: Option<bool>,
    #[serde(default)]
    pub long_task_seconds: Option<u32>,
}

/// POST /api/settings/notify — persist and flip the live value. The answer
/// carries what the server actually holds, plus the write error when there is
/// one: the UI echoes the server's truth instead of what it asked for.
pub async fn settings_update_handler(
    State(state): State<Arc<crate::AppState>>,
    Json(body): Json<NotifySettingsUpdateRequest>,
) -> impl IntoResponse {
    let current = *state.notify.read().await;
    let mut store = NotifySettingsStoreFile {
        enabled: Some(body.enabled.unwrap_or(current.enabled)),
        coder: Some(body.coder.unwrap_or(current.coder)),
        long_tasks: Some(body.long_tasks.unwrap_or(current.long_tasks)),
        permissions: Some(body.permissions.unwrap_or(current.permissions)),
        long_task_seconds: body.long_task_seconds.or(Some(current.long_task_seconds)),
    };
    if store.long_task_seconds == Some(0) {
        // A threshold of zero means «every turn is long», which is the «coñazo»
        // the decision is there to avoid. Zero is a typo, not a preference.
        store.long_task_seconds = Some(DEFAULT_LONG_TASK_SECONDS);
    }
    let next = resolve_notify(&store);
    let error = save_notify(&store).err().map(|error| error.to_string());
    // In memory either way: the person asked for it now, and a failed write
    // must not make this a silent no-op.
    *state.notify.write().await = next;
    match error {
        Some(error) => {
            tracing::warn!(error = %error, "notify settings store write failed");
            Json(json!({
                "enabled": next.enabled,
                "coder": next.coder,
                "long_tasks": next.long_tasks,
                "permissions": next.permissions,
                "long_task_seconds": next.long_task_seconds,
                "error": error,
            }))
        }
        None => Json(json!({
            "enabled": next.enabled,
            "coder": next.coder,
            "long_tasks": next.long_tasks,
            "permissions": next.permissions,
            "long_task_seconds": next.long_task_seconds,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decision 6.4: off from the factory, and the three boxes under it on for
    /// when the master is turned on. Nothing here is a suggestion of the UI's:
    /// this is what every surface resolves when nobody has said a word.
    #[test]
    fn the_switch_is_off_until_somebody_turns_it_on() {
        let settings = resolve_notify(&NotifySettingsStoreFile::default());
        assert!(!settings.enabled);
        assert!(settings.coder, "the Coder box is on for when it is on");
        assert!(settings.long_tasks);
        assert!(settings.permissions);
        assert_eq!(settings.long_task_seconds, 60);
    }

    /// A file written by an older build — some keys, not all — keeps what it
    /// says and takes the factory's answer for the rest.
    #[test]
    fn a_half_written_store_takes_the_factory_answer_for_the_rest() {
        let store: NotifySettingsStoreFile = serde_json::from_str(r#"{"enabled": true}"#).unwrap();
        let settings = resolve_notify(&store);
        assert!(settings.enabled);
        assert!(settings.coder && settings.long_tasks && settings.permissions);
        assert_eq!(settings.long_task_seconds, 60);

        let raised: NotifySettingsStoreFile =
            serde_json::from_str(r#"{"enabled": true, "long_task_seconds": 120}"#).unwrap();
        assert_eq!(resolve_notify(&raised).long_task_seconds, 120);
    }

    /// A threshold of zero would announce every turn, which is exactly what the
    /// decision refuses; it falls back to the factory's minute.
    #[test]
    fn a_threshold_of_zero_is_not_a_preference() {
        let store = NotifySettingsStoreFile {
            long_task_seconds: Some(0),
            ..Default::default()
        };
        assert_eq!(resolve_notify(&store).long_task_seconds, 60);
    }

    /// The store round-trips, and a broken one leaves the notices OFF instead of
    /// turning them on behind the person's back.
    #[test]
    fn the_store_round_trips_and_a_broken_one_means_off() {
        let store = NotifySettingsStoreFile {
            enabled: Some(true),
            coder: Some(false),
            long_tasks: Some(true),
            permissions: Some(false),
            long_task_seconds: Some(90),
        };
        let text = serde_json::to_string_pretty(&store).unwrap();
        let read: NotifySettingsStoreFile = serde_json::from_str(&text).unwrap();
        assert_eq!(read, store);
        assert_eq!(
            serde_json::from_str::<NotifySettingsStoreFile>("not json")
                .unwrap_or_default()
                .enabled,
            None,
            "a broken store says nothing, and nothing is off"
        );
        assert!(!resolve_notify(&NotifySettingsStoreFile::default()).enabled);
    }

    /// A body with one field flips one switch: the tab that only knows about the
    /// master cannot drop the three boxes underneath it.
    #[test]
    fn a_partial_update_keeps_the_other_switches() {
        let current = NotifySettings {
            enabled: false,
            coder: true,
            long_tasks: false,
            permissions: true,
            long_task_seconds: 60,
        };
        let body = NotifySettingsUpdateRequest {
            enabled: Some(true),
            ..Default::default()
        };
        let store = NotifySettingsStoreFile {
            enabled: Some(body.enabled.unwrap_or(current.enabled)),
            coder: Some(body.coder.unwrap_or(current.coder)),
            long_tasks: Some(body.long_tasks.unwrap_or(current.long_tasks)),
            permissions: Some(body.permissions.unwrap_or(current.permissions)),
            long_task_seconds: body.long_task_seconds.or(Some(current.long_task_seconds)),
        };
        let next = resolve_notify(&store);
        assert!(next.enabled);
        assert!(next.coder);
        assert!(!next.long_tasks, "the box that was off stays off");
        assert!(next.permissions);
    }
}
