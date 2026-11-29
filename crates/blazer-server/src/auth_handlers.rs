use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
};

use crate::AppState;

#[derive(serde::Deserialize)]
pub(crate) struct CredentialsBody {
    username: String,
    password: String,
}

#[derive(serde::Deserialize)]
pub(crate) struct CreateApiKeyBody {
    label: Option<String>,
}

fn persist_accounts(
    state: &AppState,
    store: &blazer_common::accounts::AccountStore,
) -> anyhow::Result<()> {
    store.save_to_path(&state.accounts_path)
}

async fn authed_username(state: &AppState, headers: &axum::http::HeaderMap) -> Option<String> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(blazer_common::accounts::bearer_token)
        .map(str::to_string)?;
    state
        .accounts
        .read()
        .await
        .authenticate(&token)
        .map(|a| a.username)
}

pub(crate) async fn auth_status_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let setup_required = state.accounts.read().await.setup_required();
    axum::Json(serde_json::json!({ "setupRequired": setup_required }))
}

pub(crate) async fn auth_setup_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(body): axum::Json<CredentialsBody>,
) -> impl IntoResponse {
    let mut store = state.accounts.write().await;
    if !store.setup_required() {
        return (
            StatusCode::CONFLICT,
            axum::Json(serde_json::json!({ "error": "setup already completed" })),
        );
    }
    let mut candidate = store.clone();
    match candidate.create_admin(&body.username, &body.password) {
        Ok(()) => {
            if let Err(error) = persist_accounts(&state, &candidate) {
                tracing::error!(%error, "failed to persist new admin account");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({ "error": "could not persist admin account" })),
                );
            }
            *store = candidate;
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "ok": true })),
            )
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

pub(crate) async fn auth_login_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<CredentialsBody>,
) -> impl IntoResponse {
    let client = crate::login_limit::client_address(
        peer,
        headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok()),
    );
    // Checked before the password is even looked at: while an address is shut
    // out, a correct password must not be a way around the wait.
    if let Some(wait) = state.login_limit.retry_after(client) {
        tracing::warn!(%client, "login refused: too many failures from this address");
        return too_many_attempts(wait);
    }
    let store = state.accounts.read().await;
    match store.login(&body.username, &body.password) {
        Some((token, exp)) => {
            state.login_limit.record_success(client);
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "token": token, "expiresAt": exp })),
            )
                .into_response()
        }
        None => {
            state.login_limit.record_failure(client);
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(serde_json::json!({ "error": "invalid username or password" })),
            )
                .into_response()
        }
    }
}

/// 429 plus how long to wait. `Retry-After` is what a well-behaved client
/// honours; the body carries the same number so our own web UI can say it in
/// the visitor's language instead of guessing.
fn too_many_attempts(wait: std::time::Duration) -> axum::response::Response {
    let secs = (wait.as_millis() as u64).div_ceil(1000).max(1);
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(axum::http::header::RETRY_AFTER, secs.to_string())],
        axum::Json(serde_json::json!({
            "error": "too many failed logins; wait before trying again",
            "retryAfterSecs": secs,
        })),
    )
        .into_response()
}

pub(crate) async fn auth_me_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    match authed_username(&state, &headers).await {
        Some(username) => {
            let store = state.accounts.read().await;
            let role = store
                .find(&username)
                .map(|a| a.role.clone())
                .unwrap_or_default();
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "username": username, "role": role })),
            )
        }
        None => (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        ),
    }
}

pub(crate) async fn auth_refresh_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(blazer_common::accounts::bearer_token)
        .unwrap_or_default()
        .to_string();
    let store = state.accounts.read().await;
    match store.refresh_session(&token) {
        Some((jwt, exp)) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "token": jwt, "expiresAt": exp, "exp": exp })),
        )
            .into_response(),
        None => (StatusCode::NO_CONTENT, ()).into_response(),
    }
}

pub(crate) async fn create_api_key_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<CreateApiKeyBody>,
) -> impl IntoResponse {
    let Some(username) = authed_username(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        );
    };
    let label = body.label.unwrap_or_else(|| "api key".to_string());
    let mut store = state.accounts.write().await;
    let mut candidate = store.clone();
    match candidate.add_api_key(&username, &label) {
        Ok(raw) => {
            if let Err(error) = persist_accounts(&state, &candidate) {
                tracing::error!(%error, "failed to persist new API key");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({ "error": "could not persist API key" })),
                );
            }
            *store = candidate;
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "key": raw, "label": label })),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

pub(crate) async fn list_api_keys_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let Some(username) = authed_username(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        );
    };
    let store = state.accounts.read().await;
    let keys: Vec<serde_json::Value> = store
        .find(&username)
        .map(|a| {
            a.api_keys
                .iter()
                .map(|k| serde_json::json!({ "id": k.id, "label": k.label, "createdAt": k.created_at }))
                .collect()
        })
        .unwrap_or_default();
    (
        StatusCode::OK,
        axum::Json(serde_json::json!({ "keys": keys })),
    )
}

pub(crate) async fn delete_api_key_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let Some(username) = authed_username(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        );
    };
    let mut store = state.accounts.write().await;
    let mut candidate = store.clone();
    match candidate.remove_api_key(&username, &id) {
        Ok(true) => {
            if let Err(error) = persist_accounts(&state, &candidate) {
                tracing::error!(%error, "failed to persist API key removal");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({ "error": "could not persist key removal" })),
                );
            }
            *store = candidate;
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "deleted": id })),
            )
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "key not found" })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

#[cfg(test)]
mod login_limit_tests {
    use super::*;
    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{header, Request},
        routing::post,
        Router,
    };
    use std::net::SocketAddr;
    use tower::ServiceExt;

    const PASSWORD: &str = "secreta-de-verdad";

    /// A state whose only interesting part is an admin account, with the
    /// throttle window shrunk so a test can out-wait it instead of sleeping
    /// five minutes.
    fn state(worktrees: &std::path::Path, window: std::time::Duration) -> Arc<AppState> {
        let state = crate::project_root_tests::test_state_with_worktrees_dir(worktrees);
        let mut store = blazer_common::accounts::AccountStore::default();
        store.create_admin("ana", PASSWORD).unwrap();
        let state = AppState {
            accounts: Arc::new(tokio::sync::RwLock::new(store)),
            login_limit: Arc::new(crate::login_limit::LoginLimiter::with_limits(5, window)),
            ..state
        };
        Arc::new(state)
    }

    fn app(state: Arc<AppState>) -> Router {
        Router::new()
            .route("/api/auth/login", post(auth_login_handler))
            .with_state(state)
    }

    async fn login(app: &Router, ip: &str, password: &str) -> (StatusCode, Option<u64>) {
        let body = serde_json::json!({ "username": "ana", "password": password }).to_string();
        let mut request = Request::post("/api/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(format!("{ip}:40404").parse::<SocketAddr>().unwrap()));
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let retry = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        (status, retry)
    }

    /// The sixth failure in a row is turned away, and the answer says how long
    /// to wait. Five wrong passwords in five minutes was the whole dictionary.
    #[tokio::test]
    async fn the_sixth_failure_in_a_row_gets_429_with_a_wait() {
        let worktrees = tempfile::tempdir().unwrap();
        let app = app(state(worktrees.path(), std::time::Duration::from_secs(60)));
        for attempt in 1..=5 {
            let (status, _) = login(&app, "203.0.113.7", "wrong").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
        }
        let (status, retry) = login(&app, "203.0.113.7", "wrong").await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(
            retry.is_some_and(|secs| (1..=60).contains(&secs)),
            "429 must say how long to wait: {retry:?}"
        );
    }

    /// While an address is shut out the password is not even looked at, so a
    /// correct one is not a way around the wait.
    #[tokio::test]
    async fn a_correct_password_waits_out_the_lockout_and_then_gets_in() {
        let worktrees = tempfile::tempdir().unwrap();
        let window = std::time::Duration::from_millis(300);
        let state = state(worktrees.path(), window);
        // The five failures are seeded rather than typed out: five round trips
        // through the account store take longer than the shrunken window, so
        // the last one would age out before the check.
        let client = "203.0.113.7".parse().unwrap();
        for _ in 0..5 {
            state.login_limit.record_failure(client);
        }
        let app = app(Arc::clone(&state));
        let (locked, _) = login(&app, "203.0.113.7", PASSWORD).await;
        assert_eq!(
            locked,
            StatusCode::TOO_MANY_REQUESTS,
            "the right password must not skip the wait"
        );
        tokio::time::sleep(window + std::time::Duration::from_millis(200)).await;
        let (status, _) = login(&app, "203.0.113.7", PASSWORD).await;
        assert_eq!(status, StatusCode::OK, "after waiting, the door opens");
    }

    /// One noisy address must not lock the door for everybody else.
    #[tokio::test]
    async fn another_address_can_still_log_in() {
        let worktrees = tempfile::tempdir().unwrap();
        let app = app(state(worktrees.path(), std::time::Duration::from_secs(60)));
        for _ in 0..6 {
            let _ = login(&app, "203.0.113.7", "wrong").await;
        }
        let (status, _) = login(&app, "198.51.100.2", PASSWORD).await;
        assert_eq!(status, StatusCode::OK);
    }
}
