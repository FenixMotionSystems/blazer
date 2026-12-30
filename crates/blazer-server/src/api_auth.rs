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
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use blazer_common::accounts::AccountStore;
use tokio::sync::RwLock;

/// Shared accounts store handle used by the middleware and the auth handlers.
pub type Accounts = Arc<RwLock<AccountStore>>;

fn bearer_token(req: &Request) -> Option<String> {
    req.headers()
        .get(AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(blazer_common::accounts::bearer_token)
        .map(str::to_string)
}

/// `?token=` from an asset-download GET (browser previews can't send headers).
/// Restricted to the download routes so it can't be used to bypass auth elsewhere.
fn asset_query_token(req: &Request) -> Option<String> {
    if req.method() != axum::http::Method::GET {
        return None;
    }
    let path = req.uri().path();
    if !path.starts_with("/api/files/download/")
        && !path.starts_with("/api/artifacts/download/")
        // The media card paints an <img>/<video> source, so it is in the same
        // position as an attachment preview (lote 165).
        && !path.starts_with("/api/media/")
    {
        return None;
    }
    req.uri().query().and_then(|query| {
        query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            if key != "token" {
                return None;
            }
            let normalized = value.replace('+', " ");
            urlencoding::decode(&normalized)
                .ok()
                .map(|s| s.into_owned())
        })
    })
}

/// Internal server-to-server token for `/api/tools/execute` only. It is not an
/// admin credential: possession must never grant account, session, or backend
/// API access, even if a child process accidentally inherits the environment.
fn internal_token() -> Option<String> {
    std::env::var("BLAZER_INTERNAL_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

fn is_internal(token: &str) -> bool {
    match internal_token() {
        Some(expected) => {
            // length-checked constant-time-ish compare
            expected.len() == token.len()
                && expected
                    .as_bytes()
                    .iter()
                    .zip(token.as_bytes())
                    .fold(0u8, |d, (a, b)| d | (a ^ b))
                    == 0
        }
        None => false,
    }
}

fn internal_token_allowed(req: &Request) -> bool {
    req.method() == axum::http::Method::POST && req.uri().path() == "/api/tools/execute"
}

/// The whole reach of a service key, as a list of what it may ask for: a route
/// added tomorrow is closed to it until somebody writes it here.
fn service_key_allowed(method: &axum::http::Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/coder/jobs") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').skip(1).collect();
    match (method.as_str(), rest, parts.as_slice()) {
        ("GET" | "POST", "", _) => true,
        ("GET", _, [id]) => !id.is_empty(),
        ("POST", _, [id, "cancel"]) => !id.is_empty(),
        _ => false,
    }
}

/// The credential Anthropic's clients send instead of a bearer: `x-api-key`.
///
/// Accepted ONLY on the Anthropic-format routes (`/v1/messages*`): everywhere
/// else the header is ignored, so it cannot become a second door into the
/// server. The token is checked against the same accounts store, with the
/// same call, as a bearer.
fn api_key_token(req: &Request) -> Option<String> {
    if !req.uri().path().starts_with("/v1/messages") {
        return None;
    }
    req.headers()
        .get("x-api-key")
        .and_then(|header| header.to_str().ok())
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
}

/// The refusal a route gets when the credential is missing, wrong, or the
/// server has no accounts yet.
///
/// The two model-relay formats speak their own error shape — an Anthropic
/// client reads `error.type`, an OpenAI one reads `error.message` — so those
/// routes answer with their format's body; every other route keeps the bare
/// status it has always returned. The message never quotes the token.
fn refusal(req: &Request, status: StatusCode, message: &str) -> Result<Response, StatusCode> {
    let path = req.uri().path();
    if path.starts_with("/v1/messages") {
        let kind = if status == StatusCode::FORBIDDEN {
            "permission_error"
        } else {
            "authentication_error"
        };
        return Ok((
            status,
            axum::Json(crate::relay_anthropic::error_body(kind, message)),
        )
            .into_response());
    }
    if path.starts_with("/v1/responses") {
        let kind = if status == StatusCode::FORBIDDEN {
            "permission_error"
        } else {
            "authentication_error"
        };
        return Ok((
            status,
            axum::Json(crate::relay_responses::error_body(kind, message)),
        )
            .into_response());
    }
    Err(status)
}

/// Middleware over the `protected` router. The internal s2s token only passes
/// on the one callback endpoint; every other route requires an account token.
/// In setup mode -> 403 for everyone else. Otherwise the bearer (or asset query
/// token, or the Anthropic `x-api-key` on its own routes) must authenticate
/// against the accounts store.
pub async fn require_token(
    State(accounts): State<Accounts>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let token = bearer_token(&req)
        .or_else(|| asset_query_token(&req))
        .or_else(|| api_key_token(&req));

    // Server-to-server internal token bypasses the account check (and setup mode).
    if let Some(t) = token.as_deref() {
        if internal_token_allowed(&req) && is_internal(t) {
            return Ok(next.run(req).await);
        }
    }

    let store = accounts.read().await;

    // Setup not done -> the server has no accounts; refuse protected access until
    // the admin is created (the setup/status routes are outside this layer).
    if store.setup_required() {
        return refusal(
            &req,
            StatusCode::FORBIDDEN,
            "the server has no accounts yet: create the admin account first",
        );
    }

    let Some(token) = token else {
        return refusal(
            &req,
            StatusCode::UNAUTHORIZED,
            "missing credential: send the account's token as a bearer (or as x-api-key on /v1/messages)",
        );
    };
    if store.authenticate(&token).is_some() {
        drop(store);
        Ok(next.run(req).await)
    } else if let Some(key) = store.authenticate_service(&token) {
        drop(store);
        if !service_key_allowed(req.method(), req.uri().path()) {
            return refusal(&req, StatusCode::FORBIDDEN, "this key only launches and follows Coder jobs");
        }
        // The handlers read who it is, and keep it to its own jobs.
        req.extensions_mut().insert(key);
        Ok(next.run(req).await)
    } else {
        refusal(
            &req,
            StatusCode::UNAUTHORIZED,
            "the credential was not accepted: check the account's token",
        )
    }
}

/// The account behind a request's bearer token. `require_token` has already
/// checked it on every route that calls this; a handler asks for the name
/// because a push subscription belongs to a user, not to the server.
pub async fn user_name(accounts: &Accounts, headers: &HeaderMap) -> Option<String> {
    let token = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let token = blazer_common::accounts::bearer_token(token)?;
    accounts
        .read()
        .await
        .authenticate(token.trim())
        .map(|account| account.username)
}

/// The account behind a relayed call, whichever credential shape it came in:
/// the bearer first, then the Anthropic `x-api-key`.
///
/// `require_token` has already authenticated whichever header it found, so
/// this only puts a name to the line the ledger books. On the routes that do
/// not accept `x-api-key` the header never reaches a handler without a valid
/// bearer beside it, and the bearer wins here exactly as it always did.
pub async fn user_name_with_api_key(accounts: &Accounts, headers: &HeaderMap) -> Option<String> {
    if let Some(name) = user_name(accounts, headers).await {
        return Some(name);
    }
    let token = headers.get("x-api-key")?.to_str().ok()?.trim();
    if token.is_empty() {
        return None;
    }
    accounts
        .read()
        .await
        .authenticate(token)
        .map(|account| account.username)
}

/// The whole account behind a request, role included, for a handler that has to
/// decide what this reader may see (the spending ledger: everybody sees their
/// own, the administrator sees the book).
pub async fn account_of(
    accounts: &Accounts,
    headers: &HeaderMap,
) -> Option<blazer_common::accounts::Authenticated> {
    let token = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let token = blazer_common::accounts::bearer_token(token)?;
    accounts.read().await.authenticate(token.trim())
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

    #[test]
    fn a_service_key_reaches_its_four_routes_and_no_other() {
        use axum::http::Method;
        for (method, path) in [
            (Method::POST, "/api/coder/jobs"),
            (Method::GET, "/api/coder/jobs"),
            (Method::GET, "/api/coder/jobs/abc"),
            (Method::POST, "/api/coder/jobs/abc/cancel"),
        ] {
            assert!(service_key_allowed(&method, path), "{method} {path}");
        }
        for (method, path) in [
            (Method::DELETE, "/api/coder/jobs/abc"),
            (Method::POST, "/api/coder/jobs/abc/resume"),
            (Method::POST, "/api/coder/jobs/abc"),
            (Method::GET, "/api/coder/jobsx"),
            (Method::GET, "/api/coder/jobs/"),
            (Method::GET, "/api/coder/jobs/a/b"),
            (Method::GET, "/api/sessions"),
            (Method::POST, "/api/tools/execute"),
            (Method::POST, "/v1/messages"),
            (Method::GET, "/api/auth/api-keys"),
        ] {
            assert!(!service_key_allowed(&method, path), "{method} {path}");
        }
    }

    #[test]
    fn internal_token_match() {
        // No env → never internal.
        std::env::remove_var("BLAZER_INTERNAL_TOKEN");
        assert!(!is_internal("anything"));
        // Set → exact match only.
        std::env::set_var("BLAZER_INTERNAL_TOKEN", "s3cret-internal");
        assert!(is_internal("s3cret-internal"));
        assert!(!is_internal("s3cret-interna")); // length differs
        assert!(!is_internal("wrong-internal!")); // same len, diff bytes
        std::env::remove_var("BLAZER_INTERNAL_TOKEN");
    }

    #[test]
    fn internal_token_is_scoped_to_the_tool_callback() {
        for (method, path, allowed) in [
            ("POST", "/api/tools/execute", true),
            ("GET", "/api/tools/execute", false),
            ("POST", "/api/auth/api-keys", false),
            ("POST", "/api/backend/select", false),
            ("POST", "/api/tools/execute/other", false),
        ] {
            let req = Request::builder()
                .method(method)
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap();
            assert_eq!(internal_token_allowed(&req), allowed, "{method} {path}");
        }
    }

    #[tokio::test]
    async fn ws_token_setup_mode_refuses() {
        let accounts: Accounts = Arc::new(RwLock::new(AccountStore::default()));
        assert!(!ws_token_is_valid(&accounts, Some("anything")).await);
    }

    #[tokio::test]
    async fn ws_token_accepts_valid_jwt_rejects_garbage() {
        let s = store_with_admin();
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
