//! Local accounts: password (Argon2) + JWT sessions + long-lived API keys.
//!
//! First iteration is a single admin account, but the on-disk model is an array
//! of accounts so more users can be added later without a migration. The store
//! lives at `~/.blazer/accounts.json`, written 0600-atomically via
//! [`crate::auth::write_secret_file`]. Replaces the global `BLAZER_API_TOKEN`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rand::RngCore;
use rand_core::OsRng as ArgonRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::key_uses::KeyUses;

/// How long a login JWT stays valid (Jellyfin-style persistent-ish login).
pub const JWT_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;

/// Prefix for generated API keys, so they're recognizable.
const API_KEY_PREFIX: &str = "blazer_";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    pub id: String,
    /// SHA-256 hex of the full API key. The raw key is shown once at creation.
    pub hash: String,
    pub label: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub username: String,
    /// Argon2 PHC string.
    pub password_hash: String,
    pub role: String,
    pub created_at: String,
    #[serde(default)]
    pub api_keys: Vec<ApiKeyRecord>,
}

/// A JWT that was logged out before its own expiry.
///
/// Only the hash is kept: a token copied out of this file would be a way in, so
/// the file never holds one. The expiry travels with it so the list cleans
/// itself — past that moment the token is refused by its own `exp` and the
/// record is dead weight.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokedToken {
    /// Base64 SHA-256 of the whole token, the same digest API keys use.
    pub hash: String,
    /// The `exp` the token carried: when it would have died on its own.
    pub exp: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountStore {
    /// Base64 of the random HS256 signing secret. Empty until setup completes.
    #[serde(default)]
    pub jwt_secret: String,
    #[serde(default)]
    pub accounts: Vec<Account>,
    /// Sessions that were logged out. Persistent on purpose: the case this
    /// exists for is a phone left behind, and the server may restart before
    /// that token would have expired anyway.
    #[serde(default)]
    pub revoked: Vec<RevokedToken>,
    /// Keys for programs, each good for one thing only. In a list of their own
    /// and not among an account's `api_keys`: a server from before they
    /// existed ignores this list, where it would have taken them there for
    /// keys to everything.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_keys: Vec<ServiceKeyRecord>,
    /// When each key was last used. Kept in its own file.
    #[serde(skip)]
    pub uses: KeyUses,
}

/// A key that launches Coder jobs on some repositories, and does nothing else.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceKeyRecord {
    #[serde(flatten)]
    pub key: ApiKeyRecord,
    /// Whose account its jobs run on.
    pub username: String,
    /// `owner/name`, or `owner/*`.
    pub repos: Vec<String>,
}

/// Who is behind a service key that was accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceKey {
    pub id: String,
    pub username: String,
    pub label: String,
    pub repos: Vec<String>,
}

impl ServiceKey {
    pub fn allows(&self, repo: &str) -> bool {
        self.repos.iter().any(|allowed| match allowed.strip_suffix("/*") {
            Some(owner) => {
                repo.split_once('/').is_some_and(|(asked, _)| asked.eq_ignore_ascii_case(owner))
            }
            None => allowed.eq_ignore_ascii_case(repo),
        })
    }
}

/// JWT claims for an authenticated session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String, // username
    pub role: String,
    pub exp: i64,
    /// Identity of this token, minted with it.
    ///
    /// Two sign-ins in the same second would otherwise be the same string —
    /// same `sub`, `role` and `exp`, same signature — and revoking one (logging
    /// out) would revoke the other. A token is its own thing.
    #[serde(default)]
    pub jti: String,
}

/// Outcome of resolving a bearer token / api key against the store.
#[derive(Debug, Clone)]
pub struct Authenticated {
    pub username: String,
    pub role: String,
}

/// Why a password change was refused.
///
/// One answer each, not one string: the door that asks is the web's Settings, and
/// it has to say this in the language the person is reading. A free-form English
/// message would reach a Spanish screen in English.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordChangeError {
    NoSuchAccount,
    /// The password typed as the current one is not the account's.
    WrongCurrent,
    /// Shorter than the eight characters the setup door asks for.
    TooShort,
    /// Argon2 refused to produce a hash. Nothing about the request is wrong;
    /// the store is left as it was.
    Hashing,
}

impl PasswordChangeError {
    /// A stable word for the wire, so a client translates instead of parsing
    /// prose (`code` in the answer).
    pub fn code(self) -> &'static str {
        match self {
            Self::NoSuchAccount => "no_such_account",
            Self::WrongCurrent => "wrong_current_password",
            Self::TooShort => "password_too_short",
            Self::Hashing => "password_not_hashed",
        }
    }
}

impl std::fmt::Display for PasswordChangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::NoSuchAccount => "no such account",
            Self::WrongCurrent => "current password is wrong",
            Self::TooShort => "password must be at least 8 characters",
            Self::Hashing => "could not hash the password",
        };
        f.write_str(text)
    }
}

impl std::error::Error for PasswordChangeError {}

// ---------------------------------------------------------------------------
// Store load/save
// ---------------------------------------------------------------------------

/// Default path: `$BLAZER_ACCOUNTS_FILE` or `~/.blazer/accounts.json`.
pub fn default_accounts_path() -> Option<PathBuf> {
    std::env::var_os("BLAZER_ACCOUNTS_FILE")
        .map(PathBuf::from)
        .or_else(|| Some(crate::machine_guard::blazer_dir().join("accounts.json")))
}

impl AccountStore {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let mut store: Self = match std::fs::read_to_string(path) {
            Ok(content) => serde_json::from_str(&content)
                .with_context(|| format!("parsing accounts store {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        // The revoked list lives on disk so a restart does not resurrect a
        // session; the records that no longer matter go on the way in.
        store.prune_revoked();
        store.uses = KeyUses::beside(path);
        Ok(store)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        let payload = serde_json::to_string_pretty(self).context("serializing accounts store")?;
        crate::auth::write_secret_file(path, payload.as_bytes())
            .with_context(|| format!("writing accounts store {}", path.display()))?;
        Ok(())
    }

    /// True when no admin exists yet → the server is in setup mode.
    pub fn setup_required(&self) -> bool {
        self.accounts.is_empty()
    }

    pub fn find(&self, username: &str) -> Option<&Account> {
        let u = username.trim().to_lowercase();
        self.accounts
            .iter()
            .find(|a| a.username.to_lowercase() == u)
    }

    fn find_mut(&mut self, username: &str) -> Option<&mut Account> {
        let u = username.trim().to_lowercase();
        self.accounts
            .iter_mut()
            .find(|a| a.username.to_lowercase() == u)
    }
}

// ---------------------------------------------------------------------------
// Password hashing (Argon2)
// ---------------------------------------------------------------------------

pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut ArgonRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("argon2 hash failed: {e}"))?
        .to_string();
    Ok(hash)
}

pub fn verify_password(password: &str, phc: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

// ---------------------------------------------------------------------------
// JWT
// ---------------------------------------------------------------------------

fn gen_jwt_secret() -> String {
    use base64::Engine as _;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn issue_jwt(secret: &str, username: &str, role: &str) -> Result<(String, i64)> {
    let exp = chrono::Utc::now().timestamp() + JWT_TTL_SECONDS;
    let claims = Claims {
        sub: username.to_string(),
        role: role.to_string(),
        exp,
        jti: uuid::Uuid::new_v4().to_string(),
    };
    let token = encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| anyhow::anyhow!("jwt encode failed: {e}"))?;
    Ok((token, exp))
}

pub fn validate_jwt(secret: &str, token: &str) -> Option<Claims> {
    let data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .ok()?;
    Some(data.claims)
}

// ---------------------------------------------------------------------------
// API keys
// ---------------------------------------------------------------------------

/// SHA-256 of `s`, base64-encoded. (Named `_hex` historically; the encoding is
/// base64 to avoid pulling in a hex crate — only consistency matters here.)
fn sha256_hex(s: &str) -> String {
    use base64::Engine as _;
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
}

/// Generate a new API key (the raw secret shown once) and its stored record.
/// The token out of an `Authorization` header value, if it carries a bearer.
///
/// One implementation because there were three, and they had already drifted:
/// one filtered empty tokens, one did not, and a third skipped the trim
/// entirely and handed `""` to the resolver. Parsing the credential header is
/// not the place for three opinions.
///
/// The scheme is matched case-insensitively — RFC 7235 says it is a
/// case-insensitive token, and a client sending `bearer` is not wrong. The
/// value is trimmed, and a header with no token after the scheme yields
/// `None` rather than an empty string that every caller then has to think
/// about.
pub fn bearer_token(header_value: &str) -> Option<&str> {
    const SCHEME: &str = "bearer";
    let rest = header_value.get(..SCHEME.len())?;
    if !rest.eq_ignore_ascii_case(SCHEME) {
        return None;
    }
    let token = header_value[SCHEME.len()..].trim_start();
    // The scheme has to be followed by separating space, or `bearerfoo` would
    // read as the token `foo`.
    if token.len() == header_value.len() - SCHEME.len() {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

pub fn generate_api_key(label: &str) -> (String, ApiKeyRecord) {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    use base64::Engine as _;
    let raw = format!(
        "{}{}",
        API_KEY_PREFIX,
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    );
    let record = ApiKeyRecord {
        id: uuid::Uuid::new_v4().to_string(),
        hash: sha256_hex(&raw),
        label: label.trim().to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    (raw, record)
}

// ---------------------------------------------------------------------------
// High-level operations
// ---------------------------------------------------------------------------

impl AccountStore {
    /// Create the first admin account. Fails if any account already exists.
    /// Generates the JWT secret on success.
    pub fn create_admin(&mut self, username: &str, password: &str) -> Result<()> {
        if !self.setup_required() {
            anyhow::bail!("accounts already exist; setup is closed");
        }
        let username = username.trim();
        if username.is_empty() {
            anyhow::bail!("username cannot be empty");
        }
        if password.len() < 8 {
            anyhow::bail!("password must be at least 8 characters");
        }
        let password_hash = hash_password(password)?;
        if self.jwt_secret.is_empty() {
            self.jwt_secret = gen_jwt_secret();
        }
        self.accounts.push(Account {
            username: username.to_string(),
            password_hash,
            role: "admin".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            api_keys: Vec::new(),
        });
        Ok(())
    }

    /// Verify credentials and issue a JWT. Returns None on bad credentials.
    pub fn login(&self, username: &str, password: &str) -> Option<(String, i64)> {
        let account = self.find(username)?;
        if !verify_password(password, &account.password_hash) {
            return None;
        }
        issue_jwt(&self.jwt_secret, &account.username, &account.role).ok()
    }

    /// Re-issue a JWT for the holder of an already-valid JWT (sliding session).
    /// Returns None if the token is invalid/expired or no secret is set.
    pub fn refresh_session(&self, token: &str) -> Option<(String, i64)> {
        if self.jwt_secret.is_empty() {
            return None;
        }
        let claims = validate_jwt(&self.jwt_secret, token)?;
        issue_jwt(&self.jwt_secret, &claims.sub, &claims.role).ok()
    }

    /// Forget every revoked record whose token would have expired by now.
    fn prune_revoked(&mut self) {
        let now = chrono::Utc::now().timestamp();
        self.revoked.retain(|record| record.exp > now);
    }

    /// True when this exact token was logged out.
    fn is_revoked(&self, token: &str) -> bool {
        if self.revoked.is_empty() {
            return false;
        }
        let hash = sha256_hex(token);
        self.revoked.iter().any(|record| record.hash == hash)
    }

    /// Log a token out for good: it stops authenticating here, and everywhere a
    /// copy of it was taken. Returns false when the token is not one of ours
    /// (or already expired), which is the same outcome.
    pub fn revoke_token(&mut self, token: &str) -> bool {
        self.prune_revoked();
        let Some(claims) = validate_jwt(&self.jwt_secret, token) else {
            return false;
        };
        let hash = sha256_hex(token);
        if !self.revoked.iter().any(|record| record.hash == hash) {
            self.revoked.push(RevokedToken {
                hash,
                exp: claims.exp,
            });
        }
        true
    }

    /// Resolve a bearer token: a valid JWT, or a matching API key hash.
    pub fn authenticate(&self, token: &str) -> Option<Authenticated> {
        // 1. JWT
        if !self.jwt_secret.is_empty() {
            if let Some(claims) = validate_jwt(&self.jwt_secret, token) {
                // Logging out used to be this browser forgetting the string,
                // and nothing else: a copy taken from a lost phone kept working
                // until its seven days ran out.
                if self.is_revoked(token) {
                    return None;
                }
                return Some(Authenticated {
                    username: claims.sub,
                    role: claims.role,
                });
            }
        }
        // 2. API key (constant-ish: hash then compare)
        let hash = sha256_hex(token);
        for account in &self.accounts {
            if let Some(key) = account.api_keys.iter().find(|k| k.hash == hash) {
                self.uses.mark(&key.id);
                return Some(Authenticated {
                    username: account.username.clone(),
                    role: account.role.clone(),
                });
            }
        }
        None
    }

    /// Resolve a service key. Apart from [`Self::authenticate`] on purpose:
    /// every door that asks for a person keeps refusing these.
    pub fn authenticate_service(&self, token: &str) -> Option<ServiceKey> {
        let hash = sha256_hex(token);
        let found = self.service_keys.iter().find(|record| record.key.hash == hash)?;
        // The key lives as long as the account it spends from.
        self.accounts.iter().find(|account| account.username == found.username)?;
        self.uses.mark(&found.key.id);
        Some(ServiceKey {
            id: found.key.id.clone(),
            username: found.username.clone(),
            label: found.key.label.clone(),
            repos: found.repos.clone(),
        })
    }

    /// Create a service key. Returns the raw key (shown once).
    pub fn add_service_key(&mut self, username: &str, label: &str, repos: Vec<String>) -> Result<String> {
        if self.find_mut(username).is_none() {
            anyhow::bail!("account not found: {username}");
        }
        if repos.is_empty() {
            anyhow::bail!("a service key needs at least one repository");
        }
        let (raw, key) = generate_api_key(label);
        self.service_keys.push(ServiceKeyRecord { key, username: username.to_string(), repos });
        Ok(raw)
    }

    pub fn remove_service_key(&mut self, username: &str, key_id: &str) -> bool {
        let before = self.service_keys.len();
        self.service_keys.retain(|record| record.key.id != key_id || record.username != username);
        self.service_keys.len() != before
    }

    /// Change an account's password, with the current one in hand.
    ///
    /// The store is the only way in and a store Blazer cannot read stops the
    /// server from starting, so a password nobody can change is one nobody can
    /// recover without deleting the file. The current password is asked for the
    /// same reason any other door asks: holding a token is not being the person.
    /// The length rule is `create_admin`'s: one rule for the one account.
    pub fn change_password(
        &mut self,
        username: &str,
        current: &str,
        new: &str,
    ) -> std::result::Result<(), PasswordChangeError> {
        let account = self
            .find_mut(username)
            .ok_or(PasswordChangeError::NoSuchAccount)?;
        if !verify_password(current, &account.password_hash) {
            return Err(PasswordChangeError::WrongCurrent);
        }
        if new.len() < 8 {
            return Err(PasswordChangeError::TooShort);
        }
        let hash = hash_password(new).map_err(|_| PasswordChangeError::Hashing)?;
        account.password_hash = hash;
        Ok(())
    }

    /// Create an API key for a user. Returns the raw key (shown once).
    pub fn add_api_key(&mut self, username: &str, label: &str) -> Result<String> {
        let (raw, record) = generate_api_key(label);
        let account = self
            .find_mut(username)
            .ok_or_else(|| anyhow::anyhow!("account not found: {username}"))?;
        account.api_keys.push(record);
        Ok(raw)
    }

    pub fn remove_api_key(&mut self, username: &str, key_id: &str) -> Result<bool> {
        let account = self
            .find_mut(username)
            .ok_or_else(|| anyhow::anyhow!("account not found: {username}"))?;
        let before = account.api_keys.len();
        account.api_keys.retain(|k| k.id != key_id);
        Ok(account.api_keys.len() != before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_roundtrip() {
        let phc = hash_password("correct horse").unwrap();
        assert!(verify_password("correct horse", &phc));
        assert!(!verify_password("wrong", &phc));
    }

    #[test]
    fn jwt_issue_validate_and_expire() {
        let secret = gen_jwt_secret();
        let (token, _exp) = issue_jwt(&secret, "user", "admin").unwrap();
        let claims = validate_jwt(&secret, &token).expect("valid");
        assert_eq!(claims.sub, "user");
        assert_eq!(claims.role, "admin");
        // Wrong secret → invalid.
        assert!(validate_jwt(&gen_jwt_secret(), &token).is_none());
        // Expired token → invalid. (jsonwebtoken's default Validation has a 60s
        // leeway, so expire well beyond it.)
        let expired = Claims {
            sub: "x".into(),
            role: "admin".into(),
            exp: chrono::Utc::now().timestamp() - 3600,
            jti: uuid::Uuid::new_v4().to_string(),
        };
        let t = encode(
            &Header::default(),
            &expired,
            &EncodingKey::from_secret(secret.as_bytes()),
        )
        .unwrap();
        assert!(validate_jwt(&secret, &t).is_none());
    }

    #[test]
    fn setup_and_login_flow() {
        let mut store = AccountStore::default();
        assert!(store.setup_required());
        store.create_admin("User", "hunter2pass").unwrap();
        assert!(!store.setup_required());
        // Second create → closed.
        assert!(store.create_admin("other", "anotherpass").is_err());
        // Case-insensitive lookup, correct password → JWT.
        assert!(store.login("user", "hunter2pass").is_some());
        assert!(store.login("user", "bad").is_none());
        assert!(store.login("nope", "hunter2pass").is_none());
    }

    #[test]
    fn create_admin_rejects_short_password() {
        let mut store = AccountStore::default();
        assert!(store.create_admin("a", "short").is_err());
    }

    #[test]
    fn change_password_asks_for_the_current_one() {
        let mut store = AccountStore::default();
        store.create_admin("admin", "longenoughpw").unwrap();
        // The wrong current password is refused, and nothing changes: the
        // account still opens with the password it had.
        assert_eq!(
            store.change_password("admin", "not-it", "anotherpass"),
            Err(PasswordChangeError::WrongCurrent)
        );
        assert!(store.login("admin", "longenoughpw").is_some());
        // The same eight characters as the door that created it, no more.
        assert_eq!(
            store.change_password("admin", "longenoughpw", "short"),
            Err(PasswordChangeError::TooShort)
        );
        // With the current one, the new one takes and the old one stops.
        assert_eq!(
            store.change_password("admin", "longenoughpw", "anotherpass"),
            Ok(())
        );
        assert!(store.login("admin", "anotherpass").is_some());
        assert!(store.login("admin", "longenoughpw").is_none());
    }

    #[test]
    fn a_service_key_is_not_a_persons_key() {
        let mut store = AccountStore::default();
        store.create_admin("ana", "password-1").unwrap();
        let raw = store.add_service_key("ana", "correo", vec!["o/r".into(), "org/*".into()]).unwrap();
        assert!(store.authenticate(&raw).is_none(), "it opens no door of a person");
        assert_eq!(store.uses.last(&store.service_keys[0].key.id), None, "a refusal is not a use");
        let key = store.authenticate_service(&raw).expect("and it opens its own");
        assert!(store.uses.last(&key.id).is_some());
        assert_eq!((key.username.as_str(), key.label.as_str()), ("ana", "correo"));
        assert!(key.allows("o/r") && key.allows("Org/x"));
        assert!(!key.allows("o/r2") && !key.allows("organization/x"));

        let text = serde_json::to_string(&store).unwrap();
        assert!(!text.contains(&raw), "only its hash is kept");
        let mut again: AccountStore = serde_json::from_str(&text).unwrap();
        assert!(again.authenticate_service(&raw).is_some());

        assert!(store.add_service_key("nadie", "x", vec!["o/r".into()]).is_err());
        assert!(store.add_service_key("ana", "x", vec![]).is_err());
        assert!(!again.remove_service_key("otra", &key.id), "nobody removes another's");
        assert!(again.remove_service_key("ana", &key.id));
        assert!(again.authenticate_service(&raw).is_none());
    }

    #[test]
    fn api_key_generate_match_revoke() {
        let mut store = AccountStore::default();
        store.create_admin("admin", "longenoughpw").unwrap();
        let raw = store.add_api_key("admin", "laptop").unwrap();
        assert!(raw.starts_with("blazer_"));
        // The raw key authenticates.
        let auth = store.authenticate(&raw).expect("api key authenticates");
        assert_eq!(auth.username, "admin");
        assert!(store.uses.last(&store.accounts[0].api_keys[0].id).is_some(), "and its use is noted");
        // A different string does not.
        assert!(store.authenticate("blazer_bogus").is_none());
        // Revoke → no longer authenticates.
        let key_id = store.accounts[0].api_keys[0].id.clone();
        assert!(store.remove_api_key("admin", &key_id).unwrap());
        assert!(store.authenticate(&raw).is_none());
    }

    /// Logging out is the server forgetting the token, not this tab: a copy
    /// taken from a lost phone stops working at once.
    #[test]
    fn logging_out_revokes_that_token_and_only_that_one() {
        let mut store = AccountStore::default();
        store.create_admin("admin", "longenoughpw").unwrap();
        let (token, _) = store.login("admin", "longenoughpw").unwrap();
        assert!(store.authenticate(&token).is_some());
        assert!(store.revoke_token(&token));
        assert!(
            store.authenticate(&token).is_none(),
            "a logged-out token is no longer a way in"
        );
        // Signing in again makes another token, and that one opens the door.
        let (fresh, _) = store.login("admin", "longenoughpw").unwrap();
        assert!(store.authenticate(&fresh).is_some());
        // Something that is not one of our tokens has nothing to revoke.
        assert!(!store.revoke_token("not-a-token"));
    }

    /// A logout survives a restart, and the file never holds the token itself.
    #[test]
    fn a_revoked_token_is_still_revoked_after_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let mut store = AccountStore::default();
        store.create_admin("admin", "longenoughpw").unwrap();
        let (token, _) = store.login("admin", "longenoughpw").unwrap();
        assert!(store.revoke_token(&token));
        store.save_to_path(&path).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            !written.contains(&token),
            "the store must not keep a usable token: only its hash"
        );
        let reloaded = AccountStore::load_from_path(&path).unwrap();
        assert!(reloaded.authenticate(&token).is_none());
    }

    /// The list is not a file that grows for years: a record whose token would
    /// have expired on its own is dropped, on the way in and on every revoke.
    #[test]
    fn the_revoked_list_drops_what_has_expired() {
        let now = chrono::Utc::now().timestamp();
        let expiring = |exp: i64| RevokedToken {
            hash: format!("hash-{exp}"),
            exp,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let mut store = AccountStore::default();
        store.create_admin("admin", "longenoughpw").unwrap();
        store.revoked.push(expiring(now - 1));
        store.revoked.push(expiring(now + 3600));
        store.save_to_path(&path).unwrap();

        let reloaded = AccountStore::load_from_path(&path).unwrap();
        assert_eq!(
            reloaded.revoked.len(),
            1,
            "the expired record must not survive the load"
        );

        let mut store = reloaded;
        store.revoked.push(expiring(now - 2));
        store.revoke_token("not-ours");
        assert!(
            store.revoked.iter().all(|record| record.exp > now),
            "revoking must clean the list too"
        );
    }

    #[test]
    fn jwt_authenticates_via_store() {
        let mut store = AccountStore::default();
        store.create_admin("admin", "longenoughpw").unwrap();
        let (token, _) = store.login("admin", "longenoughpw").unwrap();
        let auth = store.authenticate(&token).expect("jwt authenticates");
        assert_eq!(auth.username, "admin");
        assert_eq!(auth.role, "admin");
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let mut store = AccountStore::default();
        store.create_admin("admin", "longenoughpw").unwrap();
        store.add_api_key("admin", "k").unwrap();
        store.save_to_path(&path).unwrap();

        let loaded = AccountStore::load_from_path(&path).unwrap();
        assert_eq!(loaded.accounts.len(), 1);
        assert!(loaded.login("admin", "longenoughpw").is_some());
        assert!(!loaded.jwt_secret.is_empty());
    }

    #[test]
    fn a_corrupt_accounts_file_is_not_treated_as_first_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        assert!(AccountStore::load_from_path(&path)
            .unwrap()
            .setup_required());
        std::fs::write(&path, b"{broken json").unwrap();
        assert!(AccountStore::load_from_path(&path).is_err());
    }

    #[test]
    fn refresh_session_issues_a_new_valid_token() {
        let mut store = AccountStore::default();
        store.create_admin("admin", "password1").unwrap();
        let (jwt, _exp) = store.login("admin", "password1").unwrap();
        // A valid token can be refreshed into another valid token for the same user.
        let (fresh, _fresh_exp) = store.refresh_session(&jwt).expect("refresh ok");
        let claims = validate_jwt(&store.jwt_secret, &fresh).expect("fresh is valid");
        assert_eq!(claims.sub, "admin");
        assert_eq!(claims.role, "admin");
        // A garbage token cannot be refreshed.
        assert!(store.refresh_session("not-a-jwt").is_none());
    }
}

#[cfg(test)]
mod bearer_token_tests {
    use super::bearer_token;

    #[test]
    fn a_plain_bearer_header_yields_its_token() {
        assert_eq!(bearer_token("Bearer sk-abc123"), Some("sk-abc123"));
    }

    /// RFC 7235: the scheme is a case-insensitive token. A client sending
    /// `bearer` is not wrong, and all three previous copies rejected it.
    #[test]
    fn the_scheme_is_case_insensitive() {
        for header in ["bearer sk-abc", "BEARER sk-abc", "BeArEr sk-abc"] {
            assert_eq!(bearer_token(header), Some("sk-abc"), "header: {header}");
        }
    }

    #[test]
    fn surrounding_whitespace_is_not_part_of_the_token() {
        assert_eq!(bearer_token("Bearer    sk-abc  "), Some("sk-abc"));
        assert_eq!(bearer_token("Bearer\tsk-abc"), Some("sk-abc"));
    }

    /// A header with a scheme and nothing after it is not a credential. One of
    /// the three copies turned this into `""` and passed it to the resolver.
    #[test]
    fn a_scheme_with_no_token_is_not_a_credential() {
        for header in ["Bearer", "Bearer ", "Bearer     ", "bearer\t"] {
            assert_eq!(bearer_token(header), None, "header: {header:?}");
        }
    }

    #[test]
    fn another_scheme_is_not_a_bearer() {
        assert_eq!(bearer_token("Basic dXNlcjpwYXNz"), None);
        assert_eq!(bearer_token(""), None);
        assert_eq!(bearer_token("sk-abc"), None);
    }

    /// The scheme must be followed by a separator: without this check
    /// `bearerfoo` reads as the token `foo`.
    #[test]
    fn a_scheme_run_into_the_token_is_not_a_bearer() {
        assert_eq!(bearer_token("Bearersk-abc"), None);
        assert_eq!(bearer_token("bearer-token sk-abc"), None);
    }
}
