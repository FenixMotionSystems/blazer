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
//! For a server on another box that redirect can never arrive. See
//! `docs/specs/2026-08-15-chatgpt-oauth-wiring-design.md` §1.

use std::sync::Arc;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use blazer_common::auth::AuthStore;
use blazer_common::chatgpt_oauth as oauth;
use serde::Serialize;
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
    let stored = store.get_oauth_token(NAMESPACE, PROVIDER_ID);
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

    let request = crate::backend::AddProviderRequest {
        id: "chatgpt".into(),
        label: Some("ChatGPT (suscripción)".into()),
        provider: Some("responses".into()),
        source: None,
        base_url: Some(oauth::SUBSCRIPTION_ENDPOINT.to_string()),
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

    #[test]
    fn no_state_a_client_sees_can_contain_a_token() {
        // This shape crosses the network. `device_auth_id` is not in it either:
        // it is the handle for polling, and polling is the server's job.
        let stored = StoredCredential::OAuthToken {
            access: "at-secret".into(),
            refresh: Some("rt-secret".into()),
            expires: None,
            account_id: None,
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
