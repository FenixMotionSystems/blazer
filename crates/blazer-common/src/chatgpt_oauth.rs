//! ChatGPT sign-in (OAuth 2.0 + PKCE) for the Responses API.
//!
//! Reaching GPT-5-class models on a ChatGPT subscription means using the same
//! flow the official Codex CLI uses. OpenAI publishes it: the CLI is open
//! source (Apache-2.0) and documents subscription sign-in as an intended path,
//! so the constants below are theirs, not reverse-engineered.
//!
//! Adapted from `codex-rs/login` in openai/codex (Apache-2.0).
//!
//! The flow: generate a PKCE pair, open the browser at the issuer's authorize
//! endpoint pointing back at a loopback listener, exchange the returned code
//! for tokens, and refresh them before they expire. The verifier never leaves
//! the machine, so an intercepted redirect is useless on its own.

use anyhow::{anyhow, Result};
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// OpenAI's public client id for the Codex CLI. A public OAuth client has no
/// secret by design — PKCE is what proves the exchange belongs to whoever
/// started it.
pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const DEFAULT_ISSUER: &str = "https://auth.openai.com";
/// Fixed because the issuer's redirect allow-list contains this exact URI:
/// another port simply gets rejected.
pub const CALLBACK_PORT: u16 = 1455;
pub const CALLBACK_PATH: &str = "/auth/callback";

/// Refresh this far before expiry rather than on it, so a long turn doesn't die
/// mid-stream holding a token that expired while it ran.
pub const REFRESH_SKEW_SECS: i64 = 300;

#[derive(Debug, Clone)]
pub struct PkceCodes {
    pub code_verifier: String,
    pub code_challenge: String,
}

/// RFC 7636 S256 pair: a random verifier, and its SHA-256 as the challenge.
pub fn generate_pkce() -> PkceCodes {
    let mut bytes = [0u8; 64];
    rand::rng().fill_bytes(&mut bytes);
    let code_verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let digest = Sha256::digest(code_verifier.as_bytes());
    let code_challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    PkceCodes {
        code_verifier,
        code_challenge,
    }
}

pub fn redirect_uri() -> String {
    format!("http://localhost:{CALLBACK_PORT}{CALLBACK_PATH}")
}

/// The URL to open in a browser to start sign-in.
pub fn build_authorize_url(issuer: &str, pkce: &PkceCodes, state: &str) -> String {
    let query = [
        ("response_type", "code"),
        ("client_id", CLIENT_ID),
        ("redirect_uri", &redirect_uri()),
        // `offline_access` is what yields a refresh token; without it the
        // session dies at the first expiry and the user has to sign in again.
        ("scope", "openid profile email offline_access"),
        ("code_challenge", &pkce.code_challenge),
        ("code_challenge_method", "S256"),
        ("id_token_add_organizations", "true"),
        ("state", state),
    ];
    let qs = query
        .iter()
        .map(|(key, value)| format!("{key}={}", urlencoding::encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{}/oauth/authorize?{qs}", issuer.trim_end_matches('/'))
}

pub fn token_endpoint(issuer: &str) -> String {
    format!("{}/oauth/token", issuer.trim_end_matches('/'))
}

/// Tokens as the issuer returns them.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    /// Lifetime in seconds. Absent on some refresh responses.
    #[serde(default)]
    pub expires_in: Option<i64>,
}

/// Stored credential: the tokens plus the absolute instant the access token
/// stops being valid, so expiry survives a restart (a relative `expires_in`
/// would not).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unix seconds. `None` when the issuer didn't say, in which case the token
    /// is treated as always needing a refresh attempt before use.
    pub expires_at: Option<i64>,
}

impl StoredTokens {
    pub fn from_response(response: TokenResponse, now_unix: i64) -> Self {
        Self {
            access_token: response.access_token,
            refresh_token: response.refresh_token,
            expires_at: response.expires_in.map(|seconds| now_unix + seconds),
        }
    }

    /// Whether the access token should be refreshed before the next request.
    pub fn needs_refresh(&self, now_unix: i64) -> bool {
        match self.expires_at {
            Some(expires_at) => now_unix + REFRESH_SKEW_SECS >= expires_at,
            // Unknown expiry: refresh if we can, rather than send a token that
            // may already be dead.
            None => self.refresh_token.is_some(),
        }
    }
}

/// Exchange an authorization code for tokens. The verifier proves this is the
/// same client that started the flow.
pub fn exchange_code_form(code: &str, pkce: &PkceCodes) -> Vec<(&'static str, String)> {
    vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", redirect_uri()),
        ("client_id", CLIENT_ID.to_string()),
        ("code_verifier", pkce.code_verifier.clone()),
    ]
}

pub fn refresh_form(refresh_token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh_token.to_string()),
        ("client_id", CLIENT_ID.to_string()),
        ("scope", "openid profile email offline_access".to_string()),
    ]
}

/// Pull the `code` and `state` out of the loopback redirect. Returns an error
/// rather than a code when the issuer redirected with `error=`, so a denied
/// consent screen reports what happened instead of timing out.
pub fn parse_callback_query(query: &str) -> Result<(String, String)> {
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = urlencoding::decode(value)
            .map(|decoded| decoded.into_owned())
            .unwrap_or_else(|_| value.to_string());
        match key {
            "code" => code = Some(value),
            "state" => state = Some(value),
            "error" | "error_description" if error.is_none() => error = Some(value),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(anyhow!("authorization denied: {error}"));
    }
    match (code, state) {
        (Some(code), Some(state)) => Ok((code, state)),
        _ => Err(anyhow!("callback missing code or state")),
    }
}

// ── Device code ──────────────────────────────────────────────────────────────
//
// For hosts with no browser — a server over SSH, a container. Note this is NOT
// RFC 8628: OpenAI runs its own two-endpoint flow (`/deviceauth/usercode` then
// polling `/deviceauth/token`), so the standard `device_code` grant does not
// apply here.

/// How long to keep polling before giving up, matching the Codex CLI.
pub const DEVICE_CODE_MAX_WAIT_SECS: u64 = 15 * 60;
/// Used when the server doesn't send an interval, so a missing field can't turn
/// into a busy loop against the auth server.
pub const DEVICE_CODE_DEFAULT_INTERVAL_SECS: u64 = 5;

pub fn device_usercode_url(issuer: &str) -> String {
    format!("{}/deviceauth/usercode", issuer.trim_end_matches('/'))
}

pub fn device_token_url(issuer: &str) -> String {
    format!("{}/deviceauth/token", issuer.trim_end_matches('/'))
}

/// What the user has to type, and where.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCodeStart {
    pub device_auth_id: String,
    #[serde(alias = "user_code", alias = "usercode")]
    pub user_code: String,
    #[serde(default)]
    pub interval: Option<u64>,
}

impl DeviceCodeStart {
    pub fn poll_interval_secs(&self) -> u64 {
        self.interval
            .filter(|seconds| *seconds > 0)
            .unwrap_or(DEVICE_CODE_DEFAULT_INTERVAL_SECS)
    }
}

/// What to do with a poll response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePollOutcome {
    /// Tokens are ready in the body.
    Ready,
    /// Nobody has approved it yet — wait and ask again.
    Pending,
    /// Anything else is terminal; retrying would just hammer the endpoint.
    Failed,
}

/// Classify a poll by HTTP status. Pending is signalled with 403/404 rather than
/// the RFC's `authorization_pending` error body, so status is all there is to go
/// on — and treating those as failures would end the flow the instant it starts.
pub fn classify_device_poll(status: u16) -> DevicePollOutcome {
    match status {
        200..=299 => DevicePollOutcome::Ready,
        403 | 404 => DevicePollOutcome::Pending,
        _ => DevicePollOutcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_the_sha256_of_the_verifier() {
        let pkce = generate_pkce();
        let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(pkce.code_verifier.as_bytes()));
        assert_eq!(pkce.code_challenge, expected);
        // RFC 7636 requires 43..=128 characters.
        assert!((43..=128).contains(&pkce.code_verifier.len()));
        // Two runs must not collide, or the whole proof is worthless.
        assert_ne!(generate_pkce().code_verifier, pkce.code_verifier);
    }

    #[test]
    fn authorize_url_carries_pkce_and_asks_for_a_refresh_token() {
        let pkce = generate_pkce();
        let url = build_authorize_url(DEFAULT_ISSUER, &pkce, "state-123");
        assert!(url.starts_with("https://auth.openai.com/oauth/authorize?"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(&format!("code_challenge={}", pkce.code_challenge)));
        // Without offline_access there is no refresh token and the session dies
        // at the first expiry.
        assert!(url.contains("offline_access"));
        // The redirect must be the exact allow-listed URI.
        assert!(url.contains(&urlencoding::encode(&redirect_uri()).to_string()));
    }

    #[test]
    fn expiry_is_stored_absolute_so_it_survives_a_restart() {
        let stored = StoredTokens::from_response(
            TokenResponse {
                access_token: "at".into(),
                refresh_token: Some("rt".into()),
                id_token: None,
                expires_in: Some(3600),
            },
            1_000,
        );
        assert_eq!(stored.expires_at, Some(4_600));
        assert!(!stored.needs_refresh(1_000));
        // Refreshed early, not on the deadline, so a long turn can't die
        // mid-stream.
        assert!(stored.needs_refresh(4_600 - REFRESH_SKEW_SECS));
    }

    #[test]
    fn unknown_expiry_refreshes_rather_than_gambling() {
        let refreshable = StoredTokens {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: None,
        };
        assert!(refreshable.needs_refresh(0));
        // Nothing to refresh with: don't claim it needs one.
        let stuck = StoredTokens {
            refresh_token: None,
            ..refreshable
        };
        assert!(!stuck.needs_refresh(0));
    }

    #[test]
    fn callback_reports_denial_instead_of_hanging() {
        let (code, state) = parse_callback_query("code=abc123&state=xyz").unwrap();
        assert_eq!((code.as_str(), state.as_str()), ("abc123", "xyz"));

        let denied = parse_callback_query("error=access_denied&error_description=nope");
        assert!(denied.unwrap_err().to_string().contains("access_denied"));

        assert!(parse_callback_query("state=only").is_err());
    }

    #[test]
    fn device_poll_treats_403_and_404_as_waiting_not_failure() {
        // This flow signals "nobody has approved yet" with 403/404 instead of
        // the RFC's authorization_pending body. Reading those as errors would
        // abort the login the moment it started.
        assert_eq!(classify_device_poll(403), DevicePollOutcome::Pending);
        assert_eq!(classify_device_poll(404), DevicePollOutcome::Pending);
        assert_eq!(classify_device_poll(200), DevicePollOutcome::Ready);
        // Anything else is terminal — retrying just hammers the endpoint.
        assert_eq!(classify_device_poll(400), DevicePollOutcome::Failed);
        assert_eq!(classify_device_poll(500), DevicePollOutcome::Failed);
    }

    #[test]
    fn device_start_parses_the_alias_shapes_and_defaults_the_interval() {
        let parsed: DeviceCodeStart =
            serde_json::from_str(r#"{"device_auth_id":"d1","usercode":"ABCD-1234"}"#).unwrap();
        assert_eq!(parsed.user_code, "ABCD-1234");
        // A missing interval must not become a busy loop against the auth server.
        assert_eq!(parsed.poll_interval_secs(), DEVICE_CODE_DEFAULT_INTERVAL_SECS);

        let explicit: DeviceCodeStart =
            serde_json::from_str(r#"{"device_auth_id":"d1","user_code":"X","interval":9}"#)
                .unwrap();
        assert_eq!(explicit.poll_interval_secs(), 9);

        // Zero would spin just as hard as a missing value.
        let zero: DeviceCodeStart =
            serde_json::from_str(r#"{"device_auth_id":"d1","user_code":"X","interval":0}"#)
                .unwrap();
        assert_eq!(zero.poll_interval_secs(), DEVICE_CODE_DEFAULT_INTERVAL_SECS);
    }

    #[test]
    fn exchange_sends_the_verifier_and_refresh_keeps_the_scope() {
        let pkce = generate_pkce();
        let form = exchange_code_form("the-code", &pkce);
        assert!(form.contains(&("grant_type", "authorization_code".to_string())));
        assert!(form.contains(&("code_verifier", pkce.code_verifier.clone())));

        let refresh = refresh_form("rt");
        assert!(refresh.contains(&("grant_type", "refresh_token".to_string())));
        // Dropping offline_access on refresh loses the next refresh token.
        assert!(refresh
            .iter()
            .any(|(key, value)| *key == "scope" && value.contains("offline_access")));
    }
}
