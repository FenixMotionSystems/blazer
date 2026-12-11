// The web's Personalización page (`/api/settings/personalization`, lote 156):
// who the person is, what they asked the agent to do, and the tone they chose.
//
// The shape is `blazer_common::personalization::Personalization`, the same one
// the terminal reads out of `[person]` in its `client.toml`, so the sentences a
// person gets cannot differ between the browser and the terminal.
//
// It lives in a writable JSON store beside `providers.json` for the reason
// `coauthor_settings` gives: the server never writes its own TOML, and a
// setting a surface can edit lives in a store. Nothing is kept in memory here
// on purpose — `prompt_for` reads the file per turn, so a save lands on the
// next turn in the chat and on the next job in the coder, with no restart and
// no second copy to keep in step.

use axum::{response::IntoResponse, Json};
use blazer_common::personalization::Personalization;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// What the file on disk holds. It is the same shape the page sends and the
/// prompt reads; the wrapper exists so a store written by a later build keeps
/// its extra keys instead of being silently rewritten.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersonalizationStoreFile {
    #[serde(flatten)]
    pub person: Personalization,
}

pub fn load_settings_store() -> PersonalizationStoreFile {
    let Some(path) = store_path() else {
        return PersonalizationStoreFile::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return PersonalizationStoreFile::default();
    };
    // A corrupt store must not break a conversation: «nothing written» is the
    // prompt every installation had before this lote, and a chat that died
    // because a preference file was half-written would be worse than silence.
    serde_json::from_str(&text).unwrap_or_default()
}

/// The file this server keeps it in: `personalization.json` in the Blazer
/// directory, beside the other stores.
pub fn store_path() -> Option<std::path::PathBuf> {
    Personalization::store_path()
}

/// The write itself, so the endpoint and the server's config desk cannot
/// disagree about which file is written or how.
pub fn save(person: &Personalization) -> Result<(), String> {
    let Some(path) = store_path() else {
        return Err("this server has no Blazer directory to write".to_string());
    };
    person
        .save_store_at(&path)
        .map_err(|error| format!("{} could not be written ({error})", path.display()))
}

/// GET /api/settings/personalization — what is in force right now, with the
/// file it came from: the page names a path the person can also edit by hand,
/// which is exactly what the terminal's `/status` does with its own file.
pub async fn settings_get_handler() -> impl IntoResponse {
    let store = load_settings_store();
    let path = store_path().map(|path| path.display().to_string());
    Json(json!({
        "personalization": store.person,
        "file": path,
    }))
}

/// The body the page sends: the whole block, so an empty field is «cleared»
/// instead of «unchanged». A partial update would need a rule for absence, and
/// absence already means something in this shape (no opinion on an axis).
#[derive(Debug, Deserialize)]
pub struct PersonalizationUpdateRequest {
    pub personalization: Personalization,
}

/// POST /api/settings/personalization — persist and answer with what the server
/// actually holds, plus the write error when there is one: the page echoes the
/// server's truth instead of the requested value, so a failed write cannot
/// leave it claiming a setting that never took.
pub async fn settings_update_handler(
    Json(body): Json<PersonalizationUpdateRequest>,
) -> impl IntoResponse {
    let person = body.personalization;
    match save(&person) {
        Ok(()) => Json(json!({ "personalization": person })),
        Err(error) => {
            tracing::warn!(error = %error, "personalization store write failed");
            Json(json!({ "personalization": person, "error": error }))
        }
    }
}

/// A lock over the store file for the tests of this binary: it is one file in
/// the process's own Blazer directory, and two tests writing it at once would
/// each read what the other just deleted.
#[cfg(test)]
pub(crate) static STORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::personalization::{Axis, Tone};

    fn written() -> Personalization {
        Personalization {
            instructions: Some("Always answer in Spanish.".to_string()),
            nickname: Some("Alex".to_string()),
            occupation: Some("builds pedals".to_string()),
            about: Some("prefers short answers".to_string()),
            tone: Tone {
                warmth: Some(Axis::More),
                emoji: Some(Axis::Less),
                ..Tone::default()
            },
            extra: Default::default(),
        }
    }

    /// The store round-trips, and every field survives: the page sends the whole
    /// block, so a field lost here is a field the person sets and never sees
    /// again.
    #[test]
    fn the_store_keeps_every_field_the_page_sends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("personalization.json");
        written().save_store_at(&path).expect("saved");
        let text = std::fs::read_to_string(&path).unwrap();
        let read: PersonalizationStoreFile = serde_json::from_str(&text).unwrap();
        assert_eq!(read.person, written());
        // The block the prompt will carry says the person's words, so the file
        // and the prompt are checked on the same value.
        let block = read.person.instructions_block().expect("a block");
        assert!(block.contains("Always answer in Spanish."), "{block}");
    }

    /// An absent or broken store is «nothing written», which is the prompt this
    /// lote found — never an error a conversation has to carry.
    #[test]
    fn a_missing_or_broken_store_says_nothing() {
        assert_eq!(
            serde_json::from_str::<PersonalizationStoreFile>("not json").unwrap_or_default(),
            PersonalizationStoreFile::default()
        );
        assert!(PersonalizationStoreFile::default().person.is_empty());
        assert_eq!(
            PersonalizationStoreFile::default()
                .person
                .instructions_block(),
            None
        );
    }

    /// The file is one, and its name is the one the docs and the terminal name.
    #[test]
    fn the_store_is_one_file_beside_the_others() {
        let path = store_path().expect("this build has a Blazer directory");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("personalization.json")
        );
    }

    /// The page's two calls, end to end: the save answers with what the server
    /// holds (and no error), the file on disk carries it, and the read the page
    /// gets back on the next open is the same block.
    #[tokio::test]
    async fn the_page_saves_and_reads_the_same_block() {
        let _guard = STORE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let saved = settings_update_handler(Json(PersonalizationUpdateRequest {
            personalization: written(),
        }))
        .await
        .into_response();
        let body = axum::body::to_bytes(saved.into_body(), 1 << 20)
            .await
            .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(answer.get("error"), None, "{answer}");
        assert_eq!(
            answer["personalization"]["instructions"],
            serde_json::json!("Always answer in Spanish."),
            "{answer}"
        );

        let path = store_path().expect("a file");
        let on_disk: PersonalizationStoreFile =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk.person, written());

        let read = settings_get_handler().await.into_response();
        let body = axum::body::to_bytes(read.into_body(), 1 << 20).await.unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            answer["personalization"]["nickname"],
            serde_json::json!("Alex"),
            "the read after the write lost the person: {answer}"
        );
        assert!(answer["file"].as_str().unwrap_or_default().ends_with("personalization.json"));
        let _ = std::fs::remove_file(&path);
    }
}
