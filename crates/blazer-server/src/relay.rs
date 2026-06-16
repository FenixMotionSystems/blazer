use std::convert::Infallible;
use std::sync::Arc;

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use blazer_common::llm::{ChatInput, ChatMessage, ImageAttachment, StreamEvent};
use blazer_common::provider_error::{classify, is_retryable};
use blazer_common::retry::{backoff_delay, RetryConfig};
use futures::stream;
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::AppState;

#[derive(Debug, Deserialize)]
pub(crate) struct OpenAiChatRequest {
    #[serde(default)]
    messages: Vec<OpenAiChatMessage>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChatMessage {
    role: String,
    content: Option<OpenAiContent>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum OpenAiContent {
    Text(String),
    Parts(Vec<OpenAiContentPart>),
}

#[derive(Debug, Deserialize)]
struct OpenAiContentPart {
    #[serde(default)]
    text: Option<String>,
    image_url: Option<OpenAiImageUrl>,
}

#[derive(Debug, Deserialize)]
struct OpenAiImageUrl {
    url: String,
}

pub async fn relay_chat_completions(
    State(state): State<Arc<AppState>>,
    Json(request): Json<OpenAiChatRequest>,
) -> Response {
    let (system, messages) = split_messages(request.messages);
    if system.trim().is_empty() && messages.is_empty() {
        return (StatusCode::BAD_REQUEST, "no messages").into_response();
    }

    let provider = match state.backend.active_provider_handle().await {
        Ok(handle) => handle.client,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("backend unavailable: {error}"),
            )
                .into_response();
        }
    };

    let input = ChatInput {
        system,
        messages,
        ..Default::default()
    };
    let rx = stream_with_retry(provider, input).await;

    let sse = stream::unfold((rx, false), |(mut rx, mut finished)| async move {
        if finished {
            return None;
        }

        let payload = match rx.recv().await {
            Some(StreamEvent::Token { content }) => {
                let chunk = serde_json::json!({
                    "object": "chat.completion.chunk",
                    "choices": [{
                        "index": 0,
                        "delta": { "content": content },
                        "finish_reason": null
                    }]
                });
                format!("data: {chunk}\n\n")
            }
            Some(StreamEvent::Done {
                tokens_predicted,
                tokens_evaluated,
                ..
            }) => {
                finished = true;
                let chunk = serde_json::json!({
                    "object": "chat.completion.chunk",
                    "choices": [{
                        "index": 0,
                        "delta": {},
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": tokens_evaluated,
                        "completion_tokens": tokens_predicted,
                        "total_tokens": tokens_evaluated + tokens_predicted
                    }
                });
                format!("data: {chunk}\n\ndata: [DONE]\n\n")
            }
            Some(StreamEvent::Error { message }) => {
                finished = true;
                let chunk = serde_json::json!({
                    "error": { "message": message }
                });
                format!("data: {chunk}\n\ndata: [DONE]\n\n")
            }
            None => {
                finished = true;
                "data: [DONE]\n\n".to_string()
            }
        };

        Some((
            Ok::<Bytes, Infallible>(Bytes::from(payload)),
            (rx, finished),
        ))
    });

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(sse))
        .unwrap_or_else(|error| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to build stream: {error}"),
            )
                .into_response()
        })
}

/// Attempt `stream_completion`, retrying the initial request when the provider
/// emits a retryable error (HTTP 429 / 5xx-like) as its very first event.
///
/// We can only retry *before* any tokens have been delivered: once the model
/// starts streaming we have no safe way to resume mid-response. So this peeks
/// the first event from the channel: if it is `StreamEvent::Error` with a
/// retryable classification, we drop the receiver, back off, and start over.
/// Otherwise we splice the peeked event back into a fresh channel that the
/// caller drains normally.
///
/// Note: the underlying `LlmProvider::stream_completion` trait only surfaces
/// errors as message strings — there are no HTTP headers reachable here, so
/// `Retry-After` parsing isn't usable at this layer. We fall back to the
/// exponential-backoff schedule. The header-aware `parse_retry_after` helper
/// exists in `blazer-common::retry` for future use when the trait grows richer
/// error metadata (or for the raw `reqwest` retry loops inside provider
/// clients, which we intentionally leave untouched per task scope).
async fn stream_with_retry(
    provider: Arc<dyn blazer_common::llm::LlmProvider>,
    input: ChatInput,
) -> mpsc::Receiver<StreamEvent> {
    let config = RetryConfig::default();
    let mut last_error: Option<String> = None;

    for attempt in 0..config.max_attempts {
        let mut rx = provider.stream_completion(input.clone(), CancellationToken::new());

        // Peek the first event.
        let first = rx.recv().await;
        match first {
            Some(StreamEvent::Error { message }) => {
                let kind = classify(None, &message);
                if !is_retryable(kind) {
                    // Not retryable — splice the error back and return.
                    return splice_first(StreamEvent::Error { message }, rx);
                }
                let is_last = attempt + 1 >= config.max_attempts;
                if is_last {
                    warn!(
                        attempt = attempt + 1,
                        max = config.max_attempts,
                        "provider error after final retry: {message}"
                    );
                    return splice_first(StreamEvent::Error { message }, rx);
                }
                let delay = backoff_delay(attempt, &config);
                warn!(
                    attempt = attempt + 1,
                    max = config.max_attempts,
                    delay_ms = delay.as_millis() as u64,
                    "retryable provider error, backing off: {message}"
                );
                last_error = Some(message);
                tokio::time::sleep(delay).await;
                continue;
            }
            Some(event) => {
                // First event is a normal token / done — splice it back.
                return splice_first(event, rx);
            }
            None => {
                // Channel closed with no events. Treat as transient and retry
                // with backoff, matching the connection-error policy.
                let is_last = attempt + 1 >= config.max_attempts;
                if is_last {
                    let msg = last_error
                        .clone()
                        .unwrap_or_else(|| "provider stream closed unexpectedly".to_string());
                    return error_only_receiver(msg);
                }
                let delay = backoff_delay(attempt, &config);
                warn!(
                    attempt = attempt + 1,
                    max = config.max_attempts,
                    delay_ms = delay.as_millis() as u64,
                    "provider stream closed with no events, retrying"
                );
                last_error = Some("provider stream closed unexpectedly".to_string());
                tokio::time::sleep(delay).await;
                continue;
            }
        }
    }

    error_only_receiver(
        last_error.unwrap_or_else(|| "provider failed after all retries".to_string()),
    )
}

/// Build a new receiver that yields `first` and then everything from `rest`.
fn splice_first(
    first: StreamEvent,
    mut rest: mpsc::Receiver<StreamEvent>,
) -> mpsc::Receiver<StreamEvent> {
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        if tx.send(first).await.is_err() {
            return;
        }
        while let Some(ev) = rest.recv().await {
            if tx.send(ev).await.is_err() {
                break;
            }
        }
    });
    rx
}

/// Build a receiver that yields a single `Error` event and closes.
fn error_only_receiver(message: String) -> mpsc::Receiver<StreamEvent> {
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(async move {
        let _ = tx.send(StreamEvent::Error { message }).await;
    });
    rx
}

fn split_messages(messages: Vec<OpenAiChatMessage>) -> (String, Vec<ChatMessage>) {
    let mut system_parts = Vec::new();
    let mut turns = Vec::new();

    for message in messages {
        let role = message.role;
        match message.content {
            None => {}
            Some(OpenAiContent::Text(text)) => {
                if role == "system" {
                    if !text.trim().is_empty() {
                        system_parts.push(text);
                    }
                } else {
                    turns.push(ChatMessage::text(role, text));
                }
            }
            Some(OpenAiContent::Parts(parts)) => {
                let mut text_parts: Vec<String> = Vec::new();
                let mut images: Vec<ImageAttachment> = Vec::new();
                for part in parts {
                    if let Some(text) = part.text {
                        if !text.is_empty() {
                            text_parts.push(text);
                        }
                    }
                    if let Some(img) = part.image_url {
                        let mime_type = if img.url.starts_with("data:image/jpeg")
                            || img.url.starts_with("data:image/jpg")
                        {
                            "image/jpeg"
                        } else if img.url.starts_with("data:image/webp") {
                            "image/webp"
                        } else if img.url.starts_with("data:image/gif") {
                            "image/gif"
                        } else {
                            "image/png"
                        };
                        images.push(ImageAttachment {
                            path: img.url,
                            mime_type: mime_type.to_string(),
                        });
                    }
                }
                let content = text_parts.join("\n");
                if role == "system" {
                    if !content.trim().is_empty() {
                        system_parts.push(content);
                    }
                } else if images.is_empty() {
                    turns.push(ChatMessage::text(role, content));
                } else {
                    turns.push(ChatMessage::with_images(role, content, images));
                }
            }
        }
    }

    (system_parts.join("\n\n"), turns)
}
