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
    axum::Json(body): axum::Json<CredentialsBody>,
) -> impl IntoResponse {
    let store = state.accounts.read().await;
    match store.login(&body.username, &body.password) {
        Some((token, exp)) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "token": token, "expiresAt": exp })),
        ),
        None => (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "invalid username or password" })),
        ),
    }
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
