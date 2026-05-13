use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use tracing::{debug, warn};

use crate::state::{AppState, WsEvent};

// =============================================================================
// Client → Server messages over WS
// =============================================================================

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WsClientMessage {
    Subscribe { session_id: String },
    StopGeneration { session_id: String },
    Ping,
}

// =============================================================================
// Handler
// =============================================================================

pub async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, state))
}

async fn handle_ws(socket: WebSocket, state: AppState) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let conn_id = uuid::Uuid::new_v4().to_string();
    debug!("WebSocket connected: {}", conn_id);

    // The client subscribes to a session; we then forward that session's
    // broadcast channel to the WS.
    let (local_tx, mut local_rx) = tokio::sync::mpsc::channel::<WsEvent>(64);

    // Task: forward local_rx → WebSocket
    let send_task = tokio::spawn(async move {
        while let Some(event) = local_rx.recv().await {
            let json = match serde_json::to_string(&event) {
                Ok(j) => j,
                Err(_) => continue,
            };
            if ws_tx.send(Message::Text(json.into())).await.is_err() {
                break;
            }
        }
    });

    // Track active session subscription (spawned forwarding task)
    let mut subscription_handle: Option<tokio::task::JoinHandle<()>> = None;

    // Receive loop
    while let Some(msg) = ws_rx.next().await {
        match msg {
            Ok(Message::Text(text)) => {
                if let Ok(client_msg) = serde_json::from_str::<WsClientMessage>(&text) {
                    match client_msg {
                        WsClientMessage::Ping => {
                            let _ = local_tx.send(WsEvent::Pong).await;
                        }
                        WsClientMessage::Subscribe { session_id } => {
                            debug!("WS {} subscribing to session {}", conn_id, session_id);

                            // Cancel previous subscription if any
                            if let Some(h) = subscription_handle.take() {
                                h.abort();
                            }

                            // Subscribe to the session's broadcast channel
                            let tx = state.session_sender(&session_id).await;
                            let mut rx = tx.subscribe();
                            let local_tx2 = local_tx.clone();

                            subscription_handle = Some(tokio::spawn(async move {
                                loop {
                                    match rx.recv().await {
                                        Ok(event) => {
                                            if local_tx2.send(event).await.is_err() {
                                                break;
                                            }
                                        }
                                        Err(tokio::sync::broadcast::error::RecvError::Lagged(
                                            n,
                                        )) => {
                                            warn!("WS subscriber lagged by {} messages", n);
                                        }
                                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                            break;
                                        }
                                    }
                                }
                            }));
                        }
                        WsClientMessage::StopGeneration { session_id } => {
                            debug!("StopGeneration requested for session {}", session_id);
                            let gens = state.active_generations.read().await;
                            if let Some(cancel) = gens.get(&session_id) {
                                cancel.cancel();
                            }
                        }
                    }
                }
            }
            Ok(Message::Close(_)) => break,
            Err(_) => break,
            _ => {}
        }
    }

    // Cleanup
    if let Some(h) = subscription_handle.take() {
        h.abort();
    }
    send_task.abort();
    debug!("WebSocket disconnected: {}", conn_id);
}
