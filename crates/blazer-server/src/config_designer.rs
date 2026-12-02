//! The configuration designer on the server: its session, its draft, its
//! secret, and the one route that writes.
//!
//! `blazer_core::agent::config_designer` does the work — the probe, the three
//! draft tools, the validation against copies of the real files. What can only
//! be answered here is where those files are, what the person typed in the
//! panel's secret field, and the moment they press «Guardar».
//!
//! Two rules, and both are tests:
//!
//! * **A key pasted into the chat never reaches the model.** The turn's text is
//!   filtered by `tools::secrets::redact_key_shapes` before it is composed, and
//!   the hole says where the key belongs.
//! * **A key typed in the field goes to the probe and, on save, to the store
//!   Blazer already uses for provider keys** — never to the model, never into
//!   `providers.json`, and never echoed back in a response.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use axum::extract::{Path as AxumPath, State};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

/// What stands where a key was, in the words the person reads and the model
/// reads. Spanish because it is what the person sees first; the prompt tells
/// the designer what it means (lote 40, design §2).
pub const KEY_NOTICE: &str = "[clave quitada: ponla en el campo de la clave]";

/// The keys the person typed in the panel's secret field, one per session.
///
/// In memory on purpose: the key is for this conversation. `apply` copies it to
/// the credential store — the same one every other provider key lives in — so a
/// conversation that is abandoned leaves nothing behind.
fn keys() -> &'static Mutex<HashMap<String, String>> {
    static KEYS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    KEYS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn set_key(session_id: &str, key: &str) {
    let key = key.trim();
    let mut map = keys().lock().unwrap_or_else(|error| error.into_inner());
    if key.is_empty() {
        map.remove(session_id);
    } else {
        map.insert(session_id.to_string(), key.to_string());
    }
}

pub fn key(session_id: &str) -> Option<String> {
    keys()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(session_id)
        .cloned()
}

pub fn forget_key(session_id: &str) {
    keys()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(session_id);
}

/// Whether a session has a key in the field. Never the key itself: this is what
/// a response may say.
pub fn key_present(session_id: &str) -> bool {
    key(session_id).is_some()
}

/// The text a configuration-designer turn sends to the model: the person's
/// words, with anything key-shaped taken out and the notice where it was.
///
/// The notice is added once per key removed, so a message with two keys says so
/// twice. Text with no key comes back untouched, byte for byte.
pub fn message_for_the_model(content: &str) -> String {
    let (clean, holes) = blazer_core::tools::secrets::redact_key_shapes(content, KEY_NOTICE);
    if holes == 0 {
        return content.to_string();
    }
    clean
}

/// Where `providers.json` is for this server: the file the settings screen and
/// `add_provider` already write.
pub fn providers_path() -> Option<PathBuf> {
    blazer_common::llm::writable_providers_path()
}

/// Where `generation-models.json` is: the same file the generation settings
/// screen writes and the generation tools read.
pub fn generation_path() -> Option<PathBuf> {
    blazer_common::generation::GenerationCatalog::home_path()
}

/// The desk of one session, with the two real files and the key from the panel.
pub fn desk(state: &crate::AppState, session_id: &str) -> Option<blazer_core::agent::config_designer::Desk> {
    let providers = providers_path()?;
    let generation = generation_path()?;
    let sessions_dir =
        crate::sessions_dir_for_surface(&state.config, Some(crate::ClientSurface::Web));
    Some(
        blazer_core::agent::config_designer::Desk::new(
            sessions_dir,
            session_id.to_string(),
            providers,
            generation,
        )
        .with_key(key(session_id)),
    )
}

/// `POST /api/config-designer-sessions` — «Añadir con ayuda».
///
/// The panel needs an id before it can say anything, and the draft behind it is
/// what a reload reads back. Nothing is created on disk until the designer
/// writes its first proposal.
pub async fn open_handler(State(_state): State<std::sync::Arc<crate::AppState>>) -> Response {
    let session_id = uuid::Uuid::new_v4().to_string();
    axum::Json(json!({
        "session_id": session_id,
        "key_present": false,
        "draft": blazer_core::agent::config_draft::Draft::default().to_json(),
    }))
    .into_response()
}

/// `GET /api/config-designer-sessions/{session_id}/draft` — what the panel shows
/// beside the chat: the entry, its problems and the diff.
pub async fn draft_get_handler(
    State(state): State<std::sync::Arc<crate::AppState>>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    if !blazer_core::is_safe_session_id(&session_id) {
        return bad_session();
    }
    let Some(desk) = desk(&state, &session_id) else {
        return no_config_folder();
    };
    axum::Json(draft_envelope(&desk, &session_id)).into_response()
}

/// What the panel reads back: the draft, and the entry the file has right now
/// for the same target, which is the left column of the diff.
fn draft_envelope(desk: &blazer_core::agent::config_designer::Desk, session_id: &str) -> Value {
    let draft = desk.current();
    let before = draft
        .target
        .as_deref()
        .and_then(|target| desk.stored_entry(draft.kind, target));
    json!({
        "session_id": session_id,
        "draft": draft.to_json(),
        "before": before,
        "key_present": key_present(session_id),
    })
}

/// `PUT /api/config-designer-sessions/{session_id}/key` — the secret field.
///
/// The key is kept for the session and never echoed back: the answer says it is
/// there, not what it is. `apply` is what puts it where Blazer keeps provider
/// keys.
pub async fn key_put_handler(
    AxumPath(session_id): AxumPath<String>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Response {
    if !blazer_core::is_safe_session_id(&session_id) {
        return bad_session();
    }
    let typed = body
        .get("key")
        .or_else(|| body.get("api_key"))
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    if typed.trim().is_empty() {
        forget_key(&session_id);
        return axum::Json(json!({ "key_present": false })).into_response();
    }
    set_key(&session_id, typed);
    axum::Json(json!({ "key_present": true })).into_response()
}

/// `DELETE /api/config-designer-sessions/{session_id}/key` — forget it.
pub async fn key_delete_handler(AxumPath(session_id): AxumPath<String>) -> Response {
    forget_key(&session_id);
    axum::Json(json!({ "key_present": false })).into_response()
}

/// `POST /api/config-designer-sessions/{session_id}/apply` — «Guardar».
///
/// Re-validates the draft and writes it: `upsert_at` for a provider, the
/// importer (or `save_family`) for a generation model. A key from the field is
/// stored beside it, in the credential store the rest of Blazer reads.
pub async fn apply_handler(
    State(state): State<std::sync::Arc<crate::AppState>>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    if !blazer_core::is_safe_session_id(&session_id) {
        return bad_session();
    }
    let Some(desk) = desk(&state, &session_id) else {
        return no_config_folder();
    };
    match desk.apply().await {
        Ok(applied) => {
            let mut key_stored = false;
            if applied.kind == blazer_core::agent::config_draft::Kind::Provider {
                if let Some(key) = key(&session_id) {
                    // The same store `add_provider` writes to: a provider key
                    // pasted here and one pasted in the providers screen are
                    // the same credential, in the same place.
                    match state.backend.set_provider_api_key(&applied.target, &key) {
                        Ok(()) => key_stored = true,
                        Err(error) => {
                            tracing::warn!(%error, "the config designer's key could not be stored");
                        }
                    }
                }
            }
            axum::Json(json!({
                "applied": true,
                "kind": applied.kind.as_str(),
                "target": applied.target,
                "file": applied.file,
                "key_stored": key_stored,
                "key_present": key_present(&session_id),
            }))
            .into_response()
        }
        Err(problems) => (
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(json!({ "applied": false, "problems": problems })),
        )
            .into_response(),
    }
}

fn bad_session() -> Response {
    (
        axum::http::StatusCode::BAD_REQUEST,
        axum::Json(json!({ "error": "bad session id" })),
    )
        .into_response()
}

fn no_config_folder() -> Response {
    (
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(json!({
            "error": "this server has no configuration folder to write"
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lote 40, the promise in the design's §2: a key pasted into the chat is
    /// not sent to the model. The person's words survive; the key becomes a
    /// notice that says where it belongs.
    #[test]
    fn a_key_pasted_in_the_chat_is_replaced_before_the_model_reads_it() {
        let pasted = "añádeme Mistral, mi clave es sk-proj-Ab3dEf9hIj2kLm4n9q";
        let sent = message_for_the_model(pasted);
        assert!(
            !sent.contains("sk-proj-Ab3dEf9hIj2kLm4n9q"),
            "the key must not travel: {sent}"
        );
        assert_eq!(
            sent, "añádeme Mistral, mi clave es [clave quitada: ponla en el campo de la clave]",
            "{sent}"
        );
    }

    /// A message with no key is sent exactly as it was typed: not a byte of
    /// somebody's sentence is rewritten.
    #[test]
    fn a_message_without_a_key_is_sent_untouched() {
        let typed = "Mi LM Studio está en 192.168.1.20:1234 y quiero qwen3-32b";
        assert_eq!(message_for_the_model(typed), typed);
    }

    /// A fal key, the other shape this screen sees: the generation chat is
    /// where somebody pastes one.
    #[test]
    fn a_fal_key_is_taken_out_too() {
        let sent = message_for_the_model("importa fal-ai/mai-image-2.7 con fal-0123456789abcdef0123");
        assert!(!sent.contains("fal-0123456789abcdef0123"), "{sent}");
        assert!(sent.contains("fal-ai/mai-image-2.7"), "{sent}");
        assert!(sent.contains(KEY_NOTICE), "{sent}");
    }

    /// The secret field is per session, cleared on demand, and never readable
    /// from an answer: `key_present` is the only thing a route may say.
    #[test]
    fn the_secret_field_belongs_to_one_session_and_is_never_echoed() {
        let session = format!("config-key-test-{}", std::process::id());
        assert!(!key_present(&session));
        set_key(&session, "  sk-live-1234567890abcdef  ");
        assert!(key_present(&session));
        assert_eq!(key(&session).as_deref(), Some("sk-live-1234567890abcdef"));
        forget_key(&session);
        assert!(!key_present(&session));
        // Another session's key is not this one's.
        set_key("other-session", "sk-live-0987654321fedcba");
        assert!(!key_present(&session));
        forget_key("other-session");
    }

    /// The whole point of the filter, through the provider Blazer really uses:
    /// the body that leaves for the model does not carry the key, and it does
    /// carry the notice. A fake OpenAI-compatible upstream captures the POST.
    #[tokio::test]
    async fn what_reaches_the_provider_does_not_carry_the_key() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const SSE: &str = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream = tokio::spawn(async move {
            let mut captured = String::new();
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 8192];
                let head_end = loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) => break buf.len(),
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                        }
                        Err(_) => break buf.len(),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse().ok())
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + length {
                    match socket.read(&mut chunk).await {
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(_) => break,
                    }
                }
                if !head.starts_with("POST") {
                    let response = "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                    continue;
                }
                captured =
                    String::from_utf8_lossy(&buf[head_end..(head_end + length).min(buf.len())])
                        .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{SSE}"
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
                break;
            }
            captured
        });

        const KEY: &str = "sk-proj-Ab3dEf9hIj2kLm4n9q";
        let typed = format!("añádeme Mistral, mi clave es {KEY}");
        let sent = message_for_the_model(&typed);

        let provider = blazer_common::llm::create_provider(blazer_common::llm::ProviderConfig {
            base_url: format!("http://{addr}"),
            model_name: Some("test-model".into()),
            ..Default::default()
        });
        let input = blazer_common::llm::ChatInput {
            system: blazer_core::agent::config_designer::system_prompt(),
            messages: vec![blazer_common::llm::ChatMessage::text("user", &sent)],
            ..Default::default()
        };
        let mut rx = provider.stream_completion(input, tokio_util::sync::CancellationToken::new());
        while rx.recv().await.is_some() {}

        let body = upstream.await.expect("the upstream task");
        assert!(!body.is_empty(), "the provider was never called");
        assert!(
            !body.contains(KEY),
            "the key reached the model provider: {body}"
        );
        assert!(
            body.contains("[clave quitada: ponla en el campo de la clave]"),
            "the model has to see where the key belongs: {body}"
        );
        assert!(
            body.contains("añádeme Mistral"),
            "the person's words still get there: {body}"
        );
    }

    /// A save writes only what validates, and writes it with `upsert_at`: the
    /// entry lands in `providers.json` the reader can load, one provider richer.
    #[tokio::test]
    async fn saving_a_provider_writes_the_entry_and_a_second_save_keeps_it() {
        let dir = std::env::temp_dir().join(format!(
            "blazer-config-apply-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let providers = dir.join("providers.json");
        std::fs::write(
            &providers,
            serde_json::json!({
                "providers": [{
                    "id": "local",
                    "baseUrl": "http://localhost:1234/v1",
                    "provider": "openai_compat",
                    "source": "local",
                    "models": ["ornith-1.5-35b"]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let desk = blazer_core::agent::config_designer::Desk::new(
            &dir,
            "config-apply",
            &providers,
            dir.join("generation-models.json"),
        );
        desk.propose_provider_answer(&json!({
            "id": "mistral",
            "label": "Mistral",
            "base_url": "https://api.mistral.ai/v1",
            "format": "openai",
            "models": ["mistral-large-latest"],
            "api_key_env": "MISTRAL_API_KEY",
        }));
        let applied = desk.apply().await.expect("a valid draft is written");
        assert_eq!(applied.target, "mistral");
        assert_eq!(applied.file, providers.display().to_string());

        let store = blazer_common::providers_store::load_strict_at(&providers)
            .expect("the file still loads");
        let ids: Vec<&str> = store.providers.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["local", "mistral"], "the old one survived");

        // A second save is the same entry, not a duplicate.
        desk.apply().await.expect("saving twice is a second upsert");
        let store = blazer_common::providers_store::load_strict_at(&providers).unwrap();
        assert_eq!(store.providers.len(), 2, "{ids:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An invalid draft is never written: `apply` answers the problems and the
    /// file is exactly as it was.
    #[tokio::test]
    async fn an_invalid_draft_is_not_written() {
        let dir = std::env::temp_dir().join(format!(
            "blazer-config-apply-bad-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let providers = dir.join("providers.json");
        std::fs::write(&providers, r#"{"providers":[]}"#).unwrap();
        let desk = blazer_core::agent::config_designer::Desk::new(
            &dir,
            "config-bad",
            &providers,
            dir.join("generation-models.json"),
        );
        assert!(
            desk.apply().await.is_err(),
            "no draft means nothing to save"
        );
        assert_eq!(
            std::fs::read_to_string(&providers).unwrap(),
            r#"{"providers":[]}"#
        );

        desk.propose_provider_answer(&json!({
            "id": "mistral",
            "base_url": "not a url",
        }));
        let problems = desk.apply().await.expect_err("an invalid draft is refused");
        assert!(!problems.is_empty());
        assert_eq!(
            std::fs::read_to_string(&providers).unwrap(),
            r#"{"providers":[]}"#,
            "the file is untouched"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The panel's diff has two sides, and the left one comes from this route:
    /// the entry the file has for the same target. A new entry answers `null`,
    /// which is how the panel says «esto es nuevo».
    #[test]
    fn the_draft_answer_carries_the_entry_the_file_has_now() {
        let dir = std::env::temp_dir().join(format!(
            "blazer-config-envelope-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let providers = dir.join("providers.json");
        std::fs::write(
            &providers,
            serde_json::json!({
                "providers": [{
                    "id": "local",
                    "baseUrl": "http://localhost:1234/v1",
                    "provider": "openai_compat",
                    "source": "local",
                    "models": ["ornith-1.5-35b"]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let desk = blazer_core::agent::config_designer::Desk::new(
            &dir,
            "config-envelope",
            &providers,
            dir.join("generation-models.json"),
        );

        // Nothing proposed yet: there is no left column to paint.
        let empty = draft_envelope(&desk, "config-envelope");
        assert!(empty["before"].is_null(), "{empty}");

        // A change to an entry that exists: the stored one comes back whole.
        desk.propose_provider_answer(&json!({
            "id": "local",
            "base_url": "http://localhost:1234/v1",
            "format": "openai",
            "models": ["ornith-1.5-35b", "qwen3-32b"],
        }));
        let changed = draft_envelope(&desk, "config-envelope");
        assert_eq!(changed["draft"]["target"], "local", "{changed}");
        assert_eq!(
            changed["before"]["baseUrl"], "http://localhost:1234/v1",
            "the stored entry is the left column: {changed}"
        );
        assert_eq!(changed["before"]["provider"], "openai_compat", "{changed}");
        assert!(
            changed["draft"]["entry"]["models"]
                .as_array()
                .expect("the proposed models")
                .iter()
                .any(|model| model == "qwen3-32b"),
            "the right column is the draft: {changed}"
        );

        // A brand-new provider: nothing to compare against.
        desk.propose_provider_answer(&json!({
            "id": "mistral",
            "label": "Mistral",
            "base_url": "https://api.mistral.ai/v1",
            "format": "openai",
            "models": ["mistral-large-latest"],
        }));
        let fresh = draft_envelope(&desk, "config-envelope");
        assert_eq!(fresh["draft"]["target"], "mistral", "{fresh}");
        assert!(fresh["before"].is_null(), "a new entry has no «before»: {fresh}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The two files this screen may write are the ones Blazer already reads,
    /// and in a test build they are under the barrier's own home — never the
    /// person's `~/.blazer`.
    #[test]
    fn the_files_are_the_ones_blazer_reads_and_a_test_build_has_its_own() {
        assert!(blazer_common::machine_guard::active());
        let providers = providers_path().expect("a writable providers.json");
        let generation = generation_path().expect("a generation-models.json");
        // Not "under the barrier's folder": another test in this binary may
        // point `BLAZER_PROVIDERS_FILE` at a file of its own, and that is fine.
        // What must never happen is a test writing the person's real `~/.blazer`.
        let real_home = dirs::home_dir().map(|home| home.join(".blazer"));
        if let Some(real_home) = real_home {
            assert!(
                !providers.starts_with(&real_home),
                "{} is the person's real providers file",
                providers.display()
            );
            assert!(
                !generation.starts_with(&real_home),
                "{} is the person's real generation catalogue",
                generation.display()
            );
        }
    }
}
