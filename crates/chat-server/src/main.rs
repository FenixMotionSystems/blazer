use anyhow::Result;
use axum::Router;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use tower::ServiceBuilder;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing::info;

mod config;
mod llm;
mod routes;
mod session_store;
mod spa;
mod state;
mod ws;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "chat_server=debug,tower_http=debug".into()),
        )
        .init();

    // Load config from CLI arg or default path
    let config_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "chat-server.toml".into());

    let config = config::Config::load(&config_path).unwrap_or_else(|e| {
        tracing::warn!("Config load failed ({}), using defaults", e);
        config::Config::default()
    });

    info!("Starting Chat Server v{}", env!("CARGO_PKG_VERSION"));
    info!("LLM endpoint: {}", config.llm.base_url);
    info!("Sessions dir: {}", config.storage.sessions_dir);

    // Initialize components
    let llm = llm::create_provider(config.llm.to_provider_config());
    info!(
        "LLM provider: {} @ {}",
        config.llm.provider, config.llm.base_url
    );

    let sessions_dir = std::path::PathBuf::from(&config.storage.sessions_dir);
    let sessions = Arc::new(session_store::SessionStore::new(&sessions_dir).await?);

    let static_dir = config.resolve_static_dir();

    let app_state = state::AppState {
        config: Arc::new(config.clone()),
        llm,
        sessions,
        session_channels: Arc::new(RwLock::new(HashMap::new())),
        active_generations: Arc::new(RwLock::new(HashMap::new())),
        dispatch_tasks: Arc::new(RwLock::new(HashMap::new())),
    };

    // Build router: API first → WS → SPA fallback last
    let mut app = Router::new()
        .merge(routes::api_router())
        .route("/ws", axum::routing::get(ws::ws_handler));

    // SPA serving (only if static_dir is configured and exists)
    if let Some(ref dir) = static_dir {
        if dir.exists() {
            info!("Serving static files from {:?}", dir);
            app = app.merge(spa::spa_router(dir.clone()));
        } else {
            tracing::warn!("Static dir {:?} does not exist, SPA disabled", dir);
        }
    } else {
        info!("No static_dir configured, SPA disabled (API-only mode)");
    }

    let app = app.with_state(app_state).layer(
        ServiceBuilder::new()
            .layer(TraceLayer::new_for_http())
            .layer(
                CorsLayer::new()
                    .allow_origin(Any)
                    .allow_methods(Any)
                    .allow_headers(Any),
            ),
    );

    let addr = format!("{}:{}", config.server.host, config.server.port);
    info!("Chat server listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}
