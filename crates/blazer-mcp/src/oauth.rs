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

use crate::types::{McpServerConfig, OAuthClientConfig};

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

/// An OAuth token for one MCP server, with the refresh token when there is one.
#[derive(Clone, Serialize, Deserialize)]
pub struct McpToken {
    /// The bearer value sent on every request.
    pub access_token: String,
    /// Used to obtain a new token once this one expires.
    pub refresh_token: Option<String>,
    /// Unix seconds at which the access token stops being good.
    pub expires_at: Option<u64>,
    /// The MCP server this token was issued for.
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
            signin: None,
            client_id: None,
            host_id: None,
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

/// Whether a failure is a server asking for a token: the 401 of a protected
/// resource (RFC 9728 §3.1), which is the MCP's way of saying "sign in".
///
/// The transport writes the status into its message and every layer above keeps
/// it as text, so this is what the manager reads. Deliberately narrow: a 403 is
/// a key that is wrong or a server that takes none, and a 500 is a server
/// having a bad day — neither is a login to offer.
pub fn is_token_challenge(text: &str) -> bool {
    text.contains("401 Unauthorized")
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

/// The `S256` code challenge for a PKCE verifier (RFC 7636 §4.2): the base64url
/// encoding, without padding, of the SHA-256 digest of the verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

// ---------------------------------------------------------------------------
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

/// What a server publishes about itself as a resource (RFC 9728): the address
/// that is an audience for the token, and who issues it.
///
/// A server that names its own origin as the authorization server needs neither
/// field, and one that publishes nothing at all is where the metadata at its own
/// origin is still worth a try: that is how the servers that predate the RFC
/// describe themselves.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProtectedResourceMetadata {
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub authorization_servers: Vec<String>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

fn http_client() -> anyhow::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|error| anyhow::anyhow!("no http client for oauth discovery: {error}"))
}

async fn get_json(client: &reqwest::Client, url: &str) -> Option<serde_json::Value> {
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        tracing::debug!(
            url = %blazer_common::redact::redact_url(url),
            status = %response.status(),
            "nothing to read here"
        );
        return None;
    }
    response.json().await.ok()
}

/// The addresses a resource may publish its document at, in the order the RFC
/// 9728 asks for: under its own path when it lives under one, then at the root.
fn protected_resource_urls(mcp_url: &str) -> Vec<String> {
    let origin = origin_of(mcp_url);
    let path = url::Url::parse(mcp_url)
        .map(|parsed| parsed.path().trim_end_matches('/').to_string())
        .unwrap_or_default();
    let mut urls = Vec::new();
    if !path.is_empty() && path != "/" {
        urls.push(format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ));
    }
    urls.push(format!("{origin}/.well-known/oauth-protected-resource"));
    urls
}

/// The `resource_metadata` a 401 points at (RFC 9728 §3.1): the other place a
/// server may say where its document is, and the only one some of them use.
async fn metadata_url_from_challenge(client: &reqwest::Client, mcp_url: &str) -> Option<String> {
    // An MCP client would send `initialize`; the server answers 401 before it
    // reads a word of it, which is the whole point of asking this way.
    let response = client
        .post(mcp_url)
        .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
        .json(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {},
        }))
        .send()
        .await
        .ok()?;
    if response.status() != reqwest::StatusCode::UNAUTHORIZED {
        return None;
    }
    let challenge = response.headers().get(reqwest::header::WWW_AUTHENTICATE)?;
    let challenge = challenge.to_str().ok()?;
    let start = challenge.find("resource_metadata=\"")? + "resource_metadata=\"".len();
    let rest = &challenge[start..];
    let end = rest.find('"')?;
    let url = &rest[..end];
    (!url.trim().is_empty()).then(|| url.trim().to_string())
}

/// Reads where a resource says its authorization server is, trying the
/// well-known addresses and then the challenge of its 401.
async fn protected_resource(
    client: &reqwest::Client,
    mcp_url: &str,
    asked: &mut Vec<String>,
) -> Option<ProtectedResourceMetadata> {
    for url in protected_resource_urls(mcp_url) {
        asked.push(url.clone());
        if let Some(document) = get_json(client, &url).await {
            if let Ok(metadata) = serde_json::from_value::<ProtectedResourceMetadata>(document) {
                return Some(metadata);
            }
        }
    }
    let url = metadata_url_from_challenge(client, mcp_url).await?;
    asked.push(url.clone());
    let document = get_json(client, &url).await?;
    serde_json::from_value::<ProtectedResourceMetadata>(document).ok()
}

/// The authorization server's own description, at the two addresses it may live
/// at: RFC 8414's, and the OpenID one many providers publish instead.
async fn authorization_server_metadata(
    client: &reqwest::Client,
    base: &str,
    asked: &mut Vec<String>,
) -> Option<AuthorizationServerMetadata> {
    let base = base.trim_end_matches('/');
    for url in [
        format!("{base}/.well-known/oauth-authorization-server"),
        format!("{base}/.well-known/openid-configuration"),
    ] {
        asked.push(url.clone());
        if let Some(document) = get_json(client, &url).await {
            if let Ok(metadata) = serde_json::from_value::<AuthorizationServerMetadata>(document) {
                return Some(metadata);
            }
        }
    }
    None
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

/// Who authorizes an MCP server, and what a login has to ask for.
pub struct Discovered {
    /// The audience the code is asked for (RFC 8707), so a token minted for one
    /// server cannot be replayed at another. Comes from the resource document
    /// when it says it, and is the MCP url otherwise.
    pub resource: String,
    pub metadata: AuthorizationServerMetadata,
    /// What the login should ask for: the resource's list first, then the
    /// authorization server's own.
    pub scopes: Vec<String>,
}

/// Finds who authorizes an MCP server, the way the MCP spec says:
///
/// 1. the resource's own document (RFC 9728), at its well-known address or in
///    the challenge of its 401, names the authorization servers;
/// 2. that one describes itself (RFC 8414) with the endpoints the login needs;
///
/// and, for a server that publishes nothing, the origin it lives at is asked
/// directly — which is what the first draft did for every server.
pub async fn discover(mcp_url: &str) -> anyhow::Result<Discovered> {
    let client = http_client()?;
    let mut asked: Vec<String> = Vec::new();

    let mut resource = mcp_url.to_string();
    let mut scopes: Vec<String> = Vec::new();
    let mut servers: Vec<String> = Vec::new();

    if let Some(document) = protected_resource(&client, mcp_url, &mut asked).await {
        resource = document.resource.unwrap_or(resource);
        scopes = document.scopes_supported;
        servers = document.authorization_servers;
    }
    if servers.is_empty() {
        servers.push(origin_of(mcp_url));
    }

    let mut refused = Vec::new();
    for server in &servers {
        let Some(metadata) = authorization_server_metadata(&client, server, &mut asked).await
        else {
            refused.push(format!("{server} describes no authorization server"));
            continue;
        };
        // Blazer only speaks the hashed challenge. A server that lists its
        // methods and does not offer S256 would take the login and refuse the
        // code afterwards; a server that lists nothing is given the benefit of
        // the doubt, because PKCE is mandatory for public clients anyway.
        let methods = &metadata.code_challenge_methods_supported;
        if !methods.is_empty() && !methods.iter().any(|method| method == "S256") {
            refused.push(format!(
                "{server} offers no S256 code challenge (it lists: {})",
                methods.join(", ")
            ));
            continue;
        }
        if metadata.authorization_endpoint.is_none() || metadata.token_endpoint.is_none() {
            refused.push(format!(
                "{server} describes no authorization_endpoint or token_endpoint"
            ));
            continue;
        }
        if scopes.is_empty() {
            scopes = metadata.scopes_supported.clone();
        }
        return Ok(Discovered {
            resource,
            metadata,
            scopes,
        });
    }

    refused.push(format!("tried: {}", asked.join(", ")));
    anyhow::bail!(
        "the server at {} cannot be logged in to: {}",
        crate::types::mask_url(mcp_url),
        refused.join("; ")
    )
}

// ---------------------------------------------------------------------------
// Starting a login
// ---------------------------------------------------------------------------

/// The name Blazer sends when it registers itself with an authorization
/// server (RFC 7591). A server that does not register clients needs an id
/// written in the configuration instead.
pub const CLIENT_NAME: &str = "Blazer";

/// A client the authorization server knows, either because it registered it
/// itself (RFC 7591) or because a person wrote the id in `mcp.json`.
///
/// It is kept under `~/.blazer/mcp-oauth/clients/`, written 0600 when it holds
/// a secret, so the next login — and every refresh after it — uses the same
/// client instead of registering a new one at every turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientRegistration {
    pub client_id: String,
    pub client_secret: Option<String>,
    /// The two endpoints this registration belongs to. A server that moved its
    /// authorization server is a different one, and its registration is no
    /// good there.
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    /// The address this client was registered to come back to.
    ///
    /// An authorization server refuses a `redirect_uri` it does not know, and
    /// the two surfaces come back to different ones: the TUI to a port of
    /// `127.0.0.1`, the server to its own `/api/mcp/oauth/callback`. Reusing a
    /// registration made for the other one sends the browser to a page the
    /// server never accepts, so the address is part of what the registration is
    /// for. A file written before this field existed answers `None`, which is
    /// not the address asked for and registers again — once.
    #[serde(default)]
    pub redirect_uri: Option<String>,
}

/// A name a server's own files can be called: anything that is not a letter or
/// a digit becomes one dash, so two servers cannot land on the same file by
/// accident when their names differ only in punctuation.
fn slug(name: &str) -> String {
    let mut slug: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    // A name made only of punctuation is not a name, and neither is nothing.
    if slug.trim_matches('-').is_empty() {
        slug = "server".to_string();
    }
    slug
}

fn client_path(server_name: &str) -> PathBuf {
    oauth_dir()
        .join("clients")
        .join(format!("{}.json", slug(server_name)))
}

pub fn get_client(server_name: &str) -> Option<ClientRegistration> {
    let bytes = std::fs::read(client_path(server_name)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Keeps the client of a login, so the next login and every refresh use the
/// same one instead of asking the server to register another.
pub fn store_client(server_name: &str, client: &ClientRegistration) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(client)?;
    let path = client_path(server_name);
    blazer_common::auth::write_secret_file(&path, json.as_bytes()).map_err(|error| {
        anyhow::anyhow!(
            "the oauth client could not be written to {}: {error}",
            path.display()
        )
    })
}

/// Registers this client at the server (RFC 7591) and keeps what it issues.
///
/// The request says what the protocol wants a public client to say: a name, the
/// address the person comes back to, the grant it will use and that it holds no
/// secret. The answer is the identifier everything from then on is asked under.
async fn register_client(
    server_name: &str,
    client: &reqwest::Client,
    registration_endpoint: &str,
    authorization_endpoint: &str,
    token_endpoint: &str,
    redirect_uri: &str,
) -> anyhow::Result<ClientRegistration> {
    let response = client
        .post(registration_endpoint)
        .json(&serde_json::json!({
            "client_name": CLIENT_NAME,
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
            "application_type": "native",
        }))
        .send()
        .await
        .map_err(|error| {
            anyhow::anyhow!(
                "registering this client at {registration_endpoint} failed: {error}"
            )
        })?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!(
            "the registration endpoint refused this client with HTTP {status}: {}",
            body.trim().chars().take(300).collect::<String>()
        );
    }
    let body: serde_json::Value = serde_json::from_str(&body)
        .map_err(|error| anyhow::anyhow!("the registration answer is not JSON: {error}"))?;
    let client_id = body["client_id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("the registration answer carries no client_id"))?;
    let registration = ClientRegistration {
        client_id,
        client_secret: body["client_secret"].as_str().map(str::to_string),
        authorization_endpoint: authorization_endpoint.to_string(),
        token_endpoint: token_endpoint.to_string(),
        redirect_uri: Some(redirect_uri.to_string()),
    };
    store_client(server_name, &registration)?;
    Ok(registration)
}

/// The client of this login: the one that was registered before, the one the
/// configuration names, or a new registration — in that order.
async fn client_for(
    server_name: &str,
    http: &reqwest::Client,
    metadata: &AuthorizationServerMetadata,
    authorization_endpoint: &str,
    token_endpoint: &str,
    redirect_uri: &str,
    configured: Option<&OAuthClientConfig>,
) -> anyhow::Result<ClientRegistration> {
    // A person who wrote an id in `mcp.json` is the one who knows: it wins over
    // whatever was registered before, which may belong to a client they removed.
    if let Some(configured) = configured {
        if let Some(client_id) = configured
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            return Ok(ClientRegistration {
                client_id: client_id.to_string(),
                client_secret: configured
                    .client_secret
                    .clone()
                    .filter(|secret| !secret.trim().is_empty()),
                authorization_endpoint: authorization_endpoint.to_string(),
                token_endpoint: token_endpoint.to_string(),
                redirect_uri: Some(redirect_uri.to_string()),
            });
        }
    }

    if let Some(previous) = get_client(server_name) {
        // The same server, and the same way back: a client registered for
        // another address is refused at the browser, so it is not reusable.
        let same_server = previous.authorization_endpoint == authorization_endpoint
            && previous.token_endpoint == token_endpoint
            && previous.redirect_uri.as_deref() == Some(redirect_uri);
        if same_server {
            return Ok(previous);
        }
    }

    let Some(endpoint) = metadata.registration_endpoint.as_deref() else {
        anyhow::bail!(
            "'{server_name}' does not register clients on its own, so a client has to be written in mcp.json: \"oauth\": {{ \"clientId\": \"…\" }} (with \"clientSecret\" when the server issued one)"
        );
    };
    register_client(
        server_name,
        http,
        endpoint,
        authorization_endpoint,
        token_endpoint,
        redirect_uri,
    )
    .await
}

/// Starts an authorization-code login with PKCE for one MCP server.
///
/// `redirect_uri` is where the person's browser will come back to: a loopback
/// address for the TUI, a route of the web for the server. The verifier stays on
/// disk under the state, so the answer can be exchanged when it arrives.
/// `configured` is the server's `oauth` block from `mcp.json`, when it has one.
pub async fn begin_login(
    server_name: &str,
    mcp_url: &str,
    redirect_uri: &str,
    configured: Option<&OAuthClientConfig>,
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

    let http = http_client()?;
    let client = client_for(
        server_name,
        &http,
        &discovered.metadata,
        &authorization_endpoint,
        &token_endpoint,
        redirect_uri,
        configured,
    )
    .await?;

    let verifier = pkce_verifier();
    let challenge = pkce_challenge(&verifier);
    let state = random_token();

    let mut auth_url = format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}",
        authorization_endpoint,
        urlencoding::encode(&client.client_id),
        urlencoding::encode(redirect_uri),
        challenge,
        urlencoding::encode(&state),
    );
    let scope = configured
        .and_then(|configured| configured.scopes.clone())
        .filter(|scopes| !scopes.is_empty())
        .unwrap_or_else(|| discovered.scopes.clone())
        .join(" ");
    if !scope.is_empty() {
        auth_url.push_str(&format!("&scope={}", urlencoding::encode(&scope)));
    }
    auth_url.push_str(&format!(
        "&resource={}",
        urlencoding::encode(&discovered.resource)
    ));

    // The client outlives this login: the token that comes back is renewed with
    // it, so it is written down before the person is sent anywhere.
    store_client(server_name, &client)?;

    let pending = PendingLogin {
        server_name: server_name.to_string(),
        resource: discovered.resource.clone(),
        authorization_endpoint,
        token_endpoint,
        registration_endpoint: discovered.metadata.registration_endpoint.clone(),
        client_id: client.client_id,
        client_secret: client.client_secret,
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
// The way back: a loopback listener for the TUI
// ---------------------------------------------------------------------------

/// How long a login is waited for before the listener gives up. A person has to
/// open the browser and log in; five minutes is enough, and a port left open
/// forever is not.
pub const CALLBACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// A port of this machine for the browser to come back to, and the address to
/// send the authorization server.
pub struct Loopback {
    pub redirect_uri: String,
    /// Where the answer will arrive. Also handed out whole so a surface can
    /// wait on it without borrowing anything.
    pub listener: tokio::net::TcpListener,
}

/// Binds a loopback port for a login.
///
/// The TUI is a program on the person's own machine, so `127.0.0.1` is an
/// address the browser can reach — which is what the server cannot say, its
/// callback having to come through the web instead.
pub async fn loopback() -> anyhow::Result<Loopback> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| anyhow::anyhow!("no loopback port for the login: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| anyhow::anyhow!("the loopback port has no address: {error}"))?
        .port();
    Ok(Loopback {
        redirect_uri: format!("http://127.0.0.1:{port}/callback"),
        listener,
    })
}

/// The page the person sees in the browser once the login is over. Both
/// languages, because whoever is looking did not choose one here.
fn callback_page(title: &str, detail_es: &str, detail_en: &str) -> String {
    format!(
        "<!doctype html><html lang=\"es\"><head><meta charset=\"utf-8\">\
<title>Blazer · MCP</title><style>\
body{{font-family:system-ui,sans-serif;margin:3rem;line-height:1.6;color:#1b1b1b;max-width:40rem}}\
h1{{font-size:1.4rem}}p{{margin:0.4rem 0}}[lang=en]{{color:#555}}\
</style></head><body><h1>{title}</h1><p>{detail_es}</p>\
<p lang=\"en\">{detail_en}</p></body></html>"
    )
}

/// Waits for the browser to come back with the code, and answers it with a page
/// a person can read.
///
/// Everything that arrives that is not a code — the `error` a server sends when
/// the login was refused, a request with no state — is answered and returned as
/// an error, so the surface can say what happened instead of exchanging
/// nothing.
pub async fn wait_for_callback(
    listener: tokio::net::TcpListener,
    timeout: std::time::Duration,
) -> anyhow::Result<(String, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut socket, _) = tokio::time::timeout(timeout, listener.accept())
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "nobody came back from the browser in {} minutes; start the login again",
                timeout.as_secs() / 60
            )
        })?
        .map_err(|error| anyhow::anyhow!("the loopback port could not be read: {error}"))?;

    let mut request = vec![0u8; 8192];
    let read = tokio::time::timeout(timeout, socket.read(&mut request))
        .await
        .map_err(|_| anyhow::anyhow!("the browser opened the callback and said nothing"))?
        .map_err(|error| anyhow::anyhow!("the callback could not be read: {error}"))?;
    let request = String::from_utf8_lossy(&request[..read]);
    let target = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or_default();

    // A relative target, parsed against a base that only exists to be a base.
    let query = url::Url::parse("http://127.0.0.1/")
        .and_then(|base| base.join(target))
        .map(|url| {
            url.query_pairs()
                .into_owned()
                .collect::<std::collections::HashMap<String, String>>()
        })
        .unwrap_or_default();

    let answered = |page: String, ok: bool| async move {
        let _ = socket
            .write_all(
                format!(
                    "HTTP/1.1 {} OK\r\ncontent-type: text/html; charset=utf-8\r\n\
content-length: {}\r\nconnection: close\r\n\r\n{}",
                    if ok { 200 } else { 400 },
                    page.len(),
                    page
                )
                .as_bytes(),
            )
            .await;
        let _ = socket.shutdown().await;
    };

    if let Some(error) = query.get("error") {
        let description = query
            .get("error_description")
            .map(String::as_str)
            .unwrap_or("no explanation was given");
        answered(
            callback_page(
                "No se pudo conectar",
                "El servidor no ha autorizado el acceso. Puedes cerrar esta pestaña y volver a Blazer.",
                "The server did not authorize access. You can close this tab and go back to Blazer.",
            ),
            false,
        )
        .await;
        anyhow::bail!("the authorization server refused the login: {error} ({description})");
    }

    let (Some(code), Some(state)) = (query.get("code"), query.get("state")) else {
        answered(
            callback_page(
                "Falta algo",
                "La respuesta no traía el código y el estado de la petición. Empieza el inicio de sesión otra vez desde Blazer.",
                "The answer carried no code and state. Start the login again from Blazer.",
            ),
            false,
        )
        .await;
        anyhow::bail!("the callback came without a code and a state");
    };

    answered(
        callback_page(
            "Conectado",
            "Ya está: puedes cerrar esta pestaña y volver a Blazer.",
            "Connected: you can close this tab and go back to Blazer.",
        ),
        true,
    )
    .await;
    Ok((code.clone(), state.clone()))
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

/// Exchanges an authorization code for an access token.
#[allow(clippy::too_many_arguments)]
pub async fn exchange_code(
    token_endpoint: &str, code: &str, verifier: &str, redirect_uri: &str,
    client_id: &str, client_secret: Option<&str>, resource: Option<&str>, server_name: &str,
) -> anyhow::Result<McpToken> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let mut fields: Vec<(&str, String)> = vec![
        ("grant_type", "authorization_code".into()),
        ("code", code.into()),
        ("code_verifier", verifier.into()),
        ("redirect_uri", redirect_uri.into()),
        ("client_id", client_id.into()),
    ];
    if let Some(secret) = client_secret {
        fields.push(("client_secret", secret.into()));
    }
    if let Some(resource) = resource {
        fields.push(("resource", resource.into()));
    }
    let response = http
        .post(token_endpoint)
        .form(&fields)
        .send()
        .await
        .map_err(|error| {
            anyhow::anyhow!("the token endpoint could not be reached: {error}")
        })?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!(
            "the token endpoint refused the code with HTTP {}: {}",
            status,
            body.trim().chars().take(300).collect::<String>()
        );
    }
    let body: serde_json::Value = response.json().await.map_err(|error| {
        anyhow::anyhow!("the token endpoint answered with something that is not JSON: {error}")
    })?;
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
/// Renews a token with the refresh token the server issued.
///
/// A refresh token is the only thing that makes a login outlive its access
/// token: without this, an hour after connecting every call answers 401 until
/// somebody logs in again by hand.
pub async fn refresh_mcp_token(server_name: &str) -> anyhow::Result<McpToken> {
    let stored = get_mcp_token(server_name)
        .ok_or_else(|| anyhow::anyhow!("no token is stored for '{server_name}'"))?;
    let refresh = stored
        .refresh_token
        .clone()
        .ok_or_else(|| anyhow::anyhow!("the token for '{server_name}' has no refresh token"))?;
    let client = get_client(server_name).ok_or_else(|| {
        anyhow::anyhow!(
            "the login of '{server_name}' has no client on record to renew it with; log in again"
        )
    })?;

    let http = http_client()?;
    let mut form = vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh.clone()),
        ("client_id", client.client_id.clone()),
    ];
    if let Some(secret) = &client.client_secret {
        form.push(("client_secret", secret.clone()));
    }

    let response = http
        .post(&client.token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|error| anyhow::anyhow!("the token endpoint could not be reached: {error}"))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        let error = parsed["error"].as_str().unwrap_or_default();
        // A refresh token the server does not take any more is a login it
        // revoked: keeping it only means one 401 per turn, with nothing
        // saying why. The rest of the failures are worth another try later.
        if matches!(error, "invalid_grant" | "invalid_client" | "unauthorized_client") {
            let _ = remove_mcp_token(server_name);
        }
        anyhow::bail!(
            "renewing the token of '{server_name}' was refused ({error}): {}",
            parsed["error_description"]
                .as_str()
                .unwrap_or_else(|| body.trim())
                .chars()
                .take(300)
                .collect::<String>()
        );
    }
    let parsed: serde_json::Value = serde_json::from_str(&body)
        .map_err(|error| anyhow::anyhow!("the token answer is not JSON: {error}"))?;
    let mut token = token_from_response(server_name, parsed)?;
    // A server that does not issue a new refresh token means the old one is
    // still the one to use.
    if token.refresh_token.is_none() {
        token.refresh_token = Some(refresh);
    }
    store_mcp_token(&token)?;
    Ok(token)
}

/// The token a request to this server should carry.
///
/// `Ok(None)` means there is none, or the one there was is gone for good: log
/// in. A token past its expiry is renewed here, so a connection never carries a
/// token that is about to die.
pub async fn access_token(server_name: &str) -> anyhow::Result<Option<String>> {
    let Some(token) = get_mcp_token(server_name) else {
        return Ok(None);
    };
    if !token.is_expired(60) {
        return Ok(Some(token.access_token));
    }
    if token.refresh_token.is_none() {
        return Ok(None);
    }
    match refresh_mcp_token(server_name).await {
        Ok(renewed) => Ok(Some(renewed.access_token)),
        Err(error) => {
            tracing::warn!(
                server = %server_name,
                error = %error,
                "the MCP token could not be renewed; the server will need a login"
            );
            Ok(None)
        }
    }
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
    let token = match access_token(&config.name).await {
        Ok(token) => token,
        Err(error) => {
            tracing::warn!(server = %config.name, error = %error, "no MCP token to attach");
            None
        }
    };
    if let Some(token) = token {
        config
            .headers
            .insert("Authorization".to_string(), format!("Bearer {token}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_length() {
        let challenge = pkce_challenge("abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG");
        assert!(!challenge.is_empty());
        assert_eq!(challenge.len(), 43, "S256 produces 43 base64url characters");
        assert!(!challenge.contains('='), "no padding is added");
    }

    #[test]
    fn pkce_challenge_is_the_rfc_7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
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
