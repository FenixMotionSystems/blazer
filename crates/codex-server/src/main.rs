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
use codex_common::{llm::LlmProvider, ClientMessage, ServerMessage};
use codex_core::{AgentBuilder, AgentMessage};
use futures::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio::sync::mpsc;
use tower_http::{
    cors::{Any, CorsLayer},
    services::{ServeDir, ServeFile},
};
use tracing::{info, warn};

mod config;
mod llm;

use config::Config;

#[derive(Clone)]
struct AppState {
    config: Arc<Config>,
    llm: Arc<dyn LlmProvider>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("codex_server=debug,tower_http=debug")
        .init();

    // Config resolution: explicit arg → CWD + ancestors → ~/.blazer/config.toml → defaults
    let config = Arc::new(match std::env::args().nth(1) {
        Some(path) => {
            info!("Loading config from arg: {}", path);
            Config::load(&path).unwrap_or_else(|e| {
                warn!("Failed to load config '{}': {} — using defaults", path, e);
                Config::default()
            })
        }
        None => match Config::find_config_file() {
            Some(found) => {
                info!("Found config at {}", found.display());
                Config::load(&found).unwrap_or_default()
            }
            None => {
                warn!("No codex-server.toml found in CWD or ancestors — using defaults");
                Config::default()
            }
        },
    });

    info!(
        host = %config.server.host,
        port = config.server.port,
        provider = %config.llm.provider,
        llm_url = %config.llm.base_url,
        "Starting Codex Server"
    );

    let llm = llm::create_provider(config.llm.to_provider_config());
    let state = AppState { config: config.clone(), llm };

    // CORS — allows the SvelteKit dev server (any origin) to call the API.
    // In production the web UI is served from the same origin, so CORS is a no-op.
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    // SPA fallback: serve web/build/ at /, unknown paths → index.html
    let web_dir = config.server.web_dir.clone().unwrap_or_else(|| "web/build".into());
    let serve_dir = ServeDir::new(&web_dir)
        .not_found_service(ServeFile::new(format!("{}/index.html", web_dir)));

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/api/capabilities", get(capabilities_handler))
        .route("/ws/chat", get(ws_chat_handler))
        .with_state(Arc::new(state))
        .layer(cors)
        // Fallback: anything not matched above → static files
        .fallback_service(serve_dir);

    let addr = format!("{}:{}", config.server.host, config.server.port);
    info!("Codex server listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

// =============================================================================
// Health endpoint
// =============================================================================

async fn health_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.llm.health().await {
        Ok(h) => axum::Json(serde_json::json!({
            "status": "ok",
            "provider": state.config.llm.provider,
            "llm": { "status": h.status, "slots_idle": h.slots_idle, "slots_processing": h.slots_processing },
            "version": env!("CARGO_PKG_VERSION"),
        })),
        Err(e) => axum::Json(serde_json::json!({
            "status": "degraded",
            "provider": state.config.llm.provider,
            "error": e.to_string(),
            "version": env!("CARGO_PKG_VERSION"),
        })),
    }
}

// =============================================================================
// Capabilities endpoint — web UI calls this on load to discover active features
// =============================================================================

async fn capabilities_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let agent_model = state
        .config
        .llm
        .model_name
        .clone()
        .unwrap_or_else(|| state.config.llm.provider.clone());

    axum::Json(serde_json::json!({
        "chat":        true,
        "coder":       true,
        "fim":         false,   // TODO: when FIM endpoint is configured
        "vision":      false,   // TODO: when vision model is configured
        "webSearch":   false,   // TODO: when allow_outbound_api = true
        "oracleCall":  false,   // TODO: when oracle_provider is configured
        "agentModel":  agent_model,
        "version":     env!("CARGO_PKG_VERSION"),
    }))
}

// =============================================================================
// WebSocket handler — /ws/chat
// =============================================================================

async fn ws_chat_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    info!("New WebSocket connection on /ws/chat");

    let welcome = ServerMessage::Connected { server_version: env!("CARGO_PKG_VERSION").to_string() };
    if let Ok(json) = serde_json::to_string(&welcome) {
        if let Err(e) = sender.send(Message::Text(json)).await {
            warn!("Failed to send welcome: {}", e);
            return;
        }
    }

    while let Some(msg) = receiver.next().await {
        match msg {
            Ok(Message::Text(text)) => {
                if let Ok(client_msg) = serde_json::from_str::<ClientMessage>(&text) {
                    if let Err(e) = handle_client_message(client_msg, &mut sender, &state).await {
                        warn!("Error handling message: {}", e);
                    }
                }
            }
            Ok(Message::Close(_)) => { info!("Client disconnected"); break; }
            Err(e) => { warn!("WebSocket error: {}", e); break; }
            _ => {}
        }
    }
}

async fn handle_client_message(
    msg: ClientMessage,
    sender: &mut futures::stream::SplitSink<WebSocket, Message>,
    state: &Arc<AppState>,
) -> Result<()> {
    match msg {
        ClientMessage::Ping => {
            sender.send(Message::Text(serde_json::to_string(&ServerMessage::Pong)?)).await?;
        }

        ClientMessage::Message { content, session_id, .. } => {
            info!("Received message session_id={:?}", session_id);

            let (agent_tx, mut agent_rx) = mpsc::channel::<AgentMessage>(64);
            let provider = Arc::clone(&state.llm);
            let system_prompt = state
                .config
                .agent
                .system_prompt
                .clone()
                .unwrap_or_else(|| "You are a helpful coding assistant.".into());

            // Agent loop runs in its own task
            tokio::spawn(async move {
                let mut builder = AgentBuilder::new()
                    .main_provider(provider)
                    .system_prompt(system_prompt);
                if let Some(sid) = session_id {
                    builder = builder.session_id(sid);
                }
                match builder.build(agent_tx) {
                    Ok(mut agent) => {
                        if let Err(e) = agent.run_autonomous_loop(content).await {
                            tracing::error!("Agent error: {}", e);
                        }
                    }
                    Err(e) => tracing::error!("Failed to build agent: {}", e),
                }
            });

            // Forward AgentMessages → ServerMessages → WS until terminal event
            while let Some(agent_msg) = agent_rx.recv().await {
                let server_msg: Option<ServerMessage> = match agent_msg {
                    AgentMessage::ResponseChunk(text) => {
                        Some(ServerMessage::Chunk { content: text })
                    }
                    AgentMessage::ThinkingChunk(text) => {
                        Some(ServerMessage::Thinking { content: text })
                    }
                    AgentMessage::ToolRequest { tool_id, tool_name, args, requires_approval } => {
                        Some(ServerMessage::ToolRequest {
                            id: tool_id,
                            name: tool_name,
                            args,
                            requires_approval,
                        })
                    }
                    AgentMessage::ToolCompleted { tool_id, result } => {
                        Some(ServerMessage::ToolResult {
                            id: tool_id,
                            output: result.output,
                        })
                    }
                    AgentMessage::ResponseComplete { tokens_used, duration_ms } => {
                        let tps = if duration_ms > 0 {
                            tokens_used as f32 / (duration_ms as f32 / 1000.0)
                        } else {
                            0.0
                        };
                        Some(ServerMessage::Done {
                            tokens_used,
                            duration_ms,
                            tokens_per_sec: tps,
                        })
                    }
                    AgentMessage::Error { message } => Some(ServerMessage::Error { message }),
                    // StateChanged, ToolProgress — not forwarded to web UI yet
                    _ => None,
                };

                if let Some(m) = server_msg {
                    let is_terminal = matches!(
                        m,
                        ServerMessage::Done { .. } | ServerMessage::Error { .. }
                    );
                    sender.send(Message::Text(serde_json::to_string(&m)?)).await?;
                    if is_terminal {
                        break;
                    }
                }
            }
        }

        _ => { warn!("Unhandled client message type"); }
    }
    Ok(())
}
