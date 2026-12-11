//! What each connector Blazer ships with found where it runs, and what it is
//! missing.
//!
//! Decisions of 11-12, questions 26.1 and 26.4: the card of a built-in
//! connector says where it runs — this process, so the person's own machine in
//! direct mode and the server when the TUI is linked to one — and what it needs
//! there, including which key it found. Nothing here changes where anything is
//! looked for: every probe calls the same resolver the connector itself uses, so
//! the card cannot describe a search that is not the one being made.

use blazer_common::connectors::ConnectorFound;

/// What connector `id` found: the key, the file or the helper binaries, in the
/// places its own calls look. `None` for a name that is not one of Blazer's own.
pub fn found(id: &str) -> Option<ConnectorFound> {
    match id {
        "youtube" => Some(youtube()),
        "storage" => Some(storage()),
        "contacts" => Some(contacts()),
        "github" => Some(crate::github::presence()),
        "figma" => Some(crate::figma::presence()),
        "mail" => Some(crate::mail::presence()),
        _ => None,
    }
}

/// The two binaries `youtube_frames` shells out to, as their own resolver names
/// them. `yt-dlp` does the searching and the transcripts; frames also need
/// `ffmpeg`.
fn youtube() -> ConnectorFound {
    let yt_dlp = crate::youtube::resolve_yt_dlp_bin().is_some();
    let ffmpeg = crate::youtube::resolve_ffmpeg_bin().is_some();
    match (yt_dlp, ffmpeg) {
        (true, true) => ConnectorFound::Found("yt-dlp, ffmpeg".to_string()),
        (false, true) => ConnectorFound::Missing("yt-dlp".to_string()),
        (true, false) => ConnectorFound::Missing("ffmpeg".to_string()),
        (false, false) => ConnectorFound::Missing("yt-dlp, ffmpeg".to_string()),
    }
}

/// What a storage call would read: the remotes of `storage.json`, or the one an
/// environment variable registers.
fn storage() -> ConnectorFound {
    if !crate::storage::has_configured_storage_remotes() {
        return ConnectorFound::Missing(
            "storage.json, BLAZER_NAS_DIR, BLAZER_WEBDAV_URL, BLAZER_RCLONE_REMOTE".to_string(),
        );
    }
    let config_path = std::env::var("BLAZER_STORAGE_CONFIG")
        .ok()
        .map(|path| path.trim().to_string())
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| blazer_common::machine_guard::blazer_dir().join("storage.json"));
    if config_path.is_file() {
        return ConnectorFound::Found(config_path.display().to_string());
    }
    for variable in [
        "BLAZER_NAS_DIR",
        "BLAZER_STORAGE_DIR",
        "BLAZER_WEBDAV_URL",
        "BLAZER_RCLONE_REMOTE",
    ] {
        if std::env::var(variable).is_ok_and(|value| !value.trim().is_empty()) {
            return ConnectorFound::Found(variable.to_string());
        }
    }
    ConnectorFound::Found("storage.json".to_string())
}

/// The address book `contacts_read` opens. One that is not there yet is an
/// empty book rather than a broken connector, and that is what the card says.
fn contacts() -> ConnectorFound {
    let Ok(path) = crate::contacts::ContactsStore::default_path() else {
        return ConnectorFound::Missing("BLAZER_CONTACTS_PATH".to_string());
    };
    if path.is_file() {
        ConnectorFound::Found(path.display().to_string())
    } else {
        ConnectorFound::Missing(path.display().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A name that is not one of Blazer's own has nothing to report: the list is
    // the registry's, and this module does not guess.
    #[test]
    fn a_connector_nobody_ships_with_is_not_asked() {
        assert!(found("kicad").is_none());
        assert!(found("figma").is_some());
    }
}
