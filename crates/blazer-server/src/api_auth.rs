//! API auth middleware backed by local accounts.
//!
//! A request is authenticated when its bearer token (or, for asset downloads /
//! the WebSocket, its `?token=` query) resolves to a JWT or an API key in the
//! [`AccountStore`]. While the server is in setup mode (no admin yet), all
//! protected endpoints return 403 until the admin account is created — except
//! the always-open auth bootstrap routes, which are mounted outside this layer.

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{header::AUTHORIZATION, StatusCode},
    middleware::Next,
    response::Response,
};
use blazer_common::accounts::AccountStore;
use tokio::sync::RwLock;

/// Shared accounts store handle used by the middleware and the auth handlers.
pub type Accounts = Arc<RwLock<AccountStore>>;

fn bearer_token(req: &Request) -> Option<String> {
    req.headers()
        .get(AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.strip_prefix("Bearer "))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// `?token=` from an asset-download GET (browser previews can't send headers).
/// Restricted to the download routes so it can't be used to bypass auth elsewhere.
fn asset_query_token(req: &Request) -> Option<String> {
    if req.method() != axum::http::Method::GET {
        return None;
    }
    let path = req.uri().path();
    if !path.starts_with("/api/files/download/") && !path.starts_with("/api/artifacts/download/") {
        return None;
    }
    req.uri().query().and_then(|query| {
        query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            if key != "token" {
                return None;
            }
            let normalized = value.replace('+', " ");
            urlencoding::decode(&normalized).ok().map(|s| s.into_owned())
        })
    })
}

/// Middleware over the `protected` router. In setup mode -> 403. Otherwise the
/// bearer (or asset query token) must authenticate against the accounts store.
pub async fn require_token(
    State(accounts): State<Accounts>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let store = accounts.read().await;

    // Setup not done -> the server has no accounts; refuse protected access until
    // the admin is created (the setup/status routes are outside this layer).
    if store.setup_required() {
        return Err(StatusCode::FORBIDDEN);
    }

    let token = bearer_token(&req).or_else(|| asset_query_token(&req));
    let Some(token) = token else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    if store.authenticate(&token).is_some() {
        drop(store);
        Ok(next.run(req).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Validate a WebSocket `?token=` (no header available on the WS handshake).
/// In setup mode the WS is refused (returns false).
pub async fn ws_token_is_valid(accounts: &Accounts, supplied: Option<&str>) -> bool {
    let store = accounts.read().await;
    if store.setup_required() {
        return false;
    }
    match supplied {
        Some(t) => store.authenticate(t.trim()).is_some(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::accounts::AccountStore;

    fn store_with_admin() -> AccountStore {
        let mut s = AccountStore::default();
        s.create_admin("admin", "longenoughpw").unwrap();
        s
    }

    #[tokio::test]
    async fn ws_token_setup_mode_refuses() {
        let accounts: Accounts = Arc::new(RwLock::new(AccountStore::default()));
        assert!(!ws_token_is_valid(&accounts, Some("anything")).await);
    }

    #[tokio::test]
    async fn ws_token_accepts_valid_jwt_rejects_garbage() {
        let mut s = store_with_admin();
        let (jwt, _) = s.login("admin", "longenoughpw").unwrap();
        let accounts: Accounts = Arc::new(RwLock::new(s));
        assert!(ws_token_is_valid(&accounts, Some(&jwt)).await);
        assert!(!ws_token_is_valid(&accounts, Some("garbage")).await);
        assert!(!ws_token_is_valid(&accounts, None).await);
    }

    #[tokio::test]
    async fn ws_token_accepts_api_key() {
        let mut s = store_with_admin();
        let raw = s.add_api_key("admin", "k").unwrap();
        let accounts: Accounts = Arc::new(RwLock::new(s));
        assert!(ws_token_is_valid(&accounts, Some(&raw)).await);
    }
}
