use std::convert::Infallible;
use std::sync::Arc;

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use codex_common::llm::{ChatInput, ChatMessage, StreamEvent};
use futures::stream;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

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

    let rx = provider.stream_completion(ChatInput { system, messages, ..Default::default() }, CancellationToken::new());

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

fn split_messages(messages: Vec<OpenAiChatMessage>) -> (String, Vec<ChatMessage>) {
    let mut system_parts = Vec::new();
    let mut turns = Vec::new();

    for message in messages {
        let content = message.content.map(content_text).unwrap_or_default();
        if message.role == "system" {
            if !content.trim().is_empty() {
                system_parts.push(content);
            }
        } else {
            turns.push(ChatMessage::text(message.role, content));
        }
    }

    (system_parts.join("\n\n"), turns)
}

fn content_text(content: OpenAiContent) -> String {
    match content {
        OpenAiContent::Text(text) => text,
        OpenAiContent::Parts(parts) => parts
            .into_iter()
            .filter_map(|part| part.text)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
