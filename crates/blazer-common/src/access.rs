//! Cloudflare Access service tokens, for a `blazer-server` behind a tunnel.
//!
//! A public hostname in front of `blazer-server` usually sits behind an Access
//! application, which refuses anything that is not a browser with a session
//! cookie. A program has to identify itself instead: Cloudflare's answer is a
//! service token, sent as two headers on every request.
//!
//! The pair is split on purpose. The client id is not a secret and lives in
//! `client.toml`; the client secret is one, so it lives where every other
//! credential Blazer holds lives — the auth store (`/server access` writes it
//! through the same masked field `/key` uses). Nothing here reads the config
//! file: who the client id is comes from the surface, the secret from the
//! store, and [`configure`] remembers the pair for every outbound client this
//! process builds afterwards.

use std::sync::{OnceLock, RwLock};

use crate::auth::auth_lookup_namespaces;

/// The auth store slot the client secret is filed under. Not a provider: a
/// service token for the hop between this machine and the server in front of
/// the tunnel.
pub const CLOUDFLARE_ACCESS_PROVIDER_ID: &str = "cloudflare-access";

/// The header names Cloudflare Access reads. Spelled exactly as Cloudflare
/// documents them; a proxy may lowercase the name on the wire, and header
/// names are case-insensitive, but the value is not.
pub const CLIENT_ID_HEADER: &str = "CF-Access-Client-Id";
pub const CLIENT_SECRET_HEADER: &str = "CF-Access-Client-Secret";

/// One service token, both halves present.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessToken {
    pub client_id: String,
    pub client_secret: String,
}

impl AccessToken {
    /// The pair, or nothing when either half is missing: half a token is not a
    /// credential, and sending one half only earns a 403 from Access.
    pub fn new(client_id: &str, client_secret: &str) -> Option<Self> {
        let client_id = client_id.trim();
        let client_secret = client_secret.trim();
        (!client_id.is_empty() && !client_secret.is_empty()).then(|| Self {
            client_id: client_id.to_string(),
            client_secret: client_secret.to_string(),
        })
    }

    /// The pair for the configured client id, with the secret read from the
    /// credential store under this process's namespaces.
    ///
    /// The namespace defaults to `tui`, the same one `server_agent::token`
    /// uses: a config written before namespaces existed has none, and its
    /// credentials live under `tui`.
    pub fn resolve(client_id: Option<&str>, auth_namespace: Option<&str>) -> Option<Self> {
        let client_id = client_id?;
        let namespace = auth_namespace
            .map(str::trim)
            .filter(|namespace| !namespace.is_empty())
            .unwrap_or("tui");
        let namespaces = auth_lookup_namespaces(Some(namespace));
        let store = crate::auth::AuthStore::load().ok()?;
        Self::resolve_in(&store, client_id, &namespaces)
    }

    /// [`Self::resolve`] against a store already in hand — the part worth a
    /// test, without a temp file behind it.
    pub fn resolve_in(
        store: &crate::auth::AuthStore,
        client_id: &str,
        namespaces: &[String],
    ) -> Option<Self> {
        let client_secret = namespaces
            .iter()
            .find_map(|namespace| store.get_api_key(namespace, CLOUDFLARE_ACCESS_PROVIDER_ID))?;
        Self::new(client_id, &client_secret)
    }

    /// The two headers, in the order Cloudflare documents them.
    pub fn headers(&self) -> [(&'static str, String); 2] {
        [
            (CLIENT_ID_HEADER, self.client_id.clone()),
            (CLIENT_SECRET_HEADER, self.client_secret.clone()),
        ]
    }
}

fn outbound() -> &'static RwLock<Option<AccessToken>> {
    static OUTBOUND: OnceLock<RwLock<Option<AccessToken>>> = OnceLock::new();
    OUTBOUND.get_or_init(|| RwLock::new(None))
}

/// Remember (or forget, with `None`) the token every outbound request to the
/// server carries from now on. Called once at start-up from the client config
/// and again whenever `/server access` changes it.
///
/// A process talks to one server, so one pair is enough — and this is what
/// keeps the answer to "are we behind Access?" from being threaded through
/// every HTTP and WebSocket call site in `blazer-common`.
pub fn configure(token: Option<AccessToken>) {
    if let Ok(mut slot) = outbound().write() {
        *slot = token;
    }
}

/// The token in force, if any.
pub fn current() -> Option<AccessToken> {
    outbound().read().ok().and_then(|slot| slot.clone())
}

/// The headers an outbound request to the server must carry, empty when no
/// service token is configured.
pub fn outbound_headers() -> Vec<(&'static str, String)> {
    current()
        .map(|token| token.headers().to_vec())
        .unwrap_or_default()
}

/// [`outbound_headers`] as a `HeaderMap`, for the clients that set default
/// headers once instead of per request.
pub fn header_map() -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    for (name, value) in outbound_headers() {
        if let (Ok(name), Ok(value)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(&value),
        ) {
            headers.insert(name, value);
        }
    }
    headers
}

/// [`outbound_headers`] on one request.
pub fn apply_headers(request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let mut request = request;
    for (name, value) in outbound_headers() {
        request = request.header(name, value);
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_secret(secret: &str) -> crate::auth::AuthStore {
        let mut store = crate::auth::AuthStore::default();
        store.set_api_key("tui", CLOUDFLARE_ACCESS_PROVIDER_ID, secret);
        store
    }

    /// Half a token is no token: a request carrying only the id is refused by
    /// Access, so there is nothing to send.
    #[test]
    fn both_halves_are_needed() {
        assert_eq!(AccessToken::new("id", "secret").unwrap().client_id, "id");
        assert!(AccessToken::new(" ", "secret").is_none());
        assert!(AccessToken::new("id", "").is_none());
    }

    /// The id from the config file plus the secret from the store, with the
    /// process's own namespace first and `shared` behind it — the same rule
    /// every other credential lookup follows.
    #[test]
    fn the_secret_comes_from_the_store_under_the_process_namespace() {
        let store = store_with_secret("s3cr3t");
        let token =
            AccessToken::resolve_in(&store, "abc.access", &["tui".into(), "shared".into()])
                .expect("both halves");
        assert_eq!(token.client_id, "abc.access");
        assert_eq!(token.client_secret, "s3cr3t");

        assert!(
            AccessToken::resolve_in(&store, "", &["tui".into()]).is_none(),
            "no client id in the config means no token"
        );
        assert!(
            AccessToken::resolve_in(&crate::auth::AuthStore::default(), "abc.access", &["tui".into()])
                .is_none(),
            "no secret in the store means no token"
        );
    }

    /// The header names Cloudflare reads, spelled as documented.
    #[test]
    fn the_headers_are_the_ones_cloudflare_reads() {
        let token = AccessToken::new("abc.access", "s3cr3t").unwrap();
        assert_eq!(
            token.headers().to_vec(),
            vec![
                ("CF-Access-Client-Id", "abc.access".to_string()),
                ("CF-Access-Client-Secret", "s3cr3t".to_string()),
            ]
        );
    }

    /// What the process carries: nothing until something configures it, and
    /// exactly the pair afterwards.
    #[test]
    fn the_process_remembers_what_was_configured() {
        configure(None);
        assert!(outbound_headers().is_empty());

        configure(AccessToken::new("abc.access", "s3cr3t"));
        assert_eq!(outbound_headers().len(), 2);
        assert_eq!(current().unwrap().client_id, "abc.access");

        configure(None);
        assert!(outbound_headers().is_empty());
    }
}
