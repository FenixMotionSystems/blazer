use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::lang::pick;
use crate::tx;

/// Reserved `AuthStore` provider id under which the Exa web-search API key is stored.
/// Not an inference provider — a tool credential that happens to reuse the same store.
pub const EXA_PROVIDER_ID: &str = "exa";
/// Reserved `AuthStore` provider id for the bearer token used by blazer-server.
pub const BLAZER_SERVER_PROVIDER_ID: &str = "blazer-server";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StoredCredential {
    ApiKey {
        key: String,
    },
    OAuthToken {
        access: String,
        #[serde(default)]
        refresh: Option<String>,
        #[serde(default)]
        expires: Option<u64>,
        /// Provider-specific account handle that has to ride along with the
        /// token — for ChatGPT, the `ChatGPT-Account-ID` header the
        /// subscription backend requires. Absent on every credential written
        /// before this existed, and on providers that need no such thing.
        #[serde(default)]
        account_id: Option<String>,
        /// Which sign-in path issued this token. `"codex"` for the path
        /// Blazer has used until now (and for every credential written before
        /// this field existed, which is why absent reads as `codex`); the
        /// ChatGPT plan's own path stores `"official"`.
        ///
        /// Kept as a string here on purpose: the credential store is shared by
        /// every provider and must not grow a dependency on one of them.
        /// `chatgpt_oauth::SignInMethod` is what interprets it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signin: Option<String>,
        /// The client id the issuer handed out during dynamic registration
        /// (the official path). `None` for an API key and for the Codex path,
        /// whose client id is a constant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_id: Option<String>,
        /// The machine this credential belongs to, as the issuer knows it
        /// (`ext_agent_host_id`). Rotating it means the account sees a new
        /// machine, so it is written once and copied with the credential when a
        /// server imports a login.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_id: Option<String>,
    },
}

impl StoredCredential {
    fn primary_secret(&self) -> Option<String> {
        match self {
            StoredCredential::ApiKey { key } => Some(key.trim().to_string()),
            StoredCredential::OAuthToken { access, .. } => Some(access.trim().to_string()),
        }
        .filter(|value| !value.is_empty())
    }

    /// The sign-in path named on an OAuth credential, if it names one.
    ///
    /// `None` covers both an API key and any credential written before the
    /// field existed; callers treat those as the path they were already using.
    pub fn signin(&self) -> Option<&str> {
        match self {
            StoredCredential::OAuthToken { signin, .. } => signin.as_deref(),
            StoredCredential::ApiKey { .. } => None,
        }
    }

    /// The client id the issuer issued for this credential. Only the ChatGPT
    /// plan's path has one.
    pub fn client_id(&self) -> Option<&str> {
        match self {
            StoredCredential::OAuthToken { client_id, .. } => client_id.as_deref(),
            StoredCredential::ApiKey { .. } => None,
        }
    }

    /// The machine this credential speaks for.
    pub fn host_id(&self) -> Option<&str> {
        match self {
            StoredCredential::OAuthToken { host_id, .. } => host_id.as_deref(),
            StoredCredential::ApiKey { .. } => None,
        }
    }

    /// Overwrite the machine id, leaving every other field alone. Used by the
    /// server when it imports a login: the tokens travel, the machine does not.
    pub fn set_host_id(&mut self, host: &str) {
        if let StoredCredential::OAuthToken { host_id, .. } = self {
            *host_id = Some(host.trim().to_string()).filter(|value| !value.is_empty());
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthStore {
    #[serde(default)]
    pub namespaces: BTreeMap<String, BTreeMap<String, StoredCredential>>,
}

fn normalize_scope(value: &str) -> Option<String> {
    let normalized = value.trim().to_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

/// Where the credential store lives (`~/.blazer/auth.json`, or the file named
/// by `BLAZER_AUTH_FILE`). Public so the tool layer can keep it out of what the
/// model reads.
pub fn auth_store_path() -> Option<PathBuf> {
    default_auth_store_path()
}

/// `BLAZER_AUTH_FILE` moves the store; nothing else does. `CODEX_AUTH_FILE`
/// used to, and it won over the documented variable, so a leftover from another
/// tool could quietly point Blazer at a file of its own.
fn default_auth_store_path() -> Option<PathBuf> {
    std::env::var_os("BLAZER_AUTH_FILE")
        .map(PathBuf::from)
        .or_else(|| Some(crate::machine_guard::blazer_dir().join("auth.json")))
}

/// Write `contents` to `path` securely: create a sibling temp file with mode
/// 0600 FROM THE START (so secrets are never momentarily world-readable, as they
/// would be if we wrote with the umask then chmod'd), then atomically rename over
/// the target — which also makes the update crash-safe (a partial write can't
/// corrupt the file). Use for ANY on-disk secret: API keys, OAuth tokens, etc.
pub fn write_secret_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let dir = path
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secret");
    // One temp name per write, not per process. Two threads saving the same
    // store used to write the same temporary file: the first to rename took it
    // and the second's rename failed with ENOENT, so a token written while
    // another one was being written was simply lost.
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(
        ".{}.{}.{}.tmp",
        file_name,
        std::process::id(),
        serial
    ));

    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(contents)?;
        file.sync_all().ok();
        Ok(())
    })();

    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn write_auth_store(path: &Path, store: &AuthStore) -> Result<()> {
    let payload = serde_json::to_string_pretty(store).context("serializing auth store to json")?;
    write_secret_file(path, payload.as_bytes())
        .with_context(|| format!("writing auth store {}", path.display()))?;
    Ok(())
}

pub fn auth_lookup_namespaces(primary: Option<&str>) -> Vec<String> {
    let mut namespaces = Vec::new();
    if let Some(primary) = primary.and_then(normalize_scope) {
        namespaces.push(primary);
    }
    if !namespaces.iter().any(|value| value == "shared") {
        namespaces.push("shared".into());
    }
    namespaces
}

impl AuthStore {
    pub fn load() -> Result<Self> {
        let Some(path) = default_auth_store_path() else {
            return Ok(Self::default());
        };
        Self::load_from_path(&path)
    }

    pub fn load_from_path(path: &PathBuf) -> Result<Self> {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", path.display()));
            }
        };

        serde_json::from_str(&content)
            .with_context(|| format!("parsing auth store {}", path.display()))
    }

    pub fn save(&self) -> Result<PathBuf> {
        let path =
            default_auth_store_path().context("auth store path is unavailable on this platform")?;
        self.save_to_path(&path)?;
        Ok(path)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        write_auth_store(path, self)
    }

    pub fn get(&self, namespace: &str, provider_id: &str) -> Option<&StoredCredential> {
        let namespace = normalize_scope(namespace)?;
        let provider_id = normalize_scope(provider_id)?;
        self.namespaces
            .get(&namespace)
            .and_then(|providers| providers.get(&provider_id))
    }

    pub fn get_api_key(&self, namespace: &str, provider_id: &str) -> Option<String> {
        self.get(namespace, provider_id)
            .and_then(StoredCredential::primary_secret)
    }

    pub fn set_api_key(&mut self, namespace: &str, provider_id: &str, key: &str) {
        let Some(namespace) = normalize_scope(namespace) else {
            return;
        };
        let Some(provider_id) = normalize_scope(provider_id) else {
            return;
        };
        let key = key.trim();
        if key.is_empty() {
            self.remove(namespace.as_str(), provider_id.as_str());
            return;
        }

        self.namespaces
            .entry(namespace)
            .or_default()
            .insert(provider_id, StoredCredential::ApiKey { key: key.into() });
    }

    /// The OAuth token in this slot, or `None` when it holds an API key (or
    /// nothing).
    ///
    /// Distinct from `get_api_key`, which happily returns an OAuth token's
    /// access string: that is right for "give me something to put in a header"
    /// and wrong here, because it drops the refresh token and the expiry — the
    /// two fields that make the credential renewable. Code that got a bare
    /// string back had no way to know the token dies in an hour.
    pub fn get_oauth_token(&self, namespace: &str, provider_id: &str) -> Option<&StoredCredential> {
        match self.get(namespace, provider_id) {
            Some(token @ StoredCredential::OAuthToken { .. }) => Some(token),
            _ => None,
        }
    }

    /// Store (or replace) the credential in this slot with an OAuth token.
    ///
    /// Replaces whatever was there, including an API key: re-linking an account
    /// must not leave the previous credential behind for something else to find.
    pub fn set_oauth_token(&mut self, namespace: &str, provider_id: &str, token: StoredCredential) {
        let Some(namespace) = normalize_scope(namespace) else {
            return;
        };
        let Some(provider_id) = normalize_scope(provider_id) else {
            return;
        };
        self.namespaces
            .entry(namespace)
            .or_default()
            .insert(provider_id, token);
    }

    pub fn remove(&mut self, namespace: &str, provider_id: &str) {
        let Some(namespace) = normalize_scope(namespace) else {
            return;
        };
        let Some(provider_id) = normalize_scope(provider_id) else {
            return;
        };

        if let Some(providers) = self.namespaces.get_mut(&namespace) {
            providers.remove(&provider_id);
            if providers.is_empty() {
                self.namespaces.remove(&namespace);
            }
        }
    }
}

pub fn resolve_provider_api_key(namespaces: &[String], provider_id: &str) -> Option<String> {
    let provider_id = normalize_scope(provider_id)?;
    let store = match AuthStore::load() {
        Ok(store) => store,
        Err(error) => {
            warn!("failed to load auth store: {}", error);
            return None;
        }
    };

    for namespace in namespaces {
        if let Some(key) = store.get_api_key(namespace, &provider_id) {
            return Some(key);
        }
    }

    None
}

/// Reserved `AuthStore` namespace for the credentials the built-in connectors
/// need: `github`, `figma`, the mail hub. One entry per connector, the same
/// shape the MCP logins use with their own `mcp` namespace.
pub const CONNECTORS_NAMESPACE: &str = "connectors";

/// A built-in connector's token, read from where the credential store keeps
/// credentials.
///
/// The store is `~/.blazer/auth.json` (`BLAZER_AUTH_FILE` moves it) and it
/// nests everything under `namespaces`. The connectors used to read a bare
/// `"github"` at the root of that file, which is not a shape Blazer ever
/// writes: the entry a person filed with `/key github` or by hand under a
/// namespace was invisible, and every call without an environment variable
/// failed as if no token existed.
///
/// `ids` are the names the token may be filed under, most specific first. The
/// lookup tries them in `connectors`, then in `shared` (a token that belongs to
/// every surface of the machine), and last in the flat root keys of a file
/// written by hand — the shape the old error messages recommended, kept
/// working for whoever followed them.
pub fn resolve_connector_secret(ids: &[&str]) -> Option<String> {
    let store = match AuthStore::load() {
        Ok(store) => store,
        Err(error) => {
            warn!("failed to load auth store: {}", error);
            return None;
        }
    };
    for namespace in [CONNECTORS_NAMESPACE, "shared"] {
        for id in ids {
            if let Some(secret) = store.get_api_key(namespace, id) {
                return Some(secret);
            }
        }
    }

    // A hand-written file: the connectors used to read these, so they still do.
    let path = auth_store_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    for id in ids {
        let Some(entry) = parsed.get(*id) else {
            continue;
        };
        let value = entry
            .as_str()
            .or_else(|| entry.get("token").and_then(|v| v.as_str()))
            .or_else(|| entry.get("key").and_then(|v| v.as_str()))
            .or_else(|| entry.get("api_key").and_then(|v| v.as_str()));
        let Some(value) = value else {
            continue;
        };
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

pub fn store_provider_api_key(namespace: &str, provider_id: &str, key: &str) -> Result<PathBuf> {
    let mut store = AuthStore::load()?;
    store.set_api_key(namespace, provider_id, key);
    store.save()
}

pub fn remove_provider_credential(namespace: &str, provider_id: &str) -> Result<PathBuf> {
    let mut store = AuthStore::load()?;
    store.remove(namespace, provider_id);
    store.save()
}

// ── Server session bootstrap (login → mint long-lived key) ───────────────────
// Shared by every persistent surface (TUI, FenixPad, Nexus) so the
// login → mint → store flow lives in ONE place instead of being reimplemented
// per surface. The surface only needs to call `login_and_mint_key` and then
// persist the result with `store_provider_api_key`.

/// Which kind of credential [`login_and_mint_key`] produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCredentialKind {
    /// A long-lived, revocable API key (preferred for persistent surfaces).
    ApiKey,
    /// The login JWT — fallback returned only when minting a key failed, so
    /// login never regresses to "no credential".
    SessionToken,
}

/// A credential obtained from a blazer-server, ready to persist with
/// [`store_provider_api_key`] under the surface namespace +
/// [`BLAZER_SERVER_PROVIDER_ID`].
#[derive(Debug, Clone)]
pub struct MintedCredential {
    pub value: String,
    pub kind: SessionCredentialKind,
}

/// Normalize a server URL to its HTTP API base: trim a trailing `/`, drop a
/// `/ws/chat` suffix, and map `ws(s)://` → `http(s)://`.
pub fn normalize_http_base_url(server_url: &str) -> String {
    let trimmed = server_url.trim().trim_end_matches('/');
    let without_ws = trimmed.strip_suffix("/ws/chat").unwrap_or(trimmed);
    without_ws
        .replacen("ws://", "http://", 1)
        .replacen("wss://", "https://", 1)
}

/// Log in with username/password against a blazer-server, then mint a
/// long-lived, revocable API key. Falls back to the login JWT when minting
/// fails so login never regresses. `server_url` may be the ws chat URL or an
/// http base — it is normalized internally.
pub async fn login_and_mint_key(
    server_url: &str,
    username: &str,
    password: &str,
    label: &str,
) -> std::result::Result<MintedCredential, String> {
    let base = normalize_http_base_url(server_url);
    let jwt = login_request(&base, username, password).await?;
    match create_api_key(&base, &jwt, label).await {
        Ok(key) => Ok(MintedCredential {
            value: key,
            kind: SessionCredentialKind::ApiKey,
        }),
        Err(_) => Ok(MintedCredential {
            value: jwt,
            kind: SessionCredentialKind::SessionToken,
        }),
    }
}

async fn login_request(
    base: &str,
    username: &str,
    password: &str,
) -> std::result::Result<String, String> {
    let url = format!("{}/api/auth/login", base);
    let resp = crate::access::apply_headers(reqwest::Client::new().post(&url))
        .json(&serde_json::json!({ "username": username, "password": password }))
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| tx!("could not connect to {url}: {e}", "no se pudo conectar a {url}: {e}"))?;
    let status = resp.status();
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| tx!("the server gave a non-JSON answer: {e}", "respuesta no-JSON del server: {e}"))?;
    if !status.is_success() {
        let err = body
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or(pick("invalid credentials", "credenciales inválidas"));
        return Err(err.to_string());
    }
    body.get("token")
        .and_then(|t| t.as_str())
        .map(str::to_string)
        .ok_or_else(|| tx!("the server returned no token", "el server no devolvió un token"))
}

async fn create_api_key(base: &str, jwt: &str, label: &str) -> std::result::Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = crate::access::apply_headers(
        client.post(format!("{}/api/auth/api-keys", base)).bearer_auth(jwt),
    )
    .json(&serde_json::json!({ "label": label }))
    .send()
    .await
    .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let payload: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    payload
        .get("key")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "missing key in response".to_string())
}

#[cfg(test)]
mod oauth_store_tests {
    use super::*;

    #[test]
    fn a_token_stored_for_the_server_is_invisible_to_the_tui() {
        // The namespaces are the whole point: in server mode the credential
        // lives on the server and the server spends that subscription, while a TUI in
        // direct mode holds its own. One leaking into the other's lookup would
        // mean a machine spending a subscription nobody pointed at it.
        let mut store = AuthStore::default();
        store.set_oauth_token(
            "server",
            "chatgpt",
            StoredCredential::OAuthToken {
                access: "at-server".into(),
                refresh: Some("rt-server".into()),
                expires: Some(1_000),
                account_id: None,
                signin: None,
                client_id: None,
                host_id: None,
            },
        );
        assert!(store.get_oauth_token("server", "chatgpt").is_some());
        assert!(store.get_oauth_token("tui", "chatgpt").is_none());
    }

    #[test]
    fn reading_back_a_token_keeps_the_refresh_and_the_expiry() {
        // `get_api_key` already returned the access token for OAuth entries, so
        // it looked like this worked — but it drops exactly the two fields that
        // make a token renewable, and a flow that cannot refresh is a flow that
        // silently dies in an hour.
        let mut store = AuthStore::default();
        store.set_oauth_token(
            "tui",
            "chatgpt",
            StoredCredential::OAuthToken {
                access: "at".into(),
                refresh: Some("rt".into()),
                expires: Some(4_242),
                account_id: None,
                signin: None,
                client_id: None,
                host_id: None,
            },
        );
        match store.get_oauth_token("tui", "chatgpt") {
            Some(StoredCredential::OAuthToken {
                access,
                refresh,
                expires,
                ..
            }) => {
                assert_eq!(access, "at");
                assert_eq!(refresh.as_deref(), Some("rt"));
                assert_eq!(*expires, Some(4_242));
            }
            other => panic!("expected an OAuth token, got {other:?}"),
        }
    }

    #[test]
    fn an_api_key_is_not_returned_as_an_oauth_token() {
        // Same slot, different kind. Handing an API key back as a token would
        // send code down the refresh path with nothing to refresh.
        let mut store = AuthStore::default();
        store.set_api_key("server", "chatgpt", "sk-plain");
        assert!(store.get_oauth_token("server", "chatgpt").is_none());
        assert_eq!(
            store.get_api_key("server", "chatgpt").as_deref(),
            Some("sk-plain")
        );
    }

    #[test]
    fn storing_a_token_replaces_whatever_was_in_that_slot() {
        // Re-linking an account must not leave the old credential behind.
        let mut store = AuthStore::default();
        store.set_api_key("server", "chatgpt", "sk-old");
        store.set_oauth_token(
            "server",
            "chatgpt",
            StoredCredential::OAuthToken {
                access: "at-new".into(),
                refresh: None,
                expires: None,
                account_id: None,
                signin: None,
                client_id: None,
                host_id: None,
            },
        );
        assert_eq!(
            store.get_api_key("server", "chatgpt").as_deref(),
            Some("at-new")
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn normalize_http_base_url_maps_ws_and_strips_ws_chat() {
        assert_eq!(normalize_http_base_url("http://h:8080/"), "http://h:8080");
        assert_eq!(
            normalize_http_base_url("ws://h:8080/ws/chat"),
            "http://h:8080"
        );
        assert_eq!(normalize_http_base_url("wss://h/ws/chat"), "https://h");
        assert_eq!(normalize_http_base_url("https://h:8181"), "https://h:8181");
        assert_eq!(normalize_http_base_url("  http://h/  "), "http://h");
    }

    /// One lock for the whole process, shared with every other test module that
    /// redirects the auth store through `BLAZER_AUTH_FILE`.
    ///
    /// `pub(crate)` rather than private on purpose: a second module defining its
    /// own lock would give two sets of tests two different mutexes over the same
    /// process-wide environment, which is no lock at all. `chatgpt_oauth`'s
    /// tests take this one.
    pub(crate) fn env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    pub(crate) fn unique_temp_path(name: &str) -> PathBuf {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "blazer-auth-test-{}-{}-{}.json",
            std::process::id(),
            now,
            name
        ))
    }

    /// `CODEX_AUTH_FILE` was a second way to move the store, and it won over
    /// `BLAZER_AUTH_FILE`. Only the documented variable may move it: setting the
    /// other one leaves Blazer on its own path (`~/.blazer/auth.json`).
    #[test]
    fn only_blazer_auth_file_moves_the_auth_store() {
        let _guard = env_lock().lock().unwrap();
        let codex = unique_temp_path("codex-must-be-ignored");
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("CODEX_AUTH_FILE", &codex);
            std::env::remove_var("BLAZER_AUTH_FILE");
        }

        let default = Some(crate::machine_guard::blazer_dir().join("auth.json"));
        assert_eq!(
            default_auth_store_path(),
            default,
            "CODEX_AUTH_FILE must not redirect the store"
        );
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
    }

    #[test]
    fn lookup_namespaces_include_shared_fallback() {
        assert_eq!(
            auth_lookup_namespaces(Some("TUI")),
            vec!["tui".to_string(), "shared".to_string()]
        );
        assert_eq!(
            auth_lookup_namespaces(Some("shared")),
            vec!["shared".to_string()]
        );
        assert_eq!(auth_lookup_namespaces(None), vec!["shared".to_string()]);
    }

    /// A connector's token lives where the store keeps credentials — under a
    /// namespace, as `{"type":"api_key","key":"…"}` — not as a bare key at the
    /// root of `auth.json`, which is the shape the connectors used to read and
    /// the store never writes.
    #[test]
    fn a_connector_token_is_read_from_its_own_namespace() {
        let _guard = env_lock().lock().unwrap();
        let path = unique_temp_path("connector-namespace");
        let _ = std::fs::remove_file(&path);

        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
        }

        let mut store = AuthStore::default();
        store.set_api_key(CONNECTORS_NAMESPACE, "github", "ghp-in-the-store");
        store.save().unwrap();

        assert_eq!(
            resolve_connector_secret(&["github", "github_token"]).as_deref(),
            Some("ghp-in-the-store"),
            "the store's own shape is the one that has to work"
        );

        let _ = std::fs::remove_file(&path);
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
    }

    /// A token filed under `shared` belongs to every surface on the machine, so
    /// a connector reads it too.
    #[test]
    fn a_connector_token_filed_as_shared_is_read_as_well() {
        let _guard = env_lock().lock().unwrap();
        let path = unique_temp_path("connector-shared");
        let _ = std::fs::remove_file(&path);

        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
        }

        let mut store = AuthStore::default();
        store.set_api_key("shared", "figma", "figd-shared");
        store.save().unwrap();

        assert_eq!(
            resolve_connector_secret(&["figma", "figma_token"]).as_deref(),
            Some("figd-shared")
        );

        let _ = std::fs::remove_file(&path);
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
    }

    /// The error messages used to send people to a flat key at the root of the
    /// file. Whoever wrote one keeps a working setup.
    #[test]
    fn a_hand_written_flat_connector_key_still_reads() {
        let _guard = env_lock().lock().unwrap();
        let path = unique_temp_path("connector-flat");
        let _ = std::fs::write(&path, r#"{"mail_hub": {"token": "hub-flat"}}"#);

        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
        }

        assert_eq!(
            resolve_connector_secret(&["mail_hub", "mail"]).as_deref(),
            Some("hub-flat")
        );

        let _ = std::fs::remove_file(&path);
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
    }

    /// Nothing anywhere means nothing, and a provider's own key is not a
    /// connector token: the namespaces stay apart.
    #[test]
    fn a_provider_key_is_not_handed_out_as_a_connector_token() {
        let _guard = env_lock().lock().unwrap();
        let path = unique_temp_path("connector-absent");
        let _ = std::fs::remove_file(&path);

        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
        }

        let mut store = AuthStore::default();
        store.set_api_key("tui", "github", "sk-a-providers-key");
        store.save().unwrap();

        assert!(
            resolve_connector_secret(&["github", "github_token"]).is_none(),
            "a surface's provider key is not a connector credential"
        );

        let _ = std::fs::remove_file(&path);
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
    }

    #[test]
    fn store_normalizes_and_removes_empty_keys() {
        let mut store = AuthStore::default();
        store.set_api_key(" TUI ", " OpenRouter ", "  sk-test  ");
        assert_eq!(
            store.get_api_key("tui", "openrouter").as_deref(),
            Some("sk-test")
        );

        store.set_api_key("tui", "openrouter", "   ");
        assert!(store.get_api_key("tui", "openrouter").is_none());
        assert!(store.namespaces.is_empty());
    }

    #[test]
    fn save_and_load_roundtrip_via_auth_file_override() {
        let _guard = env_lock().lock().unwrap();
        let path = unique_temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);

        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
        }

        let mut store = AuthStore::default();
        store.set_api_key("server", "openrouter", "sk-or-test");
        store.set_api_key("shared", "minimax", "mm-test");
        store.save().unwrap();

        let loaded = AuthStore::load().unwrap();
        assert_eq!(
            loaded.get_api_key("server", "openrouter").as_deref(),
            Some("sk-or-test")
        );
        assert_eq!(
            loaded.get_api_key("shared", "minimax").as_deref(),
            Some("mm-test")
        );

        let resolved = resolve_provider_api_key(&auth_lookup_namespaces(Some("server")), "minimax");
        assert_eq!(resolved.as_deref(), Some("mm-test"));

        let _ = std::fs::remove_file(&path);
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
    }

    #[test]
    fn store_and_remove_helpers_update_file() {
        let _guard = env_lock().lock().unwrap();
        let path = unique_temp_path("helpers");
        let _ = std::fs::remove_file(&path);

        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
        }

        store_provider_api_key("tui", "openrouter", "sk-live").unwrap();
        assert_eq!(
            resolve_provider_api_key(&auth_lookup_namespaces(Some("tui")), "openrouter").as_deref(),
            Some("sk-live")
        );

        remove_provider_credential("tui", "openrouter").unwrap();
        assert!(
            resolve_provider_api_key(&auth_lookup_namespaces(Some("tui")), "openrouter").is_none()
        );

        let _ = std::fs::remove_file(&path);
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
    }

    #[cfg(unix)]
    #[test]
    fn saved_auth_file_is_owner_read_write_only() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = env_lock().lock().unwrap();
        let path = unique_temp_path("perms");
        let _ = std::fs::remove_file(&path);

        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
        }

        let mut store = AuthStore::default();
        store.set_api_key("server", "exa", "exa-secret");
        store.save().unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "auth file must be owner rw only, got {:o}",
            mode
        );

        let _ = std::fs::remove_file(&path);
        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
    }

    #[cfg(unix)]
    #[test]
    fn write_secret_file_creates_owner_only_and_overwrites() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token.json");

        write_secret_file(&path, b"{\"access_token\":\"s1\"}").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "secret file must be 0600, got {:o}", mode);
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"access_token\":\"s1\"}");

        // Atomic overwrite keeps 0600 and replaces contents.
        write_secret_file(&path, b"{\"access_token\":\"s2\"}").unwrap();
        let mode2 = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode2, 0o600);
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"access_token\":\"s2\"}");
    }
}

// ─── "this provider wants a key after all" ───────────────────────────────────

/// Whether a failed provider response means *no usable credentials were sent*.
///
/// Blazer lets you pick a provider without an API key, because some serve real
/// completions to anonymous requests — measured 2026-09-11 against every
/// provider in models.dev that publishes a zero-cost model and a public API
/// URL: 64 probed, and exactly three let an unauthenticated request through
/// (`opencode`, `kilo`, `ovhcloud`). The other 61 want a key. So the question
/// is not answered up front; it is answered by the first real request, and
/// this is where that answer is read.
///
/// **The status code alone is not enough.** From that same survey:
///
/// - `iflowcn` answers **HTTP 200** with `{"status":"434","msg":"Invalid
///   apiKey…"}` — an auth failure wearing a success code. Trusting the status
///   would hand the user an empty reply and no reason for it.
/// - `poe` answers **400** with "You didn't provide an API key".
/// - `scnet-token-plan` answers **400** with "Authorization格式错误" (wrong
///   Authorization format).
///
/// So: 401 and 403 are taken at face value, and for any other status the body
/// is searched for the provider saying it wanted credentials. False positives
/// are cheap here — the worst case is offering a key prompt to someone who did
/// not need one, and they can dismiss it. A false negative is the expensive
/// one: a silent empty answer.
pub fn looks_like_missing_credentials(status: u16, body: &str) -> bool {
    if status == 401 || status == 403 {
        return true;
    }
    // A 2xx that carries no complaint is simply a success.
    if status == 429 || (200..300).contains(&status) || (400..500).contains(&status) {
        return body_blames_credentials(body);
    }
    false
}

/// Does this response body say the request lacked credentials?
///
/// Matched case-insensitively on the phrases providers actually used, plus the
/// Chinese "Authorization格式错误" which contains the ASCII word anyway. Kept to
/// phrases rather than the bare word "key", which appears in perfectly ordinary
/// completions and in unrelated errors ("unknown key in request").
fn body_blames_credentials(body: &str) -> bool {
    let haystack = body.to_ascii_lowercase();
    const PHRASES: &[&str] = &[
        "api key",
        "apikey",
        "api_key",
        "authorization",
        "unauthorized",
        "authentication",
        "missing credentials",
        "no credentials",
        "invalid token",
        "missing token",
        "auth error",
        "autherror",
    ];
    PHRASES.iter().any(|needle| haystack.contains(needle))
}

#[cfg(test)]
mod missing_credentials_tests {
    use super::looks_like_missing_credentials;

    // Every fixture below is a real body captured on 2026-09-11 by probing the
    // provider without an Authorization header. They are here because each one
    // broke a simpler rule someone would reasonably have written first.

    #[test]
    fn a_plain_401_needs_no_body() {
        assert!(looks_like_missing_credentials(401, ""));
        assert!(looks_like_missing_credentials(403, ""));
    }

    #[test]
    fn openrouter_401_is_recognised() {
        assert!(looks_like_missing_credentials(
            401,
            r#"{"error":{"message":"No cookie auth credentials found","code":401}}"#
        ));
    }

    #[test]
    fn iflowcn_hides_an_auth_error_inside_a_200() {
        // The case that kills status-only logic.
        assert!(looks_like_missing_credentials(
            200,
            r#"{"status":"434","msg":"Invalid apiKey，get your apiKey from ..."}"#
        ));
    }

    #[test]
    fn poe_and_scnet_report_it_as_a_400() {
        assert!(looks_like_missing_credentials(
            400,
            r#"{"error": {"message": "You didn't provide an API key."}}"#
        ));
        assert!(looks_like_missing_credentials(
            400,
            r#"{"error":{"message":"Authorization格式错误，正确格式为Bearer <key>"}}"#
        ));
    }

    #[test]
    fn a_real_completion_is_not_an_auth_failure() {
        // ovhcloud and kilo both answered like this, anonymously.
        assert!(!looks_like_missing_credentials(
            200,
            r#"{"id":"chatcmpl-97c2b9fa","choices":[{"index":0,"message":{"content":"OK"}}]}"#
        ));
    }

    #[test]
    fn a_rate_limit_is_not_a_missing_key() {
        // opencode: the request was ACCEPTED without credentials and then
        // throttled. Prompting for a key here would be a lie about the cause.
        assert!(!looks_like_missing_credentials(
            429,
            r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Rate limit exceeded. Please try again later."}}"#
        ));
    }

    #[test]
    fn other_failures_are_left_alone() {
        assert!(!looks_like_missing_credentials(404, "404 page not found"));
        assert!(!looks_like_missing_credentials(
            410,
            r#"{"title":"Gone","status":410}"#
        ));
        assert!(!looks_like_missing_credentials(
            500,
            "<html><head><title>Amazon</title>"
        ));
        // A model complaint is not a credential complaint.
        assert!(!looks_like_missing_credentials(
            400,
            r#"{"error":{"message":"Model glm-5-free is not supported"}}"#
        ));
    }

    #[test]
    fn the_word_key_alone_does_not_trigger_it() {
        // "key" appears in ordinary errors; only credential phrases count.
        assert!(!looks_like_missing_credentials(
            400,
            r#"{"error":{"message":"unknown key 'temperatur' in request"}}"#
        ));
    }
}
