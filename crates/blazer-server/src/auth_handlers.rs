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
    /// With repositories it is a service key: it launches Coder jobs on them
    /// and does nothing else. Without them, a key of the person's.
    #[serde(default)]
    repos: Option<Vec<String>>,
}

/// The two passwords a change asks for: the one the account has and the one it
/// will have. Named in camelCase because that is what the browser writes.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangePasswordBody {
    current_password: String,
    new_password: String,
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

/// Change the password of the account behind the token, with the current one in
/// the body.
///
/// The token says which account; the current password says the person holding
/// the tab is the one who knows it. The store is written through a clone, so a
/// refused request — or a disk that will not take the write — leaves the
/// account exactly as it was.
pub(crate) async fn auth_change_password_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<ChangePasswordBody>,
) -> impl IntoResponse {
    let Some(username) = authed_username(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        )
            .into_response();
    };
    let mut store = state.accounts.write().await;
    let mut candidate = store.clone();
    match candidate.change_password(&username, &body.current_password, &body.new_password) {
        Ok(()) => {
            if let Err(error) = persist_accounts(&state, &candidate) {
                tracing::error!(%error, "failed to persist the new password");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({ "error": "could not persist the password" })),
                )
                    .into_response();
            }
            *store = candidate;
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "ok": true })),
            )
                .into_response()
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": error.to_string(),
                // The web says this in the reader's language instead of
                // showing the server's English (`PasswordChangeError::code`).
                "code": error.code(),
            })),
        )
            .into_response(),
    }
}

/// Log out: the token in the request stops working, here and on any other
/// device a copy of it reached.
///
/// This used to be the browser forgetting a string (`/api/auth/logout` did not
/// exist), which left a lost phone signed in for the rest of the seven days.
/// The list of revoked tokens is the store's (see `AccountStore::revoke_token`).
pub(crate) async fn auth_logout_handler(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(blazer_common::accounts::bearer_token)
        .map(str::to_string);
    let Some(token) = token else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthenticated" })),
        )
            .into_response();
    };
    let mut store = state.accounts.write().await;
    let mut candidate = store.clone();
    let revoked = candidate.revoke_token(&token);
    // An API key is not a session and this door has nothing to revoke; it is
    // removed from Settings → API keys. Answering OK keeps the client's logout
    // from failing over a credential it did not mint.
    if revoked {
        if let Err(error) = persist_accounts(&state, &candidate) {
            tracing::error!(%error, "failed to persist token revocation");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({ "error": "could not persist the logout" })),
            )
                .into_response();
        }
        *store = candidate;
    }
    (
        StatusCode::OK,
        axum::Json(serde_json::json!({ "ok": true, "revoked": revoked })),
    )
        .into_response()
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
    let created = match body.repos {
        None => candidate.add_api_key(&username, &label),
        Some(repos) => {
            let repos: Vec<String> = repos.iter().map(|repo| repo.trim().to_string()).collect();
            if repos.is_empty() || !repos.iter().all(|repo| crate::coder_api::is_repo_pattern(repo)) {
                return (
                    StatusCode::BAD_REQUEST,
                    axum::Json(serde_json::json!({ "error": "repos: owner/name or owner/*" })),
                );
            }
            candidate.add_service_key(&username, &label, repos)
        }
    };
    match created {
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
    let mut keys: Vec<serde_json::Value> = store
        .find(&username)
        .map(|a| {
            a.api_keys
                .iter()
                .map(|k| {
                    serde_json::json!({
                        "id": k.id,
                        "label": k.label,
                        "createdAt": k.created_at,
                        "lastUsedAt": store.uses.last(&k.id),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    keys.extend(store.service_keys.iter().filter(|record| record.username == username).map(|record| {
        serde_json::json!({
            "id": record.key.id,
            "label": record.key.label,
            "createdAt": record.key.created_at,
            "lastUsedAt": store.uses.last(&record.key.id),
            "repos": record.repos,
        })
    }));
    (
        StatusCode::OK,
        axum::Json(serde_json::json!({ "keys": keys, "usesSince": store.uses.since() })),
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
    let removed = candidate
        .remove_api_key(&username, &id)
        .map(|removed| removed || candidate.remove_service_key(&username, &id));
    match removed {
        Ok(true) => {
            if let Err(error) = persist_accounts(&state, &candidate) {
                tracing::error!(%error, "failed to persist API key removal");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({ "error": "could not persist key removal" })),
                );
            }
            *store = candidate;
            store.uses.forget(&id);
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

#[cfg(test)]
mod change_password_tests {
    use super::*;
    use axum::{
        body::Body,
        http::{header, Request},
        routing::post,
        Router,
    };
    use tower::ServiceExt;

    const PASSWORD: &str = "secreta-de-verdad";
    const NEW_PASSWORD: &str = "otra-de-verdad";

    fn state(worktrees: &std::path::Path) -> Arc<AppState> {
        let state = crate::project_root_tests::test_state_with_worktrees_dir(worktrees);
        let mut store = blazer_common::accounts::AccountStore::default();
        store.create_admin("ana", PASSWORD).unwrap();
        let state = AppState {
            accounts: Arc::new(tokio::sync::RwLock::new(store)),
            ..state
        };
        Arc::new(state)
    }

    fn app(state: Arc<AppState>) -> Router {
        Router::new()
            .route("/api/auth/password", post(auth_change_password_handler))
            .with_state(state)
    }

    async fn token(state: &Arc<AppState>, password: &str) -> String {
        state
            .accounts
            .read()
            .await
            .login("ana", password)
            .expect("the account opens")
            .0
    }

    async fn change(
        app: &Router,
        token: &str,
        current: &str,
        new: &str,
    ) -> (StatusCode, Option<String>) {
        let body = serde_json::json!({ "currentPassword": current, "newPassword": new }).to_string();
        let request = Request::post("/api/auth/password")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(body))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let code = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|body| body.get("code").and_then(|c| c.as_str()).map(str::to_string));
        (status, code)
    }

    /// The door asks for the current password, and answering it wrong changes
    /// nothing: the old password still opens the account.
    #[tokio::test]
    async fn the_current_password_is_required() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = state(worktrees.path());
        let app = app(Arc::clone(&state));
        let token = token(&state, PASSWORD).await;

        let (status, code) = change(&app, &token, "no-es-esta", NEW_PASSWORD).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(code.as_deref(), Some("wrong_current_password"));
        assert!(
            state
                .accounts
                .read()
                .await
                .login("ana", PASSWORD)
                .is_some(),
            "a refused change must leave the old password working"
        );
    }

    /// The same eight characters the setup door asks for.
    #[tokio::test]
    async fn the_new_password_keeps_the_eight_characters() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = state(worktrees.path());
        let app = app(Arc::clone(&state));
        let token = token(&state, PASSWORD).await;

        let (status, code) = change(&app, &token, PASSWORD, "corta").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(code.as_deref(), Some("password_too_short"));
    }

    /// With the current one, the new one takes — on disk too, so the next start
    /// of the server opens with it.
    #[tokio::test]
    async fn the_new_password_is_what_the_store_holds_afterwards() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = state(worktrees.path());
        let app = app(Arc::clone(&state));
        let token = token(&state, PASSWORD).await;

        let (status, code) = change(&app, &token, PASSWORD, NEW_PASSWORD).await;
        assert_eq!(status, StatusCode::OK, "code {code:?}");
        let store = state.accounts.read().await;
        assert!(store.login("ana", NEW_PASSWORD).is_some());
        assert!(store.login("ana", PASSWORD).is_none());
        let on_disk = blazer_common::accounts::AccountStore::load_from_path(&state.accounts_path)
            .expect("the store is readable");
        assert!(
            on_disk.login("ana", NEW_PASSWORD).is_some(),
            "the change has to survive a restart"
        );
    }
}

#[cfg(test)]
mod logout_tests {
    use super::*;
    use axum::{
        body::Body,
        http::{header, Request},
        routing::{get, post},
        Router,
    };
    use tower::ServiceExt;

    const PASSWORD: &str = "secreta-de-verdad";

    fn state(worktrees: &std::path::Path) -> Arc<AppState> {
        let state = crate::project_root_tests::test_state_with_worktrees_dir(worktrees);
        let mut store = blazer_common::accounts::AccountStore::default();
        store.create_admin("ana", PASSWORD).unwrap();
        let state = AppState {
            accounts: Arc::new(tokio::sync::RwLock::new(store)),
            ..state
        };
        Arc::new(state)
    }

    /// The real shape: the middleware in front of the handlers, so the test
    /// answers whether a logged-out token gets past `require_token`.
    fn app(state: Arc<AppState>) -> Router {
        Router::new()
            .route("/api/auth/me", get(auth_me_handler))
            .route("/api/auth/logout", post(auth_logout_handler))
            .route_layer(axum::middleware::from_fn_with_state(
                Arc::clone(&state.accounts),
                crate::api_auth::require_token,
            ))
            .with_state(state)
    }

    async fn call(app: &Router, method: &str, path: &str, token: &str) -> StatusCode {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap().status()
    }

    /// Signing out reaches the store: the same token is refused on the next
    /// request, which is what a phone left behind needed.
    #[tokio::test]
    async fn logging_out_stops_the_token_from_working() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = state(worktrees.path());
        let app = app(Arc::clone(&state));
        let (token, _) = state
            .accounts
            .read()
            .await
            .login("ana", PASSWORD)
            .expect("the account opens");

        assert_eq!(
            call(&app, "GET", "/api/auth/me", &token).await,
            StatusCode::OK
        );
        assert_eq!(
            call(&app, "POST", "/api/auth/logout", &token).await,
            StatusCode::OK
        );
        assert_eq!(
            call(&app, "GET", "/api/auth/me", &token).await,
            StatusCode::UNAUTHORIZED,
            "a logged-out token is no longer a way in"
        );
        // Not just in memory: the record is on disk, so a restart keeps it out.
        let on_disk = blazer_common::accounts::AccountStore::load_from_path(&state.accounts_path)
            .expect("the store is readable");
        assert!(on_disk.authenticate(&token).is_none());
    }

    /// An API key is not a session. Logging out with one answers OK — the tab
    /// asked to leave — and does not pretend it revoked anything.
    #[tokio::test]
    async fn an_api_key_is_not_a_session_to_revoke() {
        let worktrees = tempfile::tempdir().unwrap();
        let state = state(worktrees.path());
        let app = app(Arc::clone(&state));
        let key = state
            .accounts
            .write()
            .await
            .add_api_key("ana", "laptop")
            .expect("a key is minted");

        assert_eq!(
            call(&app, "POST", "/api/auth/logout", &key).await,
            StatusCode::OK
        );
        assert!(
            state.accounts.read().await.authenticate(&key).is_some(),
            "an API key is revoked from Settings, not by logging out"
        );
    }
}
