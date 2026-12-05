//! Talking to the server's library from the TUI.
//!
//! In server mode the `@` menu also lists what the server keeps — the uploads
//! and artifacts of the person and of the project — so the two surfaces offer
//! the same things (the maintainer, 03-12). What arrives over the wire is only ever a
//! *reference*: the bytes are fetched when a row is picked and written into this
//! session's own assets, because the turn runs here and the model reads files on
//! this machine (see `main/AGENTS.md`: the TUI executes its own tools).
//!
//! Everything that can be decided without a socket — the JSON shape, the
//! download URL, the file name — is pure and tested.

use std::path::{Path, PathBuf};

use crate::tui::mentions::{MentionHit, MentionOrigin, RemoteItem};

/// GET /api/library, as the hits the menu shows.
///
/// The label carries the session's pretty name, because «informe.md» alone does
/// not say which conversation it came from — and that is the whole point of
/// grouping a library by session. `untitled` is the word the interface uses for
/// a chat with no title yet.
pub(crate) fn hits_from_library(payload: &str, untitled: &str) -> Result<Vec<MentionHit>, String> {
    let root: serde_json::Value =
        serde_json::from_str(payload).map_err(|error| format!("library: {error}"))?;
    let chats = root
        .get("chats")
        .and_then(|value| value.as_array())
        .ok_or_else(|| "library: no chats".to_string())?;
    let mut hits = Vec::new();
    for chat in chats {
        let session_id = chat
            .get("sessionId")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        if session_id.is_empty() {
            continue;
        }
        let title = chat
            .get("title")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or(untitled);
        let Some(items) = chat.get("items").and_then(|value| value.as_array()) else {
            continue;
        };
        for item in items {
            let Some(item_id) = item.get("id").and_then(|value| value.as_str()) else {
                continue;
            };
            let name = item
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or(item_id)
                .to_string();
            let kind = item
                .get("kind")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_lowercase();
            let mime_type = item
                .get("mimeType")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string();
            let origin = item
                .get("origin")
                .and_then(|value| value.as_str())
                .unwrap_or("user")
                .to_string();
            hits.push(MentionHit {
                label: format!("{name} · {title}"),
                path: None,
                origin: MentionOrigin::Server,
                image: kind == "image" || mime_type.starts_with("image/"),
                remote: Some(RemoteItem {
                    session_id: session_id.clone(),
                    item_id: item_id.to_string(),
                    origin,
                    name,
                }),
            });
        }
    }
    Ok(hits)
}

/// The URL that downloads one library item: the route follows its origin, which
/// is what tells an upload (`/api/files`) from a published artifact
/// (`/api/artifacts`).
pub(crate) fn download_url(base: &str, remote: &RemoteItem) -> String {
    let route = if remote.origin == "model" {
        "artifacts"
    } else {
        "files"
    };
    format!(
        "{}/api/{route}/download/{}/{}",
        base.trim_end_matches('/'),
        remote.session_id,
        remote.item_id
    )
}

/// A file name that cannot climb out of the folder it is written into.
pub(crate) fn safe_name(name: &str) -> String {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim()
        .trim_start_matches('.');
    if name.is_empty() {
        "adjunto".to_string()
    } else {
        name.to_string()
    }
}

/// The URL that asks the server for one library: the project the conversation
/// is in (`Some("")` when it is in none).
///
/// `@` offers what is in front of the person — the project they are working in
/// and its bindings — and the server does the narrowing, so the names of other
/// projects never reach this machine (the maintainer, 04-12: «solo el proyecto actual»,
/// which is what every other harness does). A slug is already a single path
/// segment (`folder_link::is_linkable_slug`), so it needs no escaping.
pub(crate) fn library_url(base: &str, project: &str) -> String {
    format!(
        "{}/api/library?project={}",
        base.trim_end_matches('/'),
        project
    )
}

/// Ask the server for its library, narrowed to the project this conversation
/// is in.
pub(crate) async fn fetch_library(
    base: &str,
    token: Option<&str>,
    lang: &str,
    project: &str,
) -> Result<Vec<MentionHit>, String> {
    let url = library_url(base, project);
    let client = reqwest::Client::new();
    let mut request = client.get(url);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let payload = response.text().await.map_err(|error| error.to_string())?;
    let untitled = if lang == "en" { "Untitled" } else { "Sin título" };
    hits_from_library(&payload, untitled)
}

/// Fetch one item into `destination` and answer with where it landed.
pub(crate) async fn download(
    base: &str,
    token: Option<&str>,
    remote: &RemoteItem,
    destination: &Path,
) -> Result<PathBuf, String> {
    let client = reqwest::Client::new();
    let mut request = client.get(download_url(base, remote));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(destination, &bytes).map_err(|error| error.to_string())?;
    Ok(destination.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAYLOAD: &str = r#"{
        "chats": [
            {
                "sessionId": "chat-a",
                "title": "Presupuesto cocina",
                "project": "cocina",
                "items": [
                    { "id": "art-1", "name": "informe.md", "kind": "markdown",
                      "mimeType": "text/markdown", "origin": "model", "sizeBytes": 10,
                      "createdAt": "2026-12-01T10:00:00Z" },
                    { "id": "up-1", "name": "foto.png", "kind": "image",
                      "mimeType": "image/png", "origin": "user", "sizeBytes": 20,
                      "createdAt": "2026-12-01T09:00:00Z" }
                ]
            },
            {
                "sessionId": "chat-b",
                "title": "   ",
                "items": [
                    { "id": "art-2", "name": "plan.csv", "kind": "spreadsheet",
                      "mimeType": "text/csv", "origin": "model", "sizeBytes": 5,
                      "createdAt": "2026-12-01T11:00:00Z" }
                ]
            }
        ]
    }"#;

    /// The menu has to say which conversation a file came from: two chats can
    /// both hold a `informe.md`, and picking the wrong one is the thing the
    /// library grouping exists to prevent.
    #[test]
    fn a_library_item_carries_its_session_name() {
        let hits = hits_from_library(PAYLOAD, "Sin título").unwrap();
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].label, "informe.md · Presupuesto cocina");
        assert_eq!(hits[1].label, "foto.png · Presupuesto cocina");
        assert_eq!(hits[2].label, "plan.csv · Sin título");
        assert!(hits.iter().all(|hit| hit.origin == MentionOrigin::Server));
        assert!(hits.iter().all(|hit| hit.path.is_none()));
    }

    #[test]
    fn a_picture_stays_a_picture_and_remembers_where_it_lives() {
        let hits = hits_from_library(PAYLOAD, "Sin título").unwrap();
        let image = hits.iter().find(|hit| hit.label.starts_with("foto")).unwrap();
        assert!(image.image);
        let remote = image.remote.clone().expect("a server item");
        assert_eq!(remote.item_id, "up-1");
        assert_eq!(remote.origin, "user");
        assert_eq!(remote.session_id, "chat-a");
        assert!(!hits[0].image, "a markdown is text");
    }

    #[test]
    fn the_download_route_follows_the_origin() {
        let mut remote = RemoteItem {
            session_id: "s".into(),
            item_id: "i".into(),
            origin: "user".into(),
            name: "a.pdf".into(),
        };
        assert_eq!(
            download_url("http://localhost:8080/", &remote),
            "http://localhost:8080/api/files/download/s/i"
        );
        remote.origin = "model".into();
        assert_eq!(
            download_url("http://localhost:8080", &remote),
            "http://localhost:8080/api/artifacts/download/s/i"
        );
    }

    #[test]
    fn a_name_from_the_server_cannot_climb_out_of_the_folder() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("..\\..\\windows\\x.dll"), "x.dll");
        assert_eq!(safe_name("foto con espacios.png"), "foto con espacios.png");
        assert_eq!(safe_name("   "), "adjunto");
        assert_eq!(safe_name(".oculto"), "oculto");
    }

    /// Lote 87, tarea 2 — the ask names the project, so the server answers with
    /// that project's library and no other. `""` is a conversation with none.
    #[test]
    fn the_ask_names_the_project_the_conversation_is_in() {
        assert_eq!(
            library_url("http://localhost:8080/", "cocina"),
            "http://localhost:8080/api/library?project=cocina"
        );
        assert_eq!(
            library_url("http://localhost:8080", ""),
            "http://localhost:8080/api/library?project="
        );
    }

    #[test]
    fn a_broken_payload_is_an_error_and_a_missing_list_too() {
        assert!(hits_from_library("not json", "Sin título").is_err());
        assert!(hits_from_library("{}", "Sin título").is_err());
        assert_eq!(hits_from_library(r#"{"chats":[]}"#, "Sin título").unwrap().len(), 0);
    }
}
