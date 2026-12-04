//! ChatGPT account linking, server side.
//!
//! Three endpoints over the flow in `blazer_common::chatgpt_oauth`. The server
//! owns the polling loop because polling needs the `device_auth_id` and
//! produces the token, and neither of those should leave this process: clients
//! only display a code and ask "is it linked yet?".
//!
//! That split is what makes a client disconnect harmless. Close the browser tab
//! halfway through approving and the login carries on; reopen it and the same
//! pending flow is still there. If the browser did the polling, closing the tab
//! would abort a login the user had already half-completed.
//!
//! Why device code and not the redirect flow: the callback URI is fixed at
//! `http://localhost:1455/auth/callback` because the issuer's allow-list holds
//! that exact string, and `localhost` is whichever machine runs the *browser*.
//! For a server on another box that redirect can never arrive.
//!
//! With `[chatgpt] signin = "official"` (lote 86) neither flow runs here. On
//! the official path the callback must be `127.0.0.1` on the machine with the
//! browser, and the server does not have one; OpenAI's own guide for
//! self-hosted machines says to sign in on the laptop and copy the credential
//! over. That copy is `POST /api/auth/chatgpt/import`, fed by
//! `blazer chatgpt push-login <server>` over the authenticated channel the TUI
//! already uses. The credential arrives with **this** machine's id stamped on
//! it: the tokens travel, the machine does not.

use std::sync::Arc;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use blazer_common::auth::AuthStore;
use blazer_common::chatgpt_oauth as oauth;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::AppState;

/// The credential slot this feature owns.
pub const NAMESPACE: &str = "server";
pub const PROVIDER_ID: &str = "chatgpt";

/// A login the server started and is waiting on.
#[derive(Clone, Debug)]
pub struct PendingLogin {
    /// Opaque handle the issuer gave us for polling. Never sent to a client.
    pub device_auth_id: String,
    /// What the user types at the verification page.
    pub user_code: String,
    pub interval_secs: u64,
    pub started_unix: i64,
}

/// What a client is told about the current state. Deliberately never carries a
/// token: this crosses the network, and a token in a JSON body ends up in
/// somebody's log.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LinkState {
    /// Nothing stored and nothing in flight.
    None,
    /// A login is running; show the code.
    Pending {
        user_code: String,
        verification_uri: String,
        interval_secs: u64,
    },
    Linked,
    /// This server has no credential and cannot get one by itself: on the
    /// official path the sign-in happens where the browser is. The surfaces
    /// show how to push it (`blazer chatgpt push-login <server>`).
    NeedsPush,
    /// The flow ran out its 15-minute window without approval.
    Expired,
    Error {
        message: String,
    },
}

/// Where the user goes to type the code.
/// Where the user types the code.
///
/// `auth.openai.com/codex/device`, which 302s to the real authorize page — NOT
/// `chatgpt.com/device`, which answers **403** and, followed by hand, just
/// lands you in the ordinary ChatGPT chat. That was the value here until
/// 2026-09-12: the login worked and the instructions sent you nowhere.
pub const VERIFICATION_URI: &str = "https://auth.openai.com/codex/device";

/// In-memory home for the flow in progress.
///
/// Deliberately not persisted. The window is fifteen minutes, restarting the
/// server mid-login costs one click to start again, and writing a half-finished
/// auth handshake to disk is a liability with no matching benefit.
pub type PendingLoginState = Arc<RwLock<Option<PendingLogin>>>;

/// The state a client should be shown, given what is stored and what is in
/// flight.
///
/// Pure so the precedence is testable: a **stored token wins over a pending
/// flow**, because finishing a login while an old one is still recorded should
/// report the truth (linked) rather than leaving the modal spinning at a code
/// nobody needs to type any more.
pub fn link_state(
    stored: Option<&blazer_common::auth::StoredCredential>,
    pending: Option<&PendingLogin>,
    now_unix: i64,
) -> LinkState {
    if stored.is_some() {
        return LinkState::Linked;
    }
    let Some(pending) = pending else {
        return LinkState::None;
    };
    if now_unix - pending.started_unix > oauth::DEVICE_CODE_MAX_WAIT_SECS as i64 {
        return LinkState::Expired;
    }
    LinkState::Pending {
        user_code: pending.user_code.clone(),
        verification_uri: VERIFICATION_URI.to_string(),
        interval_secs: pending.interval_secs,
    }
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

fn load_store() -> AuthStore {
    AuthStore::load().unwrap_or_default()
}

/// `POST /api/auth/chatgpt/start`
///
/// Returns the existing flow rather than starting a second one: two live device
/// codes for one account means the user types the one the modal happens to show
/// and the server waits on the other.
pub async fn start_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    // Official path: nothing to start here. Answering with the device flow
    // would give a code the person would find out is useless only after typing
    // it — the flow they need is the one that pushes a token from their laptop.
    if state.config.chatgpt_sign_in() == oauth::SignInMethod::Official {
        return (StatusCode::OK, Json(LinkState::NeedsPush));
    }

    let existing = state.chatgpt_login.read().await.clone();
    if let Some(pending) = existing {
        if now_unix() - pending.started_unix <= oauth::DEVICE_CODE_MAX_WAIT_SECS as i64 {
            return (
                StatusCode::OK,
                Json(link_state(None, Some(&pending), now_unix())),
            );
        }
    }

    let http = reqwest::Client::new();
    let issuer = oauth::DEFAULT_ISSUER;
    match oauth::start_device_login(&http, issuer).await {
        Ok(started) => {
            let pending = PendingLogin {
                device_auth_id: started.device_auth_id.clone(),
                user_code: started.user_code.clone(),
                interval_secs: started.poll_interval_secs(),
                started_unix: now_unix(),
            };
            *state.chatgpt_login.write().await = Some(pending.clone());
            spawn_poller(state.clone(), pending.clone());
            (
                StatusCode::OK,
                Json(link_state(None, Some(&pending), now_unix())),
            )
        }
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            Json(LinkState::Error {
                message: error.to_string(),
            }),
        ),
    }
}

/// `GET /api/auth/chatgpt/status`
pub async fn status_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let store = load_store();
    let sign_in = state.config.chatgpt_sign_in();
    // A credential of the other path is not a linked account here: it cannot
    // be renewed with this path's client id, so showing it as linked would
    // promise a session that dies at the first hour.
    let stored = store.get_oauth_token(NAMESPACE, PROVIDER_ID).filter(|credential| {
        oauth::credential_signin(credential) == sign_in
    });
    if stored.is_some() {
        return (StatusCode::OK, Json(LinkState::Linked));
    }
    if sign_in == oauth::SignInMethod::Official {
        return (StatusCode::OK, Json(LinkState::NeedsPush));
    }
    let pending = state.chatgpt_login.read().await.clone();
    (
        StatusCode::OK,
        Json(link_state(stored, pending.as_ref(), now_unix())),
    )
}

/// `DELETE /api/auth/chatgpt` — unlink.
pub async fn unlink_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut store = load_store();
    store.remove(NAMESPACE, PROVIDER_ID);
    let saved = store.save();
    // Any flow in progress goes too: leaving one running after an unlink would
    // re-link the account a few seconds later on its own.
    *state.chatgpt_login.write().await = None;
    match saved {
        Ok(_) => (StatusCode::OK, Json(LinkState::None)),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(LinkState::Error {
                message: error.to_string(),
            }),
        ),
    }
}

/// What `blazer chatgpt push-login` sends: a credential minted on a machine
/// that has a browser.
///
/// No host id: the machine that ends up spending it is this one, so the server
/// stamps its own. No `signin` either — this endpoint only accepts the official
/// path's tokens, and saying so twice would be a second place to get it wrong.
#[derive(Debug, Deserialize)]
pub struct ImportedCredential {
    access: String,
    #[serde(default)]
    refresh: Option<String>,
    #[serde(default)]
    expires: Option<u64>,
    #[serde(default)]
    account_id: Option<String>,
    /// The id OpenAI issued during dynamic registration. Without it the token
    /// cannot be renewed, which turns a 30-day login into a one-hour one.
    #[serde(default)]
    client_id: Option<String>,
}

/// Refuse an import that would store a credential that cannot be renewed.
///
/// Split out so the rule is testable without an `AppState`: everything it says
/// is about the payload.
fn validate_import(payload: &ImportedCredential) -> Result<(), String> {
    if payload.access.trim().is_empty() {
        // Two languages in one string, like the notices in `chatgpt_oauth`: the
        // web shows this verbatim and so does `blazer chatgpt push-login`.
        return Err(
            "La credencial no trae token de acceso. / The credential carries no access token."
                .into(),
        );
    }
    let issued = payload
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty() && *id != oauth::DYNAMIC_CLIENT_ID);
    if issued.is_none() {
        return Err(
            "La credencial no lleva el identificador de cliente que emitió OpenAI, así que aquí no se podría renovar. / The credential carries no client id issued by OpenAI, so it could not be renewed here."
                .into(),
        );
    }
    if payload
        .refresh
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .is_none()
    {
        return Err(
            "La credencial no lleva token de renovación. / The credential carries no refresh token."
                .into(),
        );
    }
    Ok(())
}

/// `POST /api/auth/chatgpt/import`
///
/// The server's half of OpenAI's «Self-hosted VMs» case: the login happened on
/// a machine with a browser on the official path, and the tokens are copied
/// here over the authenticated channel the TUI already holds. This machine's
/// own id replaced the laptop's before anything is stored, so the account sees
/// two machines and each renewal speaks for itself.
pub async fn import_handler(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<ImportedCredential>,
) -> impl IntoResponse {
    if let Err(message) = validate_import(&payload) {
        return (
            StatusCode::BAD_REQUEST,
            Json(LinkState::Error { message }),
        );
    }
    let credential = blazer_common::auth::StoredCredential::OAuthToken {
        access: payload.access.trim().to_string(),
        refresh: payload.refresh.map(|token| token.trim().to_string()),
        expires: payload.expires,
        account_id: payload.account_id.map(|id| id.trim().to_string()),
        signin: Some(oauth::SignInMethod::Official.as_str().to_string()),
        client_id: payload.client_id.map(|id| id.trim().to_string()),
        host_id: Some(oauth::agent_host_id()),
    };

    let mut store = load_store();
    store.set_oauth_token(NAMESPACE, PROVIDER_ID, credential);
    match store.save() {
        Ok(path) => tracing::info!(
            target: "blazer::auth",
            path = %path.display(),
            "ChatGPT account imported from another machine"
        ),
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(LinkState::Error {
                    message: error.to_string(),
                }),
            )
        }
    }
    register_subscription_provider(&state).await;
    // An import finishes any device flow that was waiting: the account is
    // linked, and leaving a poller running would re-link it a few seconds later.
    *state.chatgpt_login.write().await = None;
    (StatusCode::OK, Json(LinkState::Linked))
}

/// Poll until approved, refused, or the window closes.
///
/// Detached on purpose — see the module docs: the client's connection is not
/// what keeps a login alive.
/// Make the freshly linked account selectable as a provider.
///
/// Storing the token is not the whole job. Until this ran, linking from the web
/// reported success and left nothing to choose: the credential sat in
/// `auth.json` while `providers.json` had no `chatgpt` entry, so no route could
/// ever resolve to it. Linking an account IS adding a provider — the only thing
/// that differs is how it proves who it is.
///
/// The endpoint and wire format are not passed here: `to_provider_config_for`
/// overwrites both for this id, because they are first-party facts rather than
/// settings. Registering it is what puts the id on the map.
async fn register_subscription_provider(state: &Arc<AppState>) {
    if state
        .backend
        .provider_handle_for("chatgpt", None)
        .await
        .is_ok()
    {
        // Already registered — a re-link of the same account. The token just
        // changed underneath it, and `ensure_chatgpt_credential_fresh` picks
        // that up on the next turn.
        return;
    }

    // The endpoint this server will actually call, which depends on the path
    // its credential was issued by (`to_provider_config_for` overwrites it too,
    // but a provider registered with the other path's address is a lie in
    // `/api/backend` and in the web's provider list).
    let endpoint = match state.config.chatgpt_sign_in() {
        oauth::SignInMethod::Codex => oauth::SUBSCRIPTION_ENDPOINT,
        oauth::SignInMethod::Official => oauth::OFFICIAL_RESPONSES_ENDPOINT,
    };
    let request = crate::backend::AddProviderRequest {
        id: "chatgpt".into(),
        label: Some("ChatGPT (suscripción)".into()),
        provider: Some("responses".into()),
        source: None,
        base_url: Some(endpoint.to_string()),
        model_name: Some(oauth::DEFAULT_SUBSCRIPTION_MODEL.to_string()),
        // Neither: the credential is an OAuth token resolved from the store per
        // request. A key or an env var written here would be a second, staler
        // source for the same secret.
        api_key: None,
        api_key_env: None,
        vision_supported: None,
        // The catalogue knows the subscription's models; nothing to declare.
        input_modalities: None,
    };

    match state.backend.add_provider(request).await {
        Ok(_) => tracing::info!(
            target: "blazer::auth",
            "ChatGPT subscription registered as a provider"
        ),
        // The account is linked either way; say what is missing rather than
        // failing the login that already succeeded.
        Err(error) => tracing::error!(
            target: "blazer::auth",
            %error,
            "ChatGPT linked but the provider could not be registered — add it by hand"
        ),
    }
}

fn spawn_poller(state: Arc<AppState>, pending: PendingLogin) {
    tokio::spawn(async move {
        let http = reqwest::Client::new();
        let issuer = oauth::DEFAULT_ISSUER;
        let deadline = pending.started_unix + oauth::DEVICE_CODE_MAX_WAIT_SECS as i64;

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(pending.interval_secs)).await;

            // Someone unlinked, or started a different flow, while this one ran.
            let still_current = state
                .chatgpt_login
                .read()
                .await
                .as_ref()
                .is_some_and(|current| current.device_auth_id == pending.device_auth_id);
            if !still_current {
                return;
            }
            if now_unix() > deadline {
                tracing::info!(target: "blazer::auth", "ChatGPT device login expired unapproved");
                return;
            }

            match oauth::poll_device_login(
                &http,
                issuer,
                &pending.device_auth_id,
                // Required by the endpoint: polling without it never reports
                // approval, so the login sits "waiting" until it times out on
                // a code the user already typed in.
                &pending.user_code,
                now_unix(),
            )
            .await
            {
                Ok(oauth::DevicePoll::Pending) => continue,
                Ok(oauth::DevicePoll::Approved(tokens)) => {
                    let mut store = load_store();
                    store.set_oauth_token(NAMESPACE, PROVIDER_ID, tokens.to_credential());
                    match store.save() {
                        Ok(path) => tracing::info!(
                            target: "blazer::auth",
                            path = %path.display(),
                            "ChatGPT account linked"
                        ),
                        // The login succeeded and the token is gone. Say so
                        // loudly: silence here looks exactly like "still
                        // waiting" from the modal.
                        Err(error) => tracing::error!(
                            target: "blazer::auth",
                            %error,
                            "ChatGPT linked but the credential could not be saved"
                        ),
                    }
                    register_subscription_provider(&state).await;
                    *state.chatgpt_login.write().await = None;
                    return;
                }
                Err(error) => {
                    tracing::warn!(target: "blazer::auth", %error, "ChatGPT device login failed");
                    *state.chatgpt_login.write().await = None;
                    return;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::auth::StoredCredential;

    fn pending_at(started: i64) -> PendingLogin {
        PendingLogin {
            device_auth_id: "dev-1".into(),
            user_code: "FJKT-Q9W2".into(),
            interval_secs: 5,
            started_unix: started,
        }
    }

    #[test]
    fn nothing_stored_and_nothing_running_is_none() {
        assert_eq!(link_state(None, None, 1_000), LinkState::None);
    }

    #[test]
    fn a_running_flow_reports_the_code_to_type() {
        match link_state(None, Some(&pending_at(1_000)), 1_010) {
            LinkState::Pending { user_code, .. } => assert_eq!(user_code, "FJKT-Q9W2"),
            other => panic!("expected Pending, got {other:?}"),
        }
    }

    #[test]
    fn a_stored_token_wins_over_a_flow_still_on_the_books() {
        // Otherwise the modal keeps showing a code nobody needs to type any
        // more, while the account is already linked.
        let stored = StoredCredential::OAuthToken {
            access: "at".into(),
            refresh: None,
            expires: None,
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        assert_eq!(
            link_state(Some(&stored), Some(&pending_at(1_000)), 1_010),
            LinkState::Linked
        );
    }

    #[test]
    fn a_flow_past_its_window_is_expired_not_pending() {
        let started = 1_000;
        let past = started + oauth::DEVICE_CODE_MAX_WAIT_SECS as i64 + 1;
        assert_eq!(
            link_state(None, Some(&pending_at(started)), past),
            LinkState::Expired
        );
    }

    fn imported(client_id: Option<&str>, refresh: Option<&str>) -> ImportedCredential {
        ImportedCredential {
            access: "at-1".into(),
            refresh: refresh.map(str::to_string),
            expires: Some(9_000_000_000),
            account_id: Some("acct-1".into()),
            client_id: client_id.map(str::to_string),
        }
    }

    #[test]
    fn an_import_that_could_not_be_renewed_is_refused() {
        // A token without the issued client id or without a refresh token is a
        // login that works for an hour and then dies, with nothing on this
        // machine able to fix it. Refusing it here is the only place the person
        // still has the laptop in front of them.
        assert!(validate_import(&imported(Some("oaiapp_abc123"), Some("rt-1"))).is_ok());
        assert!(validate_import(&imported(None, Some("rt-1"))).is_err());
        assert!(validate_import(&imported(Some(oauth::DYNAMIC_CLIENT_ID), Some("rt-1"))).is_err());
        assert!(validate_import(&imported(Some("oaiapp_abc123"), None)).is_err());
        let mut empty = imported(Some("oaiapp_abc123"), Some("rt-1"));
        empty.access = "   ".into();
        assert!(validate_import(&empty).is_err());
    }

    #[test]
    fn a_server_without_a_credential_on_the_official_path_says_push() {
        // The state the web renders as "run this on your laptop". It exists
        // because a browser on this machine cannot deliver a `127.0.0.1`
        // callback to another one.
        match (LinkState::NeedsPush, LinkState::None) {
            (push, none) => {
                assert_ne!(push, none);
                let json = serde_json::to_string(&push).unwrap();
                assert!(json.contains("needs_push"), "{json}");
            }
        }
    }

    #[test]
    fn no_state_a_client_sees_can_contain_a_token() {
        // This shape crosses the network. `device_auth_id` is not in it either:
        // it is the handle for polling, and polling is the server's job.
        let stored = StoredCredential::OAuthToken {
            access: "at-secret".into(),
            refresh: Some("rt-secret".into()),
            expires: None,
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        for state in [
            link_state(Some(&stored), None, 1_000),
            link_state(None, Some(&pending_at(1_000)), 1_010),
            link_state(None, None, 1_000),
        ] {
            let json = serde_json::to_string(&state).unwrap();
            assert!(!json.contains("at-secret"), "leaked access token: {json}");
            assert!(!json.contains("rt-secret"), "leaked refresh token: {json}");
            assert!(!json.contains("dev-1"), "leaked the polling handle: {json}");
        }
    }
}
