use anyhow::Result;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::IntoResponse,
    routing::get,
    Router,
};
use codex_common::{ClientMessage, ServerMessage};
use futures::{SinkExt, StreamExt};
use std::sync::Arc;
use tower::ServiceBuilder;
use tracing::{info, warn};

mod agent;
mod llm;

#[derive(Clone)]
struct AppState {
    // Shared state between connections
}

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter("codex_server=debug,tower_http=debug")
        .init();

    info!("Starting Codex Server");

    let state = AppState {};

    let app = Router::new()
        .route("/ws", get(ws_handler))
        .with_state(Arc::new(state))
        .layer(ServiceBuilder::new());

    let addr = "0.0.0.0:8080";
    info!("WebSocket server listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();

    info!("New WebSocket connection established");

    // Send welcome message
    let welcome = ServerMessage::Connected {
        server_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    
    if let Ok(json) = serde_json::to_string(&welcome) {
        if let Err(e) = sender.send(Message::Text(json)).await {
            warn!("Failed to send welcome message: {}", e);
            return;
        }
    }

    // Message handling loop
    while let Some(msg) = receiver.next().await {
        match msg {
            Ok(Message::Text(text)) => {
                if let Ok(client_msg) = serde_json::from_str::<ClientMessage>(&text) {
                    if let Err(e) = handle_client_message(client_msg, &mut sender, &state).await {
                        warn!("Error handling message: {}", e);
                    }
                }
            }
            Ok(Message::Close(_)) => {
                info!("Client disconnected");
                break;
            }
            Err(e) => {
                warn!("WebSocket error: {}", e);
                break;
            }
            _ => {}
        }
    }
}

async fn handle_client_message(
    msg: ClientMessage,
    sender: &mut futures::stream::SplitSink<WebSocket, Message>,
    state: &Arc<AppState>,
) -> Result<()> {
    use futures::SinkExt;
    
    match msg {
        ClientMessage::Ping => {
            let pong = ServerMessage::Pong;
            let json = serde_json::to_string(&pong)?;
            sender.send(Message::Text(json)).await?;
        }
        
        ClientMessage::CreateSession { name, mode } => {
            info!("Creating session: {} with mode: {}", name, mode);
            // TODO: Implement session creation
            let error = ServerMessage::Error {
                message: "Session creation not yet implemented".into(),
            };
            let json = serde_json::to_string(&error)?;
            sender.send(Message::Text(json)).await?;
        }
        
        ClientMessage::SendMessage { content, mentions } => {
            info!("Received message with {} mentions", mentions.len());
            // TODO: Implement message handling with LLM
            let error = ServerMessage::Error {
                message: "Message handling not yet implemented".into(),
            };
            let json = serde_json::to_string(&error)?;
            sender.send(Message::Text(json)).await?;
        }
        
        _ => {
            warn!("Unhandled message type");
        }
    }
    
    Ok(())
}
