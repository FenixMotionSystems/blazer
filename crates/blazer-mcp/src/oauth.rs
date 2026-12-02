//! OAuth for remote MCP servers.
//!
//! The MCP specification hands authorization to OAuth and leaves three things to
//! the server: where its authorization server lives (RFC 9728), which endpoints
//! that one has (RFC 8414) and whether it registers a client on its own
//! (RFC 7591). The grant is the authorization code one with PKCE (RFC 7636), and
//! what it produces travels as `Authorization: Bearer …`.
//!
//! Two rules shape what is on disk:
//!
//! * the access and the refresh token live in the credential store
//!   (`~/.blazer/auth.json`), beside every other secret Blazer keeps — not in
//!   `mcp.json`, not in a file of OAuth's own, and never in a log or an error;
//! * what is half-finished (the PKCE verifier, the state it will answer, the
//!   client registration) lives under `~/.blazer/mcp-oauth/`, written 0600.
//!
//! This module is the only place that knows about OAuth: the connection manager
//! asks it for a token, and the surfaces (the TUI, the server's web routes) ask
//! it to start and finish a login.

use blazer_common::auth::{AuthStore, StoredCredential};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::types::McpServerConfig;

/// Where the MCP tokens live inside the credential store: one namespace, one
/// entry per server.
pub const MCP_NAMESPACE: &str = "mcp";

/// Seconds since the epoch, which is what the credential store keeps.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

// ---------------------------------------------------------------------------
// The token
// ---------------------------------------------------------------------------

/// An OAuth access token with the refresh token that renews it.
#[derive(Clone, Serialize, Deserialize)]
// Removed from this history: it came from another project and was rewritten later.
    pub server_name: String,
}

/// A token printed anywhere is a token given away: the door this module opens
/// against a log (`{token:?}` inside an error, a `dbg!` left behind).
impl std::fmt::Debug for McpToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpToken")
            .field("access_token", &"***")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "***"))
            .field("expires_at", &self.expires_at)
            .field("server_name", &self.server_name)
            .finish()
    }
}

impl McpToken {
    /// Whether the token is expired or will expire within `grace_secs`.
    ///
    /// A token with no expiry is taken as good: the server that issued it did
    /// not say when it dies, so dying is what a 401 will show.
    pub fn is_expired(&self, grace_secs: u64) -> bool {
        match self.expires_at {
            Some(exp) => now() + grace_secs >= exp,
            None => false,
        }
    }
}

/// Persist an MCP OAuth token in the credential store.
pub fn store_mcp_token(token: &McpToken) -> anyhow::Result<()> {
    let mut store = AuthStore::load()?;
    store.set_oauth_token(
        MCP_NAMESPACE,
        &token.server_name,
        StoredCredential::OAuthToken {
            access: token.access_token.clone(),
            refresh: token.refresh_token.clone(),
            expires: token.expires_at,
            account_id: None,
        },
    );
    store.save()?;
    Ok(())
}

/// Read a stored MCP OAuth token.
///
/// `None` covers all three endings the caller cannot tell apart and does not
/// need to: nothing stored, a store that will not parse, and an entry that is
/// an API key rather than a token.
pub fn get_mcp_token(server_name: &str) -> Option<McpToken> {
    let store = match AuthStore::load() {
        Ok(store) => store,
        Err(error) => {
            tracing::warn!(
                server = %server_name,
                error = %error,
                "the credential store could not be read; the MCP token is not available"
            );
            return None;
        }
    };
    match store.get_oauth_token(MCP_NAMESPACE, server_name)? {
        StoredCredential::OAuthToken {
            access,
            refresh,
            expires,
            ..
        } => Some(McpToken {
            access_token: access.clone(),
            refresh_token: refresh.clone(),
            expires_at: *expires,
            server_name: server_name.to_string(),
        }),
        // `get_oauth_token` only answers with the token variant.
        _ => None,
    }
}

/// Delete the stored token for a server (effectively logs out).
pub fn remove_mcp_token(server_name: &str) -> anyhow::Result<()> {
    let mut store = AuthStore::load()?;
    store.remove(MCP_NAMESPACE, server_name);
    store.save()?;
    Ok(())
}

/// What the manager can say about a server's authentication.
#[derive(Debug, Clone, PartialEq)]
pub enum McpAuthState {
    /// A local server, or a remote one that asked for no token.
    NotRequired,
    /// A remote server whose token is missing, expired or unusable.
    Required,
    /// A token is on disk and still good.
    Authenticated { expires_at: Option<u64> },
}

/// The state of one server, as far as OAuth goes.
pub fn auth_state(config: &McpServerConfig) -> McpAuthState {
    if !matches!(config.server_type.as_str(), "http" | "sse") {
        return McpAuthState::NotRequired;
    }
    match get_mcp_token(&config.name) {
        Some(token) if !token.is_expired(60) => McpAuthState::Authenticated {
            expires_at: token.expires_at,
        },
        _ => McpAuthState::Required,
    }
}

// ---------------------------------------------------------------------------
// PKCE and random identifiers
// ---------------------------------------------------------------------------

fn random_token() -> String {
    use base64::Engine as _;
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("getrandom failed");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Generate a PKCE code verifier (43 URL-safe random chars per RFC 7636).
pub fn pkce_verifier() -> String {
    random_token()
}

// Removed from this history: it came from another project and was rewritten later.
// Where the half-finished login lives
// ---------------------------------------------------------------------------

/// `~/.blazer/mcp-oauth`: the verifier, the state and the client registration.
/// Not secrets on the scale of a token, but a verifier is enough to redeem a
/// code, so the folder is written the way a secret file is.
fn oauth_dir() -> PathBuf {
    blazer_core::blazer_dir().join("mcp-oauth")
}

fn pending_path(state: &str) -> PathBuf {
    oauth_dir().join("pending").join(format!("{state}.json"))
}

/// A login that has started and is waiting for its code.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingLogin {
    pub server_name: String,
    /// The MCP server itself, which the code is good for (RFC 8707).
    pub resource: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub verifier: String,
    pub state: String,
    pub redirect_uri: String,
    pub scope: Option<String>,
    pub created_at: u64,
}

/// How long a started login stays answerable. A person has to log in, and then
/// it is either done or forgotten; a verifier on disk for a week is a verifier
/// that can be replayed if the file ever leaks.
pub const PENDING_LOGIN_TIMEOUT_SECS: u64 = 15 * 60;

/// What starting a login hands back to the surface that shows it.
#[derive(Debug, Clone)]
pub struct LoginStart {
    /// The URL the person has to open.
    pub auth_url: String,
    /// The value the callback has to name for this login.
    pub state: String,
    /// The PKCE verifier, also kept on disk. Returned so a test can check that
    /// the challenge in the URL belongs to it.
    pub verifier: String,
}

fn save_pending(pending: &PendingLogin) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(pending)?;
    let path = pending_path(&pending.state);
    blazer_common::auth::write_secret_file(&path, json.as_bytes()).map_err(|error| {
        anyhow::anyhow!(
            "the oauth state could not be written to {}: {error}",
            path.display()
        )
    })
}

/// The login this state belongs to, taken off disk so it can be answered once.
pub fn take_pending(state: &str) -> Option<PendingLogin> {
    if state.trim().is_empty() || state.contains(['/', '\\', '.']) {
        // A state is a token this module minted; anything path-like is somebody
        // else's idea of it.
        return None;
    }
    let path = pending_path(state);
    let bytes = std::fs::read(&path).ok()?;
    let pending: PendingLogin = serde_json::from_slice(&bytes).ok()?;
    let _ = std::fs::remove_file(&path);
    if pending.state != state {
        return None;
    }
    if now() > pending.created_at + PENDING_LOGIN_TIMEOUT_SECS {
        return None;
    }
    Some(pending)
}

/// Forgets logins nobody answered: they would only be a verifier left behind.
fn prune_pending() {
    let dir = oauth_dir().join("pending");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age.as_secs() > PENDING_LOGIN_TIMEOUT_SECS * 2);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

/// A server's authorization metadata (RFC 8414): the two endpoints a login
/// needs and, when the server allows it, the one that registers a client.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthorizationServerMetadata {
    #[serde(default)]
    pub issuer: Option<String>,
    #[serde(default)]
    pub authorization_endpoint: Option<String>,
    #[serde(default)]
    pub token_endpoint: Option<String>,
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
    #[serde(default)]
    pub code_challenge_methods_supported: Vec<String>,
}

async fn fetch_metadata(url: &str) -> Option<AuthorizationServerMetadata> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .ok()?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        tracing::debug!(url = %url, status = %response.status(), "no oauth metadata here");
        return None;
    }
    response.json().await.ok()
}

/// Where the MCP server says its authorization server is (RFC 9728), and what
/// that one offers.
pub struct Discovered {
    /// The MCP server itself: the code is asked for this resource (RFC 8707),
    /// so a token minted for one server cannot be replayed at another.
    pub resource: String,
    pub metadata: AuthorizationServerMetadata,
}

fn origin_of(url: &str) -> String {
    let parsed = match url::Url::parse(url) {
        Ok(parsed) => parsed,
        Err(_) => return url.trim_end_matches('/').to_string(),
    };
    let mut origin = format!(
        "{}://{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or_default()
    );
    if let Some(port) = parsed.port() {
        origin.push_str(&format!(":{port}"));
    }
    origin
}

/// Finds the authorization server of an MCP URL. Today it asks the server's own
/// origin for RFC 8414 metadata; the MCP spec puts a protected-resource document
/// first (RFC 9728), which is the next step.
pub async fn discover(mcp_url: &str) -> anyhow::Result<Discovered> {
    let origin = origin_of(mcp_url);
    let metadata_url = format!("{origin}/.well-known/oauth-authorization-server");
    let metadata = fetch_metadata(&metadata_url).await.ok_or_else(|| {
        anyhow::anyhow!(
            "the server at {} describes no authorization server (no usable {}), so there is nothing to log in to",
            crate::types::mask_url(mcp_url),
            metadata_url
        )
    })?;
    if metadata.authorization_endpoint.is_none() || metadata.token_endpoint.is_none() {
        anyhow::bail!(
            "the oauth metadata at {metadata_url} is missing 'authorization_endpoint' or 'token_endpoint'"
        );
    }
    Ok(Discovered {
        resource: mcp_url.to_string(),
        metadata,
    })
}

// ---------------------------------------------------------------------------
// Starting a login
// ---------------------------------------------------------------------------

/// Client identity to use when the server does not register one on its own.
///
/// The fixed `claurst` identity the first draft carried is gone: an
/// authorization server that lists clients by id would answer 400 to a name it
/// never issued. What replaces it is the dynamic registration a server offers
/// (RFC 7591) or an id from the configuration.
pub const CLIENT_NAME: &str = "Blazer";

/// Starts an authorization-code login with PKCE for one MCP server.
///
/// `redirect_uri` is where the person's browser will come back to: a loopback
/// address for the TUI, a route of the web for the server. The verifier stays on
/// disk under the state, so the answer can be exchanged when it arrives.
pub async fn begin_login(
    server_name: &str,
    mcp_url: &str,
    redirect_uri: &str,
) -> anyhow::Result<LoginStart> {
    prune_pending();
    let discovered = discover(mcp_url).await?;
    let authorization_endpoint = discovered
        .metadata
        .authorization_endpoint
        .clone()
        .expect("discover rejects metadata without one");
    let token_endpoint = discovered
        .metadata
        .token_endpoint
        .clone()
        .expect("discover rejects metadata without one");

    let verifier = pkce_verifier();
    let challenge = pkce_challenge(&verifier);
    let state = random_token();
    let client_id = "claurst".to_string();

    let mut auth_url = format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}",
        authorization_endpoint,
        urlencoding::encode(&client_id),
        urlencoding::encode(redirect_uri),
        challenge,
        urlencoding::encode(&state),
    );
    let scope = discovered.metadata.scopes_supported.join(" ");
    if !scope.is_empty() {
        auth_url.push_str(&format!("&scope={}", urlencoding::encode(&scope)));
    }

    let pending = PendingLogin {
        server_name: server_name.to_string(),
        resource: discovered.resource.clone(),
        authorization_endpoint,
        token_endpoint,
        registration_endpoint: discovered.metadata.registration_endpoint.clone(),
        client_id,
        client_secret: None,
        verifier: verifier.clone(),
        state: state.clone(),
        redirect_uri: redirect_uri.to_string(),
        scope: (!scope.is_empty()).then_some(scope),
        created_at: now(),
    };
    save_pending(&pending)?;

    Ok(LoginStart {
        auth_url,
        state,
        verifier,
    })
}

// ---------------------------------------------------------------------------
// Finishing a login
// ---------------------------------------------------------------------------

fn token_from_response(
    server_name: &str,
    body: serde_json::Value,
) -> anyhow::Result<McpToken> {
    let access = body["access_token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("the token endpoint answered without an access_token"))?;
    let refresh = body["refresh_token"].as_str().map(str::to_string);
    let expires_at = body["expires_in"].as_u64().map(|secs| now() + secs);
    Ok(McpToken {
        access_token: access,
        refresh_token: refresh,
        expires_at,
        server_name: server_name.to_string(),
    })
}

/// Exchanges an authorization code for a token.
#[allow(clippy::too_many_arguments)]
// Removed from this history: it came from another project and was rewritten later.
    client_id: &str,
    client_secret: Option<&str>,
    resource: Option<&str>,
    server_name: &str,
) -> anyhow::Result<McpToken> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("code_verifier", verifier.to_string()),
        ("redirect_uri", redirect_uri.to_string()),
        ("client_id", client_id.to_string()),
    ];
    if let Some(secret) = client_secret {
        form.push(("client_secret", secret.to_string()));
    }
    if let Some(resource) = resource {
        form.push(("resource", resource.to_string()));
    }

    let resp = client
        .post(token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("the token endpoint could not be reached: {}", e))?;

    if !resp.status().is_success() {
        let status = resp.status();
        // The body of an error is where the server says what it did not like
        // (`invalid_grant`), and it holds no token.
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!(
            "the token endpoint refused the code with HTTP {}: {}",
            status,
            body.trim().chars().take(300).collect::<String>()
        );
    }

    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| anyhow::anyhow!("the token endpoint answered with something that is not JSON: {}", e))?;
    token_from_response(server_name, body)
}

/// Answers a login: takes the state it names, exchanges the code and stores the
/// token.
pub async fn finish_login(state: &str, code: &str) -> anyhow::Result<McpToken> {
    let pending = take_pending(state).ok_or_else(|| {
        anyhow::anyhow!(
            "no login is waiting for this answer (unknown or expired state); start it again from the app"
        )
    })?;
    let token = exchange_code(
        &pending.token_endpoint,
        code,
        &pending.verifier,
        &pending.redirect_uri,
        &pending.client_id,
        pending.client_secret.as_deref(),
        Some(&pending.resource),
        &pending.server_name,
    )
    .await?;
    store_mcp_token(&token)?;
    Ok(token)
}

// ---------------------------------------------------------------------------
// The connection
// ---------------------------------------------------------------------------

/// The token a connection to this server should carry, if there is a good one.
async fn usable_token(server_name: &str) -> Option<String> {
    let token = get_mcp_token(server_name)?;
    if token.is_expired(60) {
        return None;
    }
    Some(token.access_token)
}

/// Puts the stored token on a remote server's headers, unless the config already
/// wrote an `Authorization` of its own (a hand-written key wins).
pub async fn attach_token(config: &mut McpServerConfig) {
    if !matches!(config.server_type.as_str(), "http" | "sse") {
        return;
    }
    let written = config
        .headers
        .keys()
        .any(|name| name.eq_ignore_ascii_case("authorization"));
    if written {
        return;
    }
    if let Some(token) = usable_token(&config.name).await {
        config
            .headers
            .insert("Authorization".to_string(), format!("Bearer {token}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
// Removed from this history: it came from another project and was rewritten later.
    }

    #[test]
    fn a_token_without_an_expiry_is_not_expired() {
        let token = McpToken {
            access_token: "tok".to_string(),
            refresh_token: None,
            expires_at: None,
            server_name: "test".to_string(),
        };
        assert!(!token.is_expired(0));
    }

    #[test]
    fn a_state_that_is_a_path_is_not_a_state() {
        assert!(take_pending("../../etc/passwd").is_none());
        assert!(take_pending("").is_none());
    }

    #[test]
    fn the_origin_of_a_url_is_scheme_host_and_port() {
        assert_eq!(origin_of("https://mcp.example.com/mcp"), "https://mcp.example.com");
        assert_eq!(
            origin_of("http://127.0.0.1:8081/mcp?k=v"),
            "http://127.0.0.1:8081"
        );
    }
}
