use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use blazer_common::protocol::{ChatMessage, MessageRole};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::state::{AppState, WsEvent};
use blazer_common::llm::{ChatInput, ChatMessage as LlmMessage, StreamEvent};

// ---------------------------------------------------------------------------
// Request / Response types
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SendMessageRequest {
    pub content: String,
}

#[derive(Serialize)]
pub struct SendMessageResponse {
    pub message_id: String,
    pub status: String,
}

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

/// POST /api/sessions/:id/messages
///
/// 1. Appends the user message to JSONL
/// 2. Spawns a background task that streams from llama.cpp
/// 3. Broadcasts tokens to WebSocket subscribers
/// 4. Appends assistant response to JSONL when done
/// 5. Returns 202 immediately with the message ID
pub async fn send_message(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(req): Json<SendMessageRequest>,
) -> Result<(StatusCode, Json<SendMessageResponse>), (StatusCode, String)> {
    // 1. Validate session exists
    let _session = state.sessions.get_session(&session_id).await.ok_or((
        StatusCode::NOT_FOUND,
        format!("Session {} not found", session_id),
    ))?;

    // 2. Create and persist user message
    let user_msg = ChatMessage::new_user(req.content);
    let msg_id = user_msg.id.clone();

    state
        .sessions
        .append_message(&session_id, &user_msg)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // 3. Load full conversation history
    let messages = state
        .sessions
        .get_messages(&session_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // 4. Build prompt
    let system_prompt = state
        .config
        .llm
        .system_prompt
        .clone()
        .unwrap_or_else(|| "You are a helpful assistant.".into());

    let history: Vec<LlmMessage> = messages
        .iter()
        .map(|m| {
            let role = match m.role {
                MessageRole::User => "user",
                MessageRole::Assistant => "assistant",
                MessageRole::System => "system",
            };
            LlmMessage::text(role, &m.content)
        })
        .collect();

    let chat_input = ChatInput {
        system: system_prompt,
        messages: history,
        ..Default::default()
    };

    // 5. Create cancellation token
    let cancel = CancellationToken::new();
    {
        let mut gens = state.active_generations.write().await;
        gens.insert(session_id.clone(), cancel.clone());
    }

    // 6. Get session broadcast channel
    let tx = state.session_sender(&session_id).await;

    // 7. Spawn streaming task
    let state2 = state.clone();
    let session_id2 = session_id.clone();
    tokio::spawn(async move {
        let mut rx = state2.llm.stream_completion(chat_input, cancel.clone());
        let mut full_response = String::new();
        let mut tokens_used: usize = 0;
        let mut duration_ms: u64 = 0;

        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::Token { content } => {
                    full_response.push_str(&content);
                    tokens_used += 1;
                    let _ = tx.send(WsEvent::TokenChunk {
                        session_id: session_id2.clone(),
                        content,
                    });
                }
                StreamEvent::Done {
                    tokens_predicted,
                    duration_ms: dur,
                    ..
                } => {
                    tokens_used = tokens_predicted;
                    duration_ms = dur;
                }
                StreamEvent::Error { message } => {
                    warn!("LLM error for session {}: {}", session_id2, message);
                    let _ = tx.send(WsEvent::Error { message });
                }
            }
        }

        // Persist assistant response
        if !full_response.is_empty() {
            let assistant_msg = ChatMessage::new_assistant(full_response);
            let assistant_id = assistant_msg.id.clone();

            if let Err(e) = state2
                .sessions
                .append_message(&session_id2, &assistant_msg)
                .await
            {
                warn!("Failed to persist assistant message: {}", e);
            }

            let tps = if duration_ms > 0 {
                (tokens_used as f32) / (duration_ms as f32 / 1000.0)
            } else {
                0.0
            };

            let _ = tx.send(WsEvent::MessageComplete {
                session_id: session_id2.clone(),
                message_id: assistant_id,
                tokens_used,
                duration_ms,
                tokens_per_sec: tps,
            });
        }

        // Cleanup
        let mut gens = state2.active_generations.write().await;
        gens.remove(&session_id2);
        debug!("Generation completed for session {}", session_id2);
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(SendMessageResponse {
            message_id: msg_id,
            status: "streaming".into(),
        }),
    ))
}
