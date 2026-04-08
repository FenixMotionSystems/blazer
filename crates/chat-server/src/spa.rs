use axum::Router;
use std::path::PathBuf;
use tower_http::services::{ServeDir, ServeFile};

use crate::state::AppState;

/// Create an SPA fallback router.
///
/// Serves static files from `static_dir`. Any path that doesn't match a file
/// falls back to `index.html` (for client-side routing).
pub fn spa_router(static_dir: PathBuf) -> Router<AppState> {
    let index_path = static_dir.join("index.html");

    Router::new().fallback_service(
        ServeDir::new(&static_dir).not_found_service(ServeFile::new(index_path)),
    )
}
