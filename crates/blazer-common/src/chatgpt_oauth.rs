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

/// What a person reads when the subscription's token is gone and cannot be
/// renewed: the account has to be linked again.
///
/// Two languages in one string, like the rest of what the core and the server
/// write: neither the TUI nor the web translates, they show it. Written here
/// because the sentence belongs to whoever owns the credential, and because
/// both surfaces have to say the same thing — the TUI's model selector shows it
/// as the refresh error and the web shows it in the providers panel.
pub const SESSION_EXPIRED_NOTICE: &str = "La sesión de ChatGPT ha caducado: vuelve a \
     vincularla desde Ajustes → Proveedores. / Your ChatGPT session has expired: link it \
     again from Settings → Providers.";

// ── Which path a credential belongs to ───────────────────────────────────────
//
// Two sign-in paths reach the same models and neither may spend the other's
// credential: a token issued by Codex's client id is renewed with Codex's
// client id, and one issued by dynamic registration is renewed with the client
// id the issuer handed back. Using one with the other's client id answers
// `invalid_grant`, which reads like "your session died" and is not.

/// Which sign-in path a ChatGPT credential was obtained through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignInMethod {
    /// The Codex CLI's flow: its public client id, its fixed `localhost:1455`
    /// callback, its `/backend-api/codex` endpoint. Hidden behind
    /// `[chatgpt] signin = "codex"`.
    Codex,
    /// «Sign in with ChatGPT» with plan usage: dynamic registration, our own
    /// issued client id, a loopback callback on any free port, `api.openai.com`.
    Official,
}

/// What `[chatgpt] signin` falls back to when nobody wrote it and no
/// credential has an opinion.
///
/// The official path is the one OpenAI documents for a client that is not
/// theirs, so it is what a fresh install starts on: presenting Codex's client
/// id is a machine's own decision, written as `[chatgpt] signin = "codex"`, not
/// something anyone is given by default (lot 197, decision 9).
///
/// Nothing else changes with it: an existing Codex credential still resolves to
/// the Codex path (see [`resolve_sign_in`]), so nobody's working session breaks.
pub const DEFAULT_SIGN_IN: SignInMethod = SignInMethod::Official;

impl SignInMethod {
    /// Read the value of `[chatgpt] signin`. `None` for anything else, so a
    /// typo falls back to the resolution below instead of guessing.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "codex" => Some(Self::Codex),
            "official" => Some(Self::Official),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Official => "official",
        }
    }
}

/// The path to use: what the file says, else what the stored credential says,
/// else [`DEFAULT_SIGN_IN`].
///
/// The credential wins over the default on purpose. A Codex token sitting in
/// `auth.json` is a login that can only be renewed with Codex's client id, so
/// resolving it to the official path would ask that machine to sign in again
/// for nothing. What the file says wins over everything: a person who wrote
/// `signin = "codex"` asked for that path, and a person who wrote `official`
/// with a Codex token stored asked for it too — the surfaces then offer to link
/// again instead of spending a token the path cannot renew.
pub fn resolve_sign_in(
    configured: Option<SignInMethod>,
    has_codex_credential: bool,
    has_official_credential: bool,
) -> SignInMethod {
    if let Some(method) = configured {
        return method;
    }
    if has_codex_credential {
        return SignInMethod::Codex;
    }
    if has_official_credential {
        return SignInMethod::Official;
    }
    DEFAULT_SIGN_IN
}

/// Which path a stored credential belongs to. A credential written before the
/// field existed says nothing, and silence means the Codex path.
pub fn credential_signin(credential: &crate::auth::StoredCredential) -> SignInMethod {
    credential
        .signin()
        .and_then(SignInMethod::parse)
        .unwrap_or(SignInMethod::Codex)
}

/// Which paths have a credential stored in `namespace`, as
/// `(codex, official)`.
///
/// One slot holds one credential, so at most one of these is true. It is a pair
/// anyway because that is what [`resolve_sign_in`] asks for, and because the
/// surfaces that need this question (the TUI and the server) should not each
/// re-read the store their own way.
/// The path of the credential stored in `namespace`, when there is one.
///
/// Different question from [`resolve_sign_in`]: this one does not apply the
/// default or the config, it only says what the tokens in the slot can renew
/// with. A caller that has to renew a token it already loaded needs this one —
/// the config cannot change which `client_id` issued them.
pub fn stored_sign_in(namespace: &str) -> Option<SignInMethod> {
    crate::auth::AuthStore::load()
        .ok()
        .and_then(|store| store.get_oauth_token(namespace, "chatgpt").map(credential_signin))
}

pub fn stored_paths(namespace: &str) -> (bool, bool) {
    match crate::auth::AuthStore::load()
        .ok()
        .and_then(|store| store.get_oauth_token(namespace, "chatgpt").cloned())
    {
        Some(credential) => match credential_signin(&credential) {
            SignInMethod::Codex => (true, false),
            SignInMethod::Official => (false, true),
        },
        None => (false, false),
    }
}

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
        // Say who we are.
        //
        // The client id belongs to Codex CLI and there is no other to use, so
        // without this Blazer is indistinguishable from Codex on the wire.
        // OpenCode — an OSS client doing exactly this, publicly — sends
        // `originator: "opencode"` here and as a request header, which is how a
        // third-party client identifies itself while borrowing that id.
        //
        // Honesty aside, it is also the practical prerequisite for permission:
        // OpenAI cannot approve a client it cannot tell apart from its own.
        ("originator", ORIGINATOR),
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
    /// Which ChatGPT account this token speaks for, read out of the `id_token`.
    ///
    /// Not decoration: the subscription backend wants it in a
    /// `ChatGPT-Account-ID` header, and without it a perfectly valid token gets
    /// rejected — which is the worst kind of failure to debug, because the
    /// credential is correct and the login reported success.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Which sign-in path issued these tokens. `None` on everything written
    /// before the official path existed, which reads as the Codex path.
    #[serde(default)]
    pub signin: Option<SignInMethod>,
    /// The client id the issuer issued during dynamic registration. Only the
    /// official path has one; the Codex path uses [`CLIENT_ID`].
    #[serde(default)]
    pub client_id: Option<String>,
    /// The machine the account sees. Carried with the credential so a server
    /// that imports a login can keep speaking as its own machine: tokens
    /// travel, machine ids do not.
    #[serde(default)]
    pub host_id: Option<String>,
}

/// Pull `chatgpt_account_id` out of an `id_token`.
///
/// The claim is nested under the `https://api.openai.com/auth` namespace — an
/// absolute URI is a normal shape for a private JWT claim and not a typo.
///
/// The signature is deliberately NOT verified. This token came straight from the
/// issuer over TLS in response to our own PKCE exchange, and the value is only
/// used to fill in a routing header on requests to that same issuer. Verifying
/// would mean fetching and pinning OpenAI's signing keys to learn something we
/// already trust the transport for. It must never be used to make a security
/// decision on this side.
pub fn account_id_from_id_token(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    claims
        .get("https://api.openai.com/auth")
        .and_then(|auth| auth.get("chatgpt_account_id"))
        .and_then(|id| id.as_str())
        .map(str::to_string)
        .filter(|id| !id.is_empty())
}

impl StoredTokens {
    pub fn from_response(response: TokenResponse, now_unix: i64) -> Self {
        Self {
            account_id: response
                .id_token
                .as_deref()
                .and_then(account_id_from_id_token),
            access_token: response.access_token,
            refresh_token: response.refresh_token,
            expires_at: response.expires_in.map(|seconds| now_unix + seconds),
            signin: None,
            client_id: None,
            host_id: None,
        }
    }

    /// Which path these tokens belong to. Absent means the Codex path — the
    /// only one that existed before the official one.
    pub fn signin(&self) -> SignInMethod {
        self.signin.unwrap_or(SignInMethod::Codex)
    }

    /// The same tokens, marked as issued by the official path.
    pub fn as_official(mut self, client_id: &str, host_id: &str) -> Self {
        self.signin = Some(SignInMethod::Official);
        self.client_id = Some(client_id.trim().to_string()).filter(|id| !id.is_empty());
        self.host_id = Some(host_id.trim().to_string()).filter(|id| !id.is_empty());
        self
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

impl StoredTokens {
    /// The shape the credential store persists.
    ///
    /// The two types disagree about the expiry: this one keeps `i64` because a
    /// Unix instant is signed, and the store keeps `u64`. A negative instant is
    /// nonsense here, so it is dropped rather than wrapped — a wrapped
    /// `expires` would land somewhere around the year 292 billion and make
    /// `needs_refresh` answer "no" forever, which is a token that silently
    /// stops working and never tries to fix itself.
    pub fn to_credential(&self) -> crate::auth::StoredCredential {
        crate::auth::StoredCredential::OAuthToken {
            access: self.access_token.clone(),
            refresh: self.refresh_token.clone(),
            expires: self.expires_at.and_then(|at| u64::try_from(at).ok()),
            account_id: self.account_id.clone(),
            // The Codex path writes nothing: absent is how the store said
            // "codex" before the field existed, and staying absent keeps those
            // files byte-identical after a refresh.
            signin: match self.signin() {
                SignInMethod::Codex => None,
                SignInMethod::Official => Some(SignInMethod::Official.as_str().to_string()),
            },
            client_id: self.client_id.clone(),
            host_id: self.host_id.clone(),
        }
    }

    /// Read back what `to_credential` wrote. `None` for an API key, which is a
    /// different kind of credential in the same slot.
    pub fn from_credential(credential: &crate::auth::StoredCredential) -> Option<Self> {
        match credential {
            crate::auth::StoredCredential::OAuthToken {
                access,
                refresh,
                expires,
                account_id,
                ..
            } => Some(Self {
                access_token: access.clone(),
                refresh_token: refresh.clone(),
                expires_at: expires.and_then(|at| i64::try_from(at).ok()),
                account_id: account_id.clone(),
                signin: credential
                    .signin()
                    .and_then(SignInMethod::parse)
                    .or(Some(SignInMethod::Codex)),
                client_id: credential.client_id().map(str::to_string),
                host_id: credential.host_id().map(str::to_string),
            }),
            crate::auth::StoredCredential::ApiKey { .. } => None,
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

/// Where the device endpoints live: under `/api/accounts`, not at the root.
///
/// Getting this wrong does not 404 — `https://auth.openai.com/deviceauth/*` is
/// behind a Cloudflare bot challenge and answers **403 with an HTML page**,
/// which reads exactly like "the flow was rejected" and sent this whole feature
/// looking for an authorization problem that did not exist.
fn device_api_base(issuer: &str) -> String {
    format!("{}/api/accounts", issuer.trim_end_matches('/'))
}

/// Where the user types the code. The issuer's own page, not chatgpt.com.
///
/// `chatgpt.com/device` answers **403**, and a person who follows it by hand
/// ends up in the ordinary ChatGPT chat with no idea what went wrong. This one
/// 302s to the real authorize page.
pub fn device_verification_url(issuer: &str) -> String {
    format!("{}/codex/device", issuer.trim_end_matches('/'))
}

/// `device_verification_url(DEFAULT_ISSUER)`, for the callers that have no
/// issuer to hand (a fallback when an older server omits the field).
pub const DEFAULT_VERIFICATION_URI: &str = "https://auth.openai.com/codex/device";

/// The redirect URI the device exchange must claim.
///
/// Never opened by anyone: the issuer requires the value it bound the
/// authorization code to, and for this flow that is its own callback path.
fn device_redirect_uri(issuer: &str) -> String {
    format!("{}/deviceauth/callback", issuer.trim_end_matches('/'))
}

pub fn device_usercode_url(issuer: &str) -> String {
    format!("{}/deviceauth/usercode", device_api_base(issuer))
}

pub fn device_token_url(issuer: &str) -> String {
    format!("{}/deviceauth/token", device_api_base(issuer))
}

/// What the user has to type, and where.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCodeStart {
    pub device_auth_id: String,
    #[serde(alias = "user_code", alias = "usercode")]
    pub user_code: String,
    /// Seconds between polls — and the live endpoint sends it as the STRING
    /// `"5"`, not the number `5`. Typed loosely because a stricter shape fails
    /// the whole deserialization, turning a working login into "respuesta
    /// ilegible" over a field that only paces a loop.
    #[serde(default)]
    pub interval: Option<serde_json::Value>,
}

impl DeviceCodeStart {
    /// Seconds between polls, accepting the number or the string form.
    ///
    /// Clamped to something sane at both ends: a `0` would busy-loop against
    /// the auth server, and an absurd value would make the login look hung.
    pub fn poll_interval_secs(&self) -> u64 {
        self.interval
            .as_ref()
            .and_then(|value| match value {
                serde_json::Value::Number(number) => number.as_u64(),
                serde_json::Value::String(text) => text.trim().parse::<u64>().ok(),
                _ => None,
            })
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds.min(60))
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

/// How Blazer names itself to OpenAI, in the authorize URL and on every
/// subscription request.
///
/// Not decoration. The `client_id` above is Codex CLI's — there is no other one
/// to use — so this is the only field that says the request came from Blazer
/// rather than from Codex. OpenCode sets it to `opencode` for the same reason.
pub const ORIGINATOR: &str = "blazer";

/// The header name the subscription backend routes on. Capital `ID`, matching
/// what the official client sends — HTTP header names are case-insensitive so
/// this changes nothing functionally, but copying it wrong is a small lie that
/// costs someone an afternoon when they grep for it.
pub const ACCOUNT_HEADER: &str = "ChatGPT-Account-ID";

/// The fixed endpoint the ChatGPT subscription answers on. Not configurable:
/// this is a first-party path, not a base URL a user picks.
pub const SUBSCRIPTION_ENDPOINT: &str = "https://chatgpt.com/backend-api/codex/responses";

/// What a freshly linked account starts on, until `/model` says otherwise.
///
/// A default is needed because the subscription has no catalogue entry to take
/// one from, and inheriting the previous provider's model would send something
/// like `muse-spark-1.3-contributor-free` to OpenAI.
///
/// `gpt-6-astra` because that is what the account's own model list ranks first
/// (`priority: 1`), checked live on 2026-09-11 rather than guessed — the
/// previous value here was `gpt-5`, which the subscription does not serve at
/// all. The list it does serve is `gpt-6-astra`, three `gpt-5.6-*` and
/// `gpt-5.5`; `/provider models` shows it, ranked, without the internals.
pub const DEFAULT_SUBSCRIPTION_MODEL: &str = "gpt-6-astra";

impl StoredTokens {
    /// The extra headers a request on this credential must carry.
    ///
    /// Supplied here rather than hardcoded in the Responses client, which stays
    /// generic and already applies whatever `extra_headers` its config holds.
    /// An account id we never learned yields no header at all, which fails
    /// visibly at the provider instead of sending an empty one that looks valid.
    pub fn extra_headers(&self) -> Vec<(String, String)> {
        // `originator` on every request, not just the login: it is how the
        // provider tells Blazer from Codex, and a client that identifies itself
        // only while signing in is indistinguishable afterwards — which is
        // exactly when it matters.
        //
        // Only on the Codex path. It exists because that path borrows Codex's
        // client id and its own id is the only thing saying who is asking; the
        // official path registers a client id of its own, and OpenAI's guide
        // for it never mentions the header (OpenCode does not send it either).
        let mut headers = Vec::new();
        if self.signin() == SignInMethod::Codex {
            headers.push(("originator".to_string(), ORIGINATOR.to_string()));
        }
        headers.push((
            "User-Agent".to_string(),
            format!(
                "{ORIGINATOR}/{} ({} {})",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        ));
        // An account id we never learned yields no header at all, which fails
        // visibly at the provider instead of sending an empty one that looks
        // valid.
        if let Some(id) = self
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            headers.push((ACCOUNT_HEADER.to_string(), id.to_string()));
        }
        headers
    }
}

// ── The official path: «Sign in with ChatGPT», plan usage ────────────────────
//
// OpenAI's own carril for open-source projects: no client id to request, no
// review, no secret. The app presents itself as `dynamic_agent_client`, the
// issuer registers it during that first login, and the callback carries the
// `client_id` it issued (`oaiapp_…`) — which is then what every later exchange
// and renewal must use. Everything here is additive: the Codex flow above keeps
// its constants and its behaviour untouched, because it is what a working
// installation is spending today.

/// The placeholder client id that starts a dynamic registration. Never stored
/// as the connection's client: the issued one replaces it.
pub const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";

/// How Blazer introduces itself while registering. The issuer shows it on the
/// consent screen, so it is the product name, not the binary name.
pub const AGENT_NAME_HINT: &str = "blazer";

/// The permissions the plan path needs. `chatgpt.tokens.use.direct` is the one
/// that says "spend the person's plan"; without it the login works and the
/// account is refused at the first request, which is the failure worth naming.
pub const OFFICIAL_SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

/// The resource the tokens are for. The issuer binds them to it, so the same
/// value has to be claimed again on exchange and renewal.
pub const OFFICIAL_RESOURCE: &str = "https://api.openai.com/v1";

/// Where the plan's own API lives. Not configurable: this is a first-party
/// endpoint, and the whole point of the official path is that it is not
/// somebody else's `/backend-api`.
pub const OFFICIAL_BASE_URL: &str = "https://api.openai.com/v1";
pub const OFFICIAL_RESPONSES_ENDPOINT: &str = "https://api.openai.com/v1/responses";
pub const OFFICIAL_MODELS_ENDPOINT: &str = "https://api.openai.com/v1/models";

/// The path of the loopback callback. Scheme, host and path are fixed by the
/// issuer from registration onward; **only the port may vary**. `localhost` is
/// explicitly forbidden here, unlike the Codex path above.
pub const OFFICIAL_CALLBACK_PATH: &str = "/auth/callback";

/// Where the person manages the plan's usage, for the message that follows a
/// spent allowance.
pub const USAGE_SETTINGS_URL: &str = "https://chatgpt.com/settings/usage";

pub fn official_authorize_endpoint(issuer: &str) -> String {
    format!(
        "{}/api/accounts/authorize",
        issuer.trim_end_matches('/')
    )
}

pub fn official_token_endpoint(issuer: &str) -> String {
    format!(
        "{}/api/accounts/oauth/token",
        issuer.trim_end_matches('/')
    )
}

pub fn official_revoke_endpoint(issuer: &str) -> String {
    format!(
        "{}/api/accounts/oauth/revoke",
        issuer.trim_end_matches('/')
    )
}

/// `http://127.0.0.1:<port>/auth/callback`. `127.0.0.1`, never `localhost`:
/// the issuer's parameter table says so in as many words, and a `localhost`
/// callback is a different registration.
pub fn official_redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{OFFICIAL_CALLBACK_PATH}")
}

/// The URL to open on the machine that has a browser.
///
/// `client_id` is [`DYNAMIC_CLIENT_ID`] the first time and the issued one
/// afterwards; both go through the same builder, because a re-login of an
/// already registered client is the same call with a different id.
pub fn official_authorize_url(
    issuer: &str,
    client_id: &str,
    redirect_uri: &str,
    pkce: &PkceCodes,
    state: &str,
    nonce: &str,
    host_id: &str,
) -> String {
    let query = [
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("scope", OFFICIAL_SCOPE),
        ("resource", OFFICIAL_RESOURCE),
        ("code_challenge", &pkce.code_challenge),
        ("code_challenge_method", "S256"),
        // Who is asking, in the consent screen's own words.
        ("agent_name_hint", AGENT_NAME_HINT),
        // Which machine of theirs this login belongs to. Two machines of one
        // account can share the issued client id; this is what tells them
        // apart for usage and revocation.
        ("ext_agent_host_id", host_id),
        // `nonce` is what makes an intercepted `id_token` useless, and `state`
        // is CSRF protection: without it any page the browser visits could
        // hand us a code for someone else's account.
        ("nonce", nonce),
        ("state", state),
    ];
    let qs = query
        .iter()
        .map(|(key, value)| format!("{key}={}", urlencoding::encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{}?{qs}", official_authorize_endpoint(issuer))
}

/// The form that trades an authorization code for tokens on the official path.
pub fn official_exchange_form(
    code: &str,
    redirect_uri: &str,
    client_id: &str,
    pkce: &PkceCodes,
) -> Vec<(&'static str, String)> {
    vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", redirect_uri.to_string()),
        ("client_id", client_id.to_string()),
        ("code_verifier", pkce.code_verifier.clone()),
        ("resource", OFFICIAL_RESOURCE.to_string()),
    ]
}

/// The form that renews on the official path. The issued `client_id` is not
/// optional here: renewing with the dynamic placeholder (or Codex's id) is an
/// `invalid_grant`, which reads like a dead session.
pub fn official_refresh_form(refresh_token: &str, client_id: &str) -> Vec<(&'static str, String)> {
    vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh_token.to_string()),
        ("client_id", client_id.to_string()),
        ("resource", OFFICIAL_RESOURCE.to_string()),
    ]
}

/// What the loopback callback carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficialCallback {
    pub code: String,
    pub state: String,
    /// The client id the issuer registered for us, present on a first login.
    /// Later logins of an already registered client need not repeat it.
    pub client_id: Option<String>,
}

/// Pull the code, the state and (when there is one) the issued client id out of
/// the loopback query. A denial is an error with the issuer's own word in it,
/// not a timeout.
pub fn parse_official_callback(query: &str) -> Result<OfficialCallback> {
    let mut code = None;
    let mut state = None;
    let mut client_id = None;
    let mut error = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = urlencoding::decode(value)
            .map(|decoded| decoded.into_owned())
            .unwrap_or_else(|_| value.to_string());
        match key {
            "code" => code = Some(value),
            "state" => state = Some(value),
            "client_id" => client_id = Some(value).filter(|id| !id.trim().is_empty()),
            "error" | "error_description" if error.is_none() => error = Some(value),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(anyhow!("authorization denied: {error}"));
    }
    match (code, state) {
        (Some(code), Some(state)) => Ok(OfficialCallback {
            code,
            state,
            client_id,
        }),
        _ => Err(anyhow!("callback missing code or state")),
    }
}

/// The machine identifier the plan path sends as `ext_agent_host_id`.
///
/// `BLAZER_CHATGPT_HOST_ID` wins so tests and containers can pin one;
/// otherwise the value is minted once and kept in `~/.blazer/chatgpt_host_id`.
/// Losing that file does not log anybody out — it only makes this machine look
/// new — which is why it is written best-effort and never fails the caller.
pub fn agent_host_id_path() -> std::path::PathBuf {
    crate::machine_guard::blazer_dir().join("chatgpt_host_id")
}

pub fn agent_host_id() -> String {
    if let Ok(pinned) = std::env::var("BLAZER_CHATGPT_HOST_ID") {
        let pinned = pinned.trim();
        if !pinned.is_empty() {
            return pinned.to_string();
        }
    }
    let path = agent_host_id_path();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let existing = existing.trim();
        if !existing.is_empty() {
            return existing.to_string();
        }
    }
    let minted = format!("urn:uuid:{}", uuid::Uuid::new_v4());
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, format!("{minted}\n"));
    minted
}

/// One model the account's own list offers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PlanModel {
    /// What goes in `model`.
    #[serde(default, alias = "slug", alias = "id")]
    pub slug: String,
    /// What the screen shows. Falls back to the slug.
    #[serde(default)]
    pub display_name: Option<String>,
    /// `"list"` for the ones a person may pick. Absent on shapes that do not
    /// carry it, in which case the entry is kept.
    #[serde(default)]
    pub visibility: Option<String>,
}

impl PlanModel {
    pub fn label(&self) -> &str {
        self.display_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.slug)
    }
}

/// The pickable models in a `GET /v1/models` body.
///
/// The catalogue belongs to the account, so this never invents one: an entry
/// without a slug is dropped, and only `visibility: "list"` is offered when the
/// field is present. An empty answer is a valid answer — the caller shows the
/// subscription's own default rather than a made-up list.
pub fn plan_models_from_body(body: &serde_json::Value) -> Vec<PlanModel> {
    body.get("data")
        .and_then(serde_json::Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| serde_json::from_value::<PlanModel>(entry.clone()).ok())
                .filter(|model| !model.slug.trim().is_empty())
                .filter(|model| {
                    model
                        .visibility
                        .as_deref()
                        .map(|visibility| visibility == "list")
                        .unwrap_or(true)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What a plan path refusal means, when it is one of the two that must not be
/// retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanFailure {
    /// The allowance for the window is spent. Retrying is not the fix: the
    /// person has to see the ceiling and the link to their usage settings.
    UsageLimit,
    /// The account cannot use the plan from here. Retrying repeats the same
    /// refusal; signing in again does not change it.
    NotEligible,
}

pub const USAGE_LIMIT_CODE: &str = "subscription_sharing_usage_limit_exceeded";
pub const NOT_ELIGIBLE_CODE: &str = "subscription_sharing_user_not_eligible";

/// Classify a refusal by the code in its body. `None` means "not one of these",
/// and the caller keeps whatever it would have done.
pub fn classify_plan_failure(status: u16, body: &str) -> Option<PlanFailure> {
    if status != 429 && status != 403 {
        return None;
    }
    if body.contains(USAGE_LIMIT_CODE) {
        return Some(PlanFailure::UsageLimit);
    }
    if body.contains(NOT_ELIGIBLE_CODE) {
        return Some(PlanFailure::NotEligible);
    }
    None
}

/// What a person reads when the allowance runs out mid-answer. Two languages in
/// one string, like [`SESSION_EXPIRED_NOTICE`].
pub const USAGE_LIMIT_NOTICE: &str = "Se agotó el uso de tu plan de ChatGPT para esta \
     ventana: espera a que se renueve o revisa el tope en ChatGPT → Ajustes → Uso \
     (chatgpt.com/settings/usage). / Your ChatGPT plan usage for this window is spent: \
     wait for the reset or check the cap in ChatGPT → Settings → Usage \
     (chatgpt.com/settings/usage).";

pub const NOT_ELIGIBLE_NOTICE: &str = "Esta cuenta no puede usar la suscripción de ChatGPT \
     desde Blazer: hace falta un plan Go, Plus, Pro o Business. Volver a entrar no lo \
     cambia. / This account cannot use the ChatGPT subscription from Blazer: a Go, Plus, \
     Pro or Business plan is required. Signing in again does not change it.";

/// Trade an authorization code for tokens on the official path.
///
/// The issued `client_id` and this machine's id are stamped on the tokens
/// before they are returned, so the credential is self-describing from then on:
/// a renewal does not have to remember which login produced it.
#[allow(clippy::too_many_arguments)]
pub async fn official_exchange_code(
    http: &reqwest::Client,
    issuer: &str,
    code: &str,
    redirect_uri: &str,
    client_id: &str,
    pkce: &PkceCodes,
    host_id: &str,
    now_unix: i64,
) -> Result<StoredTokens> {
    let response = http
        .post(official_token_endpoint(issuer))
        .form(&official_exchange_form(
            code,
            redirect_uri,
            client_id,
            pkce,
        ))
        .send()
        .await?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        if let Some(failure) = classify_plan_failure(status, &body) {
            return Err(anyhow!(plan_failure_message(failure)));
        }
        return Err(anyhow!(
            "official code exchange failed: HTTP {status}: {}",
            body.chars().take(300).collect::<String>()
        ));
    }
    let tokens = response.json::<TokenResponse>().await?;
    Ok(StoredTokens::from_response(tokens, now_unix).as_official(client_id, host_id))
}

/// Renew tokens obtained on the official path.
///
/// The issuer rotates the refresh token on every renewal, so the fresh one has
/// to be kept; when the answer omits it, the one we hold is still the valid
/// one. `client_id` comes from the credential because renewal with the
/// placeholder (or Codex's id) is refused.
pub async fn official_refresh(
    http: &reqwest::Client,
    issuer: &str,
    tokens: &StoredTokens,
    now_unix: i64,
) -> Result<StoredTokens> {
    let Some(refresh_token) = tokens.refresh_token.as_deref() else {
        return Err(anyhow!(
            "the ChatGPT session has expired and cannot be renewed — sign in again"
        ));
    };
    let client_id = tokens
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty() && *id != DYNAMIC_CLIENT_ID)
        .ok_or_else(|| {
            anyhow!(
                "this ChatGPT credential has no issued client id, so it cannot be renewed — \
                 sign in again"
            )
        })?;
    let response = http
        .post(official_token_endpoint(issuer))
        .form(&official_refresh_form(refresh_token, client_id))
        .send()
        .await?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        if let Some(failure) = classify_plan_failure(status, &body) {
            return Err(anyhow!(plan_failure_message(failure)));
        }
        return Err(anyhow!(
            "official token refresh rejected: HTTP {status} — sign in again"
        ));
    }
    let mut fresh = StoredTokens::from_response(response.json::<TokenResponse>().await?, now_unix);
    if fresh.refresh_token.is_none() {
        fresh.refresh_token = Some(refresh_token.to_string());
    }
    if fresh.account_id.is_none() {
        fresh.account_id = tokens.account_id.clone();
    }
    Ok(fresh.as_official(client_id, tokens.host_id.as_deref().unwrap_or_default()))
}

fn plan_failure_message(failure: PlanFailure) -> String {
    match failure {
        PlanFailure::UsageLimit => USAGE_LIMIT_NOTICE.to_string(),
        PlanFailure::NotEligible => NOT_ELIGIBLE_NOTICE.to_string(),
    }
}

/// Ask the account which models its plan offers.
///
/// `base` is the API root (`https://api.openai.com/v1`), overridable so tests
/// and a future proxy can point it elsewhere without a second code path.
pub async fn plan_models(
    http: &reqwest::Client,
    base: &str,
    access_token: &str,
    account_id: Option<&str>,
) -> Result<Vec<PlanModel>> {
    let url = format!("{}/models", base.trim_end_matches('/'));
    let mut request = http.get(&url).bearer_auth(access_token);
    if let Some(account_id) = account_id.map(str::trim).filter(|id| !id.is_empty()) {
        request = request.header(ACCOUNT_HEADER, account_id);
    }
    let response = request.send().await?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    if !(200..300).contains(&status) {
        if let Some(failure) = classify_plan_failure(status, &body) {
            return Err(anyhow!(plan_failure_message(failure)));
        }
        return Err(anyhow!(
            "the plan's model list failed: HTTP {status}: {}",
            body.chars().take(300).collect::<String>()
        ));
    }
    let parsed: serde_json::Value = serde_json::from_str(&body)
        .map_err(|error| anyhow!("unreadable model list: {error}"))?;
    Ok(plan_models_from_body(&parsed))
}

// ── The flow ─────────────────────────────────────────────────────────────────
//
// Everything above is pure: URLs, forms, classification. What follows drives it
// over HTTP. It lives in this crate rather than in the server because every
// surface needs it — the TUI runs the redirect flow itself, FenixPad will want
// it too, and three implementations of a token refresh is three places to
// mishandle a subscription credential.

/// Ask the issuer to start a device-code login.
pub async fn start_device_login(http: &reqwest::Client, issuer: &str) -> Result<DeviceCodeStart> {
    // JSON, not a form. The endpoint answers 403 to a form-encoded body, which
    // is indistinguishable from the Cloudflare challenge served at the wrong
    // path — two different mistakes with one misleading status code.
    let response = http
        .post(device_usercode_url(issuer))
        .json(&serde_json::json!({ "client_id": CLIENT_ID }))
        .send()
        .await?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let hint = if status == 403 {
            " — a 403 here is usually the bot challenge on the wrong path, not a rejected client"
        } else {
            ""
        };
        return Err(anyhow!(
            "device login could not be started: HTTP {status}{hint}"
        ));
    }
    Ok(response.json::<DeviceCodeStart>().await?)
}

/// One poll of a device-code login.
pub enum DevicePoll {
    Approved(StoredTokens),
    Pending,
}

/// Ask once whether the user has approved yet.
///
/// The caller drives the waiting, so a client that disconnects mid-flow does not
/// abort a login that is already half done.
pub async fn poll_device_login(
    http: &reqwest::Client,
    issuer: &str,
    device_auth_id: &str,
    user_code: &str,
    now_unix: i64,
) -> Result<DevicePoll> {
    let response = http
        .post(device_token_url(issuer))
        .json(&serde_json::json!({
            "device_auth_id": device_auth_id,
            // Required. Polling without it never reports approval, so the
            // login would sit "waiting" until it timed out on a code the user
            // had already typed in.
            "user_code": user_code,
        }))
        .send()
        .await?;
    // Status is all there is to go on: this issuer signals "not approved yet"
    // with 403/404 rather than an `authorization_pending` body, so a standard
    // RFC 8628 implementation would give up on the very first poll.
    match classify_device_poll(response.status().as_u16()) {
        DevicePollOutcome::Pending => Ok(DevicePoll::Pending),
        DevicePollOutcome::Ready => {
            // Approval does NOT hand over tokens. It hands over an
            // authorization code plus the PKCE pair the issuer generated for
            // it, and those still have to be exchanged — the same
            // `/oauth/token` call the browser flow makes, with the issuer's own
            // callback as the redirect_uri, because that is what the code was
            // bound to.
            let approved = response.json::<DeviceApproval>().await?;
            let tokens = exchange_device_code(http, issuer, &approved).await?;
            Ok(DevicePoll::Approved(StoredTokens::from_response(
                tokens, now_unix,
            )))
        }
        DevicePollOutcome::Failed => Err(anyhow!(
            "device login failed: HTTP {}",
            response.status().as_u16()
        )),
    }
}

/// What the device endpoint returns once the user approves.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceApproval {
    pub authorization_code: String,
    pub code_verifier: String,
    #[serde(default)]
    pub code_challenge: String,
}

/// Trade an approved device authorization for real tokens.
async fn exchange_device_code(
    http: &reqwest::Client,
    issuer: &str,
    approved: &DeviceApproval,
) -> Result<TokenResponse> {
    let response = http
        .post(token_endpoint(issuer))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", approved.authorization_code.as_str()),
            ("redirect_uri", device_redirect_uri(issuer).as_str()),
            ("client_id", CLIENT_ID),
            ("code_verifier", approved.code_verifier.as_str()),
        ])
        .send()
        .await?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow!(
            "device code exchange failed: HTTP {status}: {}",
            body.chars().take(300).collect::<String>()
        ));
    }
    Ok(response.json::<TokenResponse>().await?)
}

/// Trade a refresh token for a fresh access token.
pub async fn refresh_tokens(
    http: &reqwest::Client,
    issuer: &str,
    refresh_token: &str,
    now_unix: i64,
) -> Result<StoredTokens> {
    let response = http
        .post(token_endpoint(issuer))
        .form(&refresh_form(refresh_token))
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(anyhow!(
            "token refresh rejected: HTTP {} — sign in again",
            response.status().as_u16()
        ));
    }
    let mut fresh = StoredTokens::from_response(response.json::<TokenResponse>().await?, now_unix);
    // A refresh response often omits the refresh token, meaning "keep the one
    // you have". Dropping it would turn a working login into a one-hour login.
    if fresh.refresh_token.is_none() {
        fresh.refresh_token = Some(refresh_token.to_string());
    }
    Ok(fresh)
}

/// The tokens to use for the next request, refreshing first if they are close
/// enough to expiry to die mid-turn.
///
/// Checked on the way INTO a request rather than on a timer: a machine that has
/// been idle for a week should recover on the next message, not depend on
/// having been awake to notice.
///
/// Returns `Ok(None)` when nothing changed, so the caller only writes to disk
/// when there is something new to write.
pub async fn refreshed_if_needed(
    http: &reqwest::Client,
    issuer: &str,
    tokens: &StoredTokens,
    now_unix: i64,
) -> Result<Option<StoredTokens>> {
    if !tokens.needs_refresh(now_unix) {
        return Ok(None);
    }
    let Some(refresh_token) = tokens.refresh_token.as_deref() else {
        // Expired with nothing to renew from. Saying so beats sending a dead
        // token and reporting whatever cryptic 401 the provider answers with.
        return Err(anyhow!(
            "the ChatGPT session has expired and cannot be renewed — sign in again"
        ));
    };
    Ok(Some(
        refresh_tokens(http, issuer, refresh_token, now_unix).await?,
    ))
}

/// What a request on a ChatGPT subscription needs: the bearer string and the
/// routing header that goes with it.
///
/// Returned as a pair rather than as a `ProviderConfig` so this crate does not
/// have to know which surface is asking — the TUI, the server and FenixPad all
/// build their own config around the same two values.
#[derive(Debug, Clone)]
pub struct SubscriptionCredential {
    pub access_token: String,
    pub extra_headers: Vec<(String, String)>,
}

/// Load the linked ChatGPT account for `namespace`, renewing it if it is close
/// to expiry, and hand back what a request needs.
///
/// `method` is the path the caller resolved ([`resolve_sign_in`]). A credential
/// issued by the other path is **not** returned: `Ok(None)` says "nothing
/// linked on this path", which is exactly what a fresh install choosing the
/// official path must see even when a Codex token sits in the same slot. The
/// two paths cannot renew each other's tokens (`invalid_grant`), so mixing them
/// would be a login that works until the first hour passes.
///
/// The renewal is written back to the store before returning. Skipping that
/// write would "work" for one process and then expire again in the next one,
/// which looks exactly like a broken login and is not.
///
/// `Ok(None)` means no account is linked in this namespace — a state the caller
/// reports as "link an account", distinct from `Err`, which means one is linked
/// and something went wrong renewing it.
pub async fn subscription_credential(
    http: &reqwest::Client,
    namespace: &str,
    method: SignInMethod,
    now_unix: i64,
) -> Result<Option<SubscriptionCredential>> {
    let mut store = crate::auth::AuthStore::load()?;
    let Some(stored) = store.get_oauth_token(namespace, "chatgpt").cloned() else {
        return Ok(None);
    };
    if credential_signin(&stored) != method {
        return Ok(None);
    }
    let tokens = StoredTokens::from_credential(&stored)
        .ok_or_else(|| anyhow!("the stored ChatGPT credential is not an OAuth token"))?;

    let tokens = if tokens.needs_refresh(now_unix) {
        let renewed = match method {
            SignInMethod::Official => {
                official_refresh(http, DEFAULT_ISSUER, &tokens, now_unix).await?
            }
            SignInMethod::Codex => refreshed_if_needed(http, DEFAULT_ISSUER, &tokens, now_unix)
                .await?
                .unwrap_or(tokens),
        };
        store.set_oauth_token(namespace, "chatgpt", renewed.to_credential());
        store.save()?;
        renewed
    } else {
        tokens
    };

    Ok(Some(SubscriptionCredential {
        extra_headers: tokens.extra_headers(),
        access_token: tokens.access_token,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Point the auth store at a scratch file and return its path.
    ///
    /// Takes the auth module's process-wide env lock via the returned guard, so
    /// these tests cannot race the ones in `auth.rs` over `BLAZER_AUTH_FILE`.
    fn scratch_store(name: &str) -> (std::path::PathBuf, std::sync::MutexGuard<'static, ()>) {
        let guard = crate::auth::tests::env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let path = crate::auth::tests::unique_temp_path(name);
        let _ = std::fs::remove_file(&path);
        // SAFETY: the guard above serializes every test that touches this var.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
        }
        (path, guard)
    }

    #[test]
    fn the_device_endpoints_live_under_the_accounts_api() {
        // Measured 2026-09-11: the root paths are behind a Cloudflare bot
        // challenge and answer 403 with an HTML page, which reads exactly like
        // a rejected client. The working paths carry `/api/accounts`.
        assert_eq!(
            device_usercode_url(DEFAULT_ISSUER),
            "https://auth.openai.com/api/accounts/deviceauth/usercode"
        );
        assert_eq!(
            device_token_url(DEFAULT_ISSUER),
            "https://auth.openai.com/api/accounts/deviceauth/token"
        );
    }

    #[test]
    fn the_verification_page_is_the_issuers_not_chatgpt_com() {
        // Measured 2026-09-12: `chatgpt.com/device` answers 403, and a person
        // who follows it by hand lands in the ordinary ChatGPT chat with no
        // idea what went wrong. This one 302s to the real authorize page.
        assert_eq!(
            device_verification_url(DEFAULT_ISSUER),
            "https://auth.openai.com/codex/device"
        );
        assert_eq!(
            DEFAULT_VERIFICATION_URI,
            device_verification_url(DEFAULT_ISSUER),
            "the constant and the function must not drift apart"
        );
    }

    #[test]
    fn the_device_exchange_claims_the_issuers_own_callback() {
        // Never opened by anyone — but the code was bound to it, so the
        // exchange has to name it or the token endpoint refuses.
        assert_eq!(
            device_redirect_uri(DEFAULT_ISSUER),
            "https://auth.openai.com/deviceauth/callback"
        );
    }

    #[test]
    fn the_poll_interval_accepts_the_string_the_endpoint_actually_sends() {
        // The live response carries `"interval": "5"`. A u64 field fails the
        // whole deserialization, turning a working login into "respuesta
        // ilegible" over a field that only paces a loop.
        let start: DeviceCodeStart = serde_json::from_value(serde_json::json!({
            "device_auth_id": "deviceauth_1",
            "user_code": "7TOC-LIOXE",
            "interval": "5",
        }))
        .expect("the live shape parses");

        assert_eq!(start.poll_interval_secs(), 5);
    }

    #[test]
    fn a_numeric_or_missing_interval_still_works() {
        let numeric: DeviceCodeStart = serde_json::from_value(serde_json::json!({
            "device_auth_id": "d", "user_code": "c", "interval": 7,
        }))
        .unwrap();
        assert_eq!(numeric.poll_interval_secs(), 7);

        let absent: DeviceCodeStart = serde_json::from_value(serde_json::json!({
            "device_auth_id": "d", "user_code": "c",
        }))
        .unwrap();
        assert_eq!(
            absent.poll_interval_secs(),
            DEVICE_CODE_DEFAULT_INTERVAL_SECS
        );
    }

    #[test]
    fn a_zero_or_absurd_interval_cannot_busy_loop_or_hang() {
        let zero: DeviceCodeStart = serde_json::from_value(serde_json::json!({
            "device_auth_id": "d", "user_code": "c", "interval": 0,
        }))
        .unwrap();
        assert_eq!(zero.poll_interval_secs(), DEVICE_CODE_DEFAULT_INTERVAL_SECS);

        let absurd: DeviceCodeStart = serde_json::from_value(serde_json::json!({
            "device_auth_id": "d", "user_code": "c", "interval": 99999,
        }))
        .unwrap();
        assert_eq!(absurd.poll_interval_secs(), 60, "clamped, not obeyed");
    }

    #[test]
    fn approval_is_an_authorization_code_not_a_token() {
        // The step this flow was missing entirely: approval hands over a code
        // plus the issuer's own PKCE pair, and those still have to be exchanged
        // at /oauth/token. Parsing it as a token response found nothing.
        let approval: DeviceApproval = serde_json::from_value(serde_json::json!({
            "authorization_code": "ac_123",
            "code_verifier": "ver",
            "code_challenge": "chal",
        }))
        .expect("the approval shape parses");

        assert_eq!(approval.authorization_code, "ac_123");
        assert_eq!(approval.code_verifier, "ver");
    }

    #[tokio::test]
    async fn no_linked_account_is_not_an_error() {
        // The caller distinguishes "link an account" from "the link is broken",
        // and collapsing the first into an Err would make an ordinary, expected
        // state read as a failure in the UI.
        let (path, _guard) = scratch_store("chatgpt-absent");
        let http = reqwest::Client::new();

        let found = subscription_credential(&http, "tui", SignInMethod::Codex, 1_000).await.unwrap();

        assert!(found.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn a_live_token_is_returned_with_its_account_header() {
        // The header is the half that is easy to drop: the bearer alone looks
        // like a complete credential and the backend rejects it, which is the
        // failure the account-id comment in `extra_headers` warns about.
        let (path, _guard) = scratch_store("chatgpt-live");
        let mut store = crate::auth::AuthStore::default();
        store.set_oauth_token(
            "tui",
            "chatgpt",
            StoredTokens {
                access_token: "at-live".into(),
                refresh_token: Some("rt".into()),
                expires_at: Some(9_000_000_000),
                account_id: Some("acct-abc123".into()),
                signin: None,
                client_id: None,
                host_id: None,
            }
            .to_credential(),
        );
        store.save().unwrap();
        let http = reqwest::Client::new();

        let found = subscription_credential(&http, "tui", SignInMethod::Codex, 1_000)
            .await
            .unwrap()
            .expect("a linked account");

        assert_eq!(found.access_token, "at-live");
        assert!(
            found
                .extra_headers
                .contains(&(ACCOUNT_HEADER.to_string(), "acct-abc123".to_string())),
            "the bearer alone looks valid and gets rejected: {:?}",
            found.extra_headers
        );
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn the_servers_account_is_not_visible_to_the_tui() {
        // Same namespacing rule the store enforces, checked at the level that
        // actually spends the subscription: a TUI must never quietly bill a
        // token that was linked for the server.
        let (path, _guard) = scratch_store("chatgpt-namespaced");
        let mut store = crate::auth::AuthStore::default();
        store.set_oauth_token(
            "server",
            "chatgpt",
            StoredTokens {
                access_token: "at-server".into(),
                refresh_token: None,
                expires_at: Some(9_000_000_000),
                account_id: None,
                signin: None,
                client_id: None,
                host_id: None,
            }
            .to_credential(),
        );
        store.save().unwrap();
        let http = reqwest::Client::new();

        assert!(subscription_credential(&http, "tui", SignInMethod::Codex, 1_000)
            .await
            .unwrap()
            .is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn a_dead_stored_token_surfaces_as_an_error_not_a_bearer() {
        // Reporting it beats sending a dead token: the provider's answer to
        // that is a 401 with no hint that the fix is signing in again. The
        // sibling test below pins the same rule on `refreshed_if_needed`; this
        // one pins that the store path does not swallow it.
        let (path, _guard) = scratch_store("chatgpt-dead");
        let mut store = crate::auth::AuthStore::default();
        store.set_oauth_token(
            "tui",
            "chatgpt",
            StoredTokens {
                access_token: "at-dead".into(),
                refresh_token: None,
                expires_at: Some(1_000),
                account_id: None,
                signin: None,
                client_id: None,
                host_id: None,
            }
            .to_credential(),
        );
        store.save().unwrap();
        let http = reqwest::Client::new();

        let error = subscription_credential(&http, "tui", SignInMethod::Codex, 9_000_000_000)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("expired"), "unexpected message: {error}");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn a_healthy_token_is_left_alone_and_writes_nothing() {
        // `Ok(None)` means "nothing changed", so the caller does not rewrite the
        // credential file on every single request.
        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(2_000_000_000),
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        let http = reqwest::Client::new();
        // Far from expiry, so no request is made at all — the unreachable issuer
        // below is the proof: if it tried, this would fail.
        let out = refreshed_if_needed(&http, "http://127.0.0.1:1", &tokens, 1_000_000_000)
            .await
            .expect("a healthy token needs no network");
        assert!(out.is_none());
    }

    #[tokio::test]
    async fn an_expired_token_with_nothing_to_renew_from_says_so() {
        // Better than sending a dead token and surfacing whatever 401 the
        // provider answers with, which tells the user nothing actionable.
        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: None,
            expires_at: Some(1),
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        let http = reqwest::Client::new();
        let error = refreshed_if_needed(&http, "http://127.0.0.1:1", &tokens, 1_000_000_000)
            .await
            .expect_err("an unrenewable expired token is an error");
        assert!(
            error.to_string().contains("sign in again"),
            "the message must say what to do: {error}"
        );
    }

    #[test]
    fn the_account_id_is_read_out_of_the_id_token() {
        // The claim is nested under an absolute-URI namespace, which looks like
        // a typo and is not: that is a normal shape for a private JWT claim.
        let claims = serde_json::json!({
            "sub": "user-1",
            "https://api.openai.com/auth": { "chatgpt_account_id": "acct-abc123" }
        });
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&claims).unwrap());
        let id_token = format!("header.{payload}.signature");
        assert_eq!(
            account_id_from_id_token(&id_token).as_deref(),
            Some("acct-abc123")
        );
    }

    #[test]
    fn a_token_without_the_claim_yields_no_header_rather_than_an_empty_one() {
        // An empty header would look valid on the wire and be rejected for
        // reasons nobody can see. No header fails where the cause is visible.
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&serde_json::json!({"sub": "user-1"})).unwrap());
        assert!(account_id_from_id_token(&format!("h.{payload}.s")).is_none());
        assert!(account_id_from_id_token("not-a-jwt").is_none());

        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: None,
            expires_at: None,
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        let headers = tokens.extra_headers();
        assert!(
            !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(ACCOUNT_HEADER)),
            "no account header at all: {headers:?}"
        );
        // The ones that do not depend on the account are still there — they
        // say who is calling, which is true regardless.
        assert!(headers.iter().any(|(name, _)| name == "originator"));
    }

    #[test]
    fn a_linked_account_rides_in_the_header_the_backend_routes_on() {
        // Without this the subscription endpoint rejects a perfectly good
        // token — the worst failure to diagnose, because the credential is
        // correct and the login reported success.
        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: None,
            expires_at: None,
            account_id: Some("acct-abc123".into()),
            signin: None,
            client_id: None,
            host_id: None,
        };
        let headers = tokens.extra_headers();
        assert!(
            headers.contains(&("ChatGPT-Account-ID".to_string(), "acct-abc123".to_string())),
            "{headers:?}"
        );
    }

    #[test]
    fn every_request_says_it_came_from_blazer() {
        // The client id belongs to Codex CLI and there is no other to use, so
        // `originator` is the only field distinguishing us from it. OpenCode
        // does the same for the same reason — and OpenAI cannot approve a
        // client it cannot tell apart from its own.
        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: None,
            expires_at: None,
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        let headers = tokens.extra_headers();

        assert!(headers.contains(&("originator".to_string(), "blazer".to_string())));
        let agent = headers
            .iter()
            .find(|(name, _)| name == "User-Agent")
            .map(|(_, value)| value.clone())
            .expect("a user agent");
        assert!(agent.starts_with("blazer/"), "{agent}");
    }

    #[test]
    fn the_authorize_url_names_us_too() {
        // Not just on requests: the login itself is where the provider first
        // sees who is asking.
        let pkce = generate_pkce();
        let url = build_authorize_url(DEFAULT_ISSUER, &pkce, "state-1");

        assert!(url.contains("originator=blazer"), "{url}");
    }

    #[test]
    fn the_account_id_survives_the_credential_store() {
        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(1_800_000_000),
            account_id: Some("acct-abc123".into()),
            signin: None,
            client_id: None,
            host_id: None,
        };
        let back = StoredTokens::from_credential(&tokens.to_credential()).unwrap();
        assert_eq!(back.account_id.as_deref(), Some("acct-abc123"));
    }

    #[test]
    fn a_token_survives_the_round_trip_through_the_credential_store() {
        // The refresh token is the half that matters: lose it and the login
        // works for an hour and then dies with no way back except signing in
        // again, which on a headless server means noticing first.
        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(1_800_000_000),
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        let back = StoredTokens::from_credential(&tokens.to_credential())
            .expect("an OAuth credential reads back as tokens");
        assert_eq!(back.access_token, "at");
        assert_eq!(back.refresh_token.as_deref(), Some("rt"));
        assert_eq!(back.expires_at, Some(1_800_000_000));
    }

    #[test]
    fn a_negative_expiry_is_dropped_rather_than_wrapped() {
        // The store keeps `u64`. Casting a negative instant would wrap it to
        // something astronomically far in the future, and `needs_refresh` would
        // then answer "no" forever — a token that quietly stops working and
        // never tries to renew itself.
        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(-1),
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        match tokens.to_credential() {
            crate::auth::StoredCredential::OAuthToken { expires, .. } => {
                assert_eq!(expires, None, "nonsense expiry is dropped, not wrapped");
            }
            other => panic!("expected an OAuth credential, got {other:?}"),
        }
        // And with no expiry recorded, the next use tries a refresh instead of
        // trusting it.
        let back = StoredTokens::from_credential(&tokens.to_credential()).unwrap();
        assert!(back.needs_refresh(1_800_000_000));
    }

    #[test]
    fn an_api_key_does_not_read_back_as_tokens() {
        assert!(
            StoredTokens::from_credential(&crate::auth::StoredCredential::ApiKey {
                key: "sk-plain".into()
            })
            .is_none()
        );
    }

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
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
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
        assert_eq!(
            parsed.poll_interval_secs(),
            DEVICE_CODE_DEFAULT_INTERVAL_SECS
        );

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

    // ── The official path, against a fake issuer and a fake API ─────────────
    //
    // No real call to OpenAI: everything below talks to a server this test
    // binds on 127.0.0.1, which is the only way to pin the wire shape without
    // spending somebody's plan.

    /// One request the fake issuer or API received.
    #[derive(Debug, Clone)]
    struct FakeRequest {
        method: String,
        path: String,
        body: String,
        headers: String,
    }

    /// A server that answers the next N requests with the given (status, body)
    /// in order and hands back everything it read.
    async fn spawn_fake_server(
        replies: Vec<(u16, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<FakeRequest>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut seen = Vec::new();
            for (status, payload) in replies {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(head_end) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("content-length: ")
                                    .or_else(|| line.strip_prefix("Content-Length: "))
                            })
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if text.len() >= head_end + 4 + len {
                            let head = text[..head_end].to_string();
                            let request_body = text[head_end + 4..].to_string();
                            let request_line =
                                head.lines().next().unwrap_or_default().to_string();
                            let mut parts = request_line.split_whitespace();
                            let method = parts.next().unwrap_or_default().to_string();
                            let path = parts.next().unwrap_or_default().to_string();
                            let response = format!(
                                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                                 Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                                payload.len()
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                            let _ = socket.shutdown().await;
                            seen.push(FakeRequest {
                                method,
                                path,
                                body: request_body,
                                headers: head,
                            });
                            break;
                        }
                    }
                }
            }
            seen
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn the_official_authorize_url_registers_dynamically_and_returns_to_loopback() {
        // The three things that make this path different from Codex's, in one
        // URL: the dynamic placeholder (no client id of ours to register by
        // hand), the fixed scopes that include spending the plan, and a
        // `127.0.0.1` callback whose port is the only free part.
        let pkce = generate_pkce();
        let url = official_authorize_url(
            DEFAULT_ISSUER,
            DYNAMIC_CLIENT_ID,
            &official_redirect_uri(43210),
            &pkce,
            "state-1",
            "nonce-1",
            "urn:uuid:host-1",
        );

        assert!(
            url.starts_with("https://auth.openai.com/api/accounts/authorize?"),
            "{url}"
        );
        assert!(url.contains("client_id=dynamic_agent_client"), "{url}");
        assert!(url.contains("chatgpt.tokens.use.direct"), "{url}");
        assert!(url.contains("code_challenge_method=S256"), "{url}");
        assert!(url.contains("nonce=nonce-1"), "{url}");
        assert!(url.contains("state=state-1"), "{url}");
        assert!(url.contains("agent_name_hint=blazer"), "{url}");
        // `localhost` is forbidden on this path; only the port varies.
        let encoded = urlencoding::encode(&official_redirect_uri(43210)).to_string();
        assert!(url.contains(&format!("redirect_uri={encoded}")), "{url}");
        assert!(official_redirect_uri(43210).starts_with("http://127.0.0.1:43210"));
    }

    #[test]
    fn the_callback_carries_the_client_id_openai_issued() {
        // The issued id is what every later exchange and renewal has to name.
        // Losing it here is not cosmetic: the placeholder is refused, and the
        // person sees a login that worked and a token that cannot be renewed.
        let parsed = parse_official_callback(
            "code=the-code&state=the-state&client_id=oaiapp_abc123",
        )
        .expect("the callback parses");
        assert_eq!(parsed.code, "the-code");
        assert_eq!(parsed.state, "the-state");
        assert_eq!(parsed.client_id.as_deref(), Some("oaiapp_abc123"));

        // A re-login of an already registered client need not repeat it.
        let no_client = parse_official_callback("code=c&state=s").unwrap();
        assert!(no_client.client_id.is_none());

        // A denial is an error with the issuer's word, not a timeout.
        let denied = parse_official_callback("error=access_denied&state=s").unwrap_err();
        assert!(denied.to_string().contains("access_denied"));
        assert!(parse_official_callback("state=only").is_err());
    }

    #[tokio::test]
    async fn the_exchange_names_the_issued_client_and_the_resource() {
        let (issuer, server) = spawn_fake_server(vec![(
            200,
            r#"{"access_token":"at-1","refresh_token":"rt-1","expires_in":3600,"id_token":null}"#,
        )])
        .await;
        let pkce = generate_pkce();
        let http = reqwest::Client::new();

        let tokens = official_exchange_code(
            &http,
            &issuer,
            "the-code",
            &official_redirect_uri(43210),
            "oaiapp_abc123",
            &pkce,
            "urn:uuid:host-1",
            1_000,
        )
        .await
        .expect("the exchange succeeds");

        assert_eq!(tokens.access_token, "at-1");
        assert_eq!(tokens.signin(), SignInMethod::Official);
        assert_eq!(tokens.client_id.as_deref(), Some("oaiapp_abc123"));
        assert_eq!(tokens.host_id.as_deref(), Some("urn:uuid:host-1"));
        assert_eq!(tokens.expires_at, Some(4_600));

        let seen = server.await.unwrap();
        assert_eq!(seen[0].method, "POST");
        assert_eq!(seen[0].path, "/api/accounts/oauth/token");
        let body = &seen[0].body;
        assert!(body.contains("grant_type=authorization_code"), "{body}");
        assert!(body.contains("client_id=oaiapp_abc123"), "{body}");
        assert!(body.contains("code_verifier="), "{body}");
        assert!(
            body.contains("resource=https%3A%2F%2Fapi.openai.com%2Fv1"),
            "the tokens are bound to the resource: {body}"
        );
    }

    #[tokio::test]
    async fn the_renewal_uses_the_issued_client_and_keeps_the_rotated_token() {
        // The official path rotates the refresh token on every renewal. Keeping
        // the old one turns a 30-day session into a one-shot one.
        let (issuer, server) = spawn_fake_server(vec![(
            200,
            r#"{"access_token":"at-2","refresh_token":"rt-2","expires_in":3600}"#,
        )])
        .await;
        let tokens = StoredTokens {
            access_token: "at-1".into(),
            refresh_token: Some("rt-1".into()),
            expires_at: Some(1_000),
            account_id: Some("acct-1".into()),
            signin: Some(SignInMethod::Official),
            client_id: Some("oaiapp_abc123".into()),
            host_id: Some("urn:uuid:host-1".into()),
        };
        let http = reqwest::Client::new();

        let renewed = official_refresh(&http, &issuer, &tokens, 1_000_000)
            .await
            .expect("the renewal succeeds");

        assert_eq!(renewed.access_token, "at-2");
        assert_eq!(renewed.refresh_token.as_deref(), Some("rt-2"));
        assert_eq!(renewed.client_id.as_deref(), Some("oaiapp_abc123"));
        assert_eq!(renewed.host_id.as_deref(), Some("urn:uuid:host-1"));
        assert_eq!(
            renewed.account_id.as_deref(),
            Some("acct-1"),
            "the account id survives a renewal that omits the id_token"
        );

        let seen = server.await.unwrap();
        let body = &seen[0].body;
        assert!(body.contains("grant_type=refresh_token"), "{body}");
        assert!(body.contains("refresh_token=rt-1"), "{body}");
        assert!(body.contains("client_id=oaiapp_abc123"), "{body}");
    }

    #[tokio::test]
    async fn a_credential_without_an_issued_client_id_cannot_be_renewed() {
        // Renewing with the placeholder is `invalid_grant`, which reads like a
        // dead session. Saying what is actually missing costs one sentence.
        let tokens = StoredTokens {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(1),
            account_id: None,
            signin: Some(SignInMethod::Official),
            client_id: Some(DYNAMIC_CLIENT_ID.into()),
            host_id: None,
        };
        let http = reqwest::Client::new();
        let error = official_refresh(&http, "http://127.0.0.1:1", &tokens, 1_000)
            .await
            .expect_err("no issued client id is an error");
        assert!(
            error.to_string().contains("sign in again"),
            "the message must say what to do: {error}"
        );
    }

    #[tokio::test]
    async fn the_plan_list_comes_from_the_account_and_skips_what_it_hides() {
        let (api, server) = spawn_fake_server(vec![(
            200,
            r#"{"data":[
                {"slug":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","visibility":"list"},
                {"slug":"gpt-6-astra","display_name":"GPT-6 Astra","visibility":"list"},
                {"slug":"hidden-model","visibility":"hide"},
                {"display_name":"no slug","visibility":"list"}
            ]}"#,
        )])
        .await;
        let http = reqwest::Client::new();

        let models = plan_models(&http, &format!("{api}/v1"), "at-1", Some("acct-1"))
            .await
            .expect("the list is readable");

        let slugs: Vec<&str> = models.iter().map(|model| model.slug.as_str()).collect();
        assert_eq!(slugs, vec!["gpt-6.2-sol", "gpt-6-astra"]);
        assert_eq!(models[0].label(), "GPT-6.2 Sol");

        let seen = server.await.unwrap();
        assert_eq!(seen[0].method, "GET");
        assert_eq!(seen[0].path, "/v1/models");
        assert!(
            seen[0]
                .headers
                .to_ascii_lowercase()
                .contains("chatgpt-account-id: acct-1"),
            "{:?}",
            seen[0].headers
        );
    }

    #[test]
    fn a_spent_allowance_is_a_ceiling_not_a_retry() {
        // Retrying a spent allowance hammers the endpoint and tells nobody
        // anything. Both refusals have to be recognised by their own code.
        let limit = classify_plan_failure(
            429,
            r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}"#,
        );
        assert_eq!(limit, Some(PlanFailure::UsageLimit));
        assert!(USAGE_LIMIT_NOTICE.contains("settings/usage"));

        let ineligible = classify_plan_failure(
            403,
            r#"{"error":{"code":"subscription_sharing_user_not_eligible"}}"#,
        );
        assert_eq!(ineligible, Some(PlanFailure::NotEligible));
        assert_eq!(classify_plan_failure(429, r#"{"error":"slow down"}"#), None);
    }

    #[test]
    fn a_config_value_that_is_not_one_of_the_two_falls_back_to_the_resolution() {
        assert_eq!(SignInMethod::parse(" official "), Some(SignInMethod::Official));
        assert_eq!(SignInMethod::parse("CODEX"), Some(SignInMethod::Codex));
        assert_eq!(SignInMethod::parse("oficial"), None);
    }

    /// A machine that has never signed in starts on the official path: it is
    /// the lane OpenAI documents for a client that is not theirs, and a fresh
    /// installation has no reason to present Codex's client id.
    #[test]
    fn a_fresh_install_starts_on_the_official_path() {
        assert_eq!(
            DEFAULT_SIGN_IN,
            SignInMethod::Official,
            "the built-in default is the official path, not Codex's"
        );
        assert_eq!(
            resolve_sign_in(None, false, false),
            SignInMethod::Official,
            "nothing configured and nothing stored: the official path"
        );
    }

    #[test]
    fn a_working_codex_credential_keeps_its_path_even_when_the_default_says_otherwise() {
        // This is what keeps a live session on the path it can renew: the
        // default is the official path since lot 197, and nothing about a
        // stored Codex token changes with that. A login that cannot be renewed
        // with the client id it was issued under is a login that dies in an
        // hour.
        assert_eq!(
            resolve_sign_in(None, true, false),
            SignInMethod::Codex,
            "the path the credential can renew with wins over the default"
        );
        assert_eq!(
            resolve_sign_in(None, false, true),
            SignInMethod::Official,
            "a credential of the official path resolves to it too"
        );
        assert_eq!(
            resolve_sign_in(None, false, false),
            DEFAULT_SIGN_IN,
            "nothing stored: the built-in default decides"
        );
        assert_eq!(
            resolve_sign_in(Some(SignInMethod::Official), true, false),
            SignInMethod::Official,
            "what the file says wins over everything"
        );
    }

    #[tokio::test]
    async fn one_paths_credential_is_never_used_by_the_other() {
        // The two paths cannot renew each other's tokens (`invalid_grant`), so
        // handing one to the other is a login that works for an hour and then
        // dies with no way back. `Ok(None)` is the honest answer: nothing is
        // linked on this path.
        let (path, _guard) = scratch_store("chatgpt-cross-path");
        let mut store = crate::auth::AuthStore::default();
        let codex = StoredTokens {
            access_token: "at-codex".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(9_000_000_000),
            account_id: None,
            signin: None,
            client_id: None,
            host_id: None,
        };
        store.set_oauth_token("tui", "chatgpt", codex.to_credential());
        store.save().unwrap();
        let http = reqwest::Client::new();

        assert!(
            subscription_credential(&http, "tui", SignInMethod::Official, 1_000)
                .await
                .unwrap()
                .is_none(),
            "a Codex credential must not answer for the official path"
        );
        assert!(subscription_credential(&http, "tui", SignInMethod::Codex, 1_000)
            .await
            .unwrap()
            .is_some());

        // And the other way round.
        let mut store = crate::auth::AuthStore::default();
        let official = StoredTokens {
            access_token: "at-official".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(9_000_000_000),
            account_id: None,
            signin: Some(SignInMethod::Official),
            client_id: Some("oaiapp_abc123".into()),
            host_id: None,
        };
        store.set_oauth_token("tui", "chatgpt", official.to_credential());
        store.save().unwrap();
        assert!(
            subscription_credential(&http, "tui", SignInMethod::Codex, 1_000)
                .await
                .unwrap()
                .is_none(),
            "an official credential must not answer for the Codex path"
        );
        assert!(subscription_credential(&http, "tui", SignInMethod::Official, 1_000)
            .await
            .unwrap()
            .is_some());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_credential_written_before_the_field_existed_reads_as_codex() {
        // Every `auth.json` in the wild, the maintainer's included, has no `signin`.
        // Reading that as anything but the Codex path would ask him to sign in
        // again for nothing.
        let stored: crate::auth::StoredCredential = serde_json::from_str(
            r#"{"type":"o_auth_token","access":"at","refresh":"rt","expires":99}"#,
        )
        .unwrap();
        assert_eq!(credential_signin(&stored), SignInMethod::Codex);
        assert_eq!(
            StoredTokens::from_credential(&stored).unwrap().signin(),
            SignInMethod::Codex
        );
    }

    #[test]
    fn the_plan_path_does_not_borrow_codexs_originator() {
        // `originator` is Codex's client id talking; the official path has an id
        // of its own and OpenAI's guide for it never mentions the header.
        let official = StoredTokens {
            access_token: "at".into(),
            refresh_token: None,
            expires_at: None,
            account_id: None,
            signin: Some(SignInMethod::Official),
            client_id: Some("oaiapp_abc123".into()),
            host_id: None,
        };
        assert!(!official
            .extra_headers()
            .iter()
            .any(|(name, _)| name == "originator"));
        // The user agent stays: it is how a server log knows who called.
        assert!(official
            .extra_headers()
            .iter()
            .any(|(name, value)| name == "User-Agent" && value.starts_with("blazer/")));
    }
}
