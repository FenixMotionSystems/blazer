//! The server's mouth: `POST /v1/audio/speech`, relayed with the server's keys.
//!
//! The twin of `/v1/chat/completions` (`relay.rs`). A voice client that speaks
//! through OpenRouter (`fish-audio/s3-pro`, say) needs the OpenRouter key, and
//! that key lives here, in the person's Blazer server: without this the client
//! needed a second copy of the same key on its own machine.
//!
//! The body is OpenAI's speech request and travels as it came, with two
//! changes: `model` names the pair (`openrouter/fish-audio/s3-pro:free`) the
//! way the chat relay does and goes upstream as the provider's own id, and
//! Blazer's `provider_id` is removed. The answer (audio bytes, or the
//! provider's error) comes back with its status and content type, streamed.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;

use crate::AppState;

/// Where the request goes and what it carries, from the caller's body and the
/// provider it resolved to.
pub(crate) fn upstream_request(
    base_url: &str,
    mut body: Value,
    upstream_model: &str,
) -> (String, Value) {
    let url = format!("{}/audio/speech", base_url.trim_end_matches('/'));
    if let Some(map) = body.as_object_mut() {
        map.insert("model".to_string(), Value::String(upstream_model.to_string()));
        map.remove("provider_id");
    }
    (url, body)
}

/// The client that carries a phrase to the provider.
///
/// The relay is the server's ear in front of a remote voice model, so its
/// requests are provider traffic: they name Blazer the same way the chat relay
/// does instead of arriving as an anonymous HTTP library.
fn upstream_client() -> reqwest::Client {
    blazer_common::llm::provider_client_builder()
        .build()
        .unwrap_or_default()
}

/// `(provider_id, model)` as the caller named them.
fn named_pair(body: &Value) -> (Option<String>, Option<String>) {
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    (text("provider_id"), text("model"))
}

pub async fn relay_audio_speech(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Response {
    let (provider_id, model) = named_pair(&body);
    if model.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            "falta `model`: el par proveedor/modelo, por ejemplo openrouter/fish-audio/s3-pro:free",
        )
            .into_response();
    }
    let handle = match state
        .backend
        .provider_handle_for_request(provider_id.as_deref(), model.as_deref())
        .await
    {
        Ok(handle) => handle,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    let upstream_model = handle
        .config
        .api_model_name(&handle.id)
        .or_else(|| handle.config.model_name.clone())
        .unwrap_or_default();
    let (url, body) = upstream_request(&handle.config.base_url, body, &upstream_model);

    let mut request = upstream_client().post(&url).json(&body);
    if let Some(key) = handle.config.resolved_api_key() {
        request = request.bearer_auth(key);
    }
    let upstream = match request.send().await {
        Ok(upstream) => upstream,
        Err(error) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!("no se pudo hablar con {}: {error}", handle.id),
            )
                .into_response()
        }
    };
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from_stream(upstream.bytes_stream()))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_pair_goes_upstream_as_the_providers_own_id() {
        let body = json!({
            "model": "openrouter/fish-audio/s3-pro:free",
            "provider_id": "openrouter",
            "input": "Hola, soy tu asistente.",
            "response_format": "mp3",
        });
        let (url, sent) =
            upstream_request("https://openrouter.ai/api/v1/", body, "fish-audio/s3-pro:free");
        assert_eq!(url, "https://openrouter.ai/api/v1/audio/speech");
        assert_eq!(sent["model"], "fish-audio/s3-pro:free");
        assert!(sent.get("provider_id").is_none(), "Blazer's field stays home");
        assert_eq!(sent["input"], "Hola, soy tu asistente.");
        assert_eq!(sent["response_format"], "mp3");
    }

    #[test]
    fn the_pair_is_read_from_the_body() {
        let (provider, model) = named_pair(&json!({"model": " openrouter/m ", "provider_id": ""}));
        assert_eq!(provider, None);
        assert_eq!(model.as_deref(), Some("openrouter/m"));
    }

    /// A phrase relayed to a provider is provider traffic: whoever serves it
    /// must be able to tell whose it is, the same way the chat relay says so.
    #[tokio::test]
    async fn the_speech_relay_names_blazer() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: std::sync::Arc<std::sync::Mutex<Option<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let recorder = std::sync::Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                let agent = asked.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("user-agent")
                        .then(|| value.trim().to_string())
                });
                *recorder.lock().unwrap() = agent;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-type: audio/mpeg\r\n\
                          connection: close\r\ncontent-length: 0\r\n\r\n",
                    )
                    .await;
                let _ = sock.shutdown().await;
            }
        });

        let sent = upstream_client()
            .post(format!("http://{addr}/audio/speech"))
            .json(&json!({"model": "fish-audio/s3-pro"}))
            .send()
            .await
            .expect("the fake answers");
        assert!(sent.status().is_success());
        assert_eq!(
            seen.lock().unwrap().as_deref(),
            Some(blazer_common::llm::LLM_USER_AGENT),
            "the relay must name Blazer"
        );
    }
}
