//! Local accounts: password (Argon2) + JWT sessions + long-lived API keys.
//!
//! First iteration is a single admin account, but the on-disk model is an array
//! of accounts so more users can be added later without a migration. The store
//! lives at `~/.blazer/accounts.json`, written 0600-atomically via
//! [`crate::auth::write_secret_file`]. Replaces the global `BLAZER_API_TOKEN`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use argon2::password_hash::rand_core::OsRng as ArgonRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountStore {
    /// Base64 of the random HS256 signing secret. Empty until setup completes.
    #[serde(default)]
    pub jwt_secret: String,
    #[serde(default)]
    pub accounts: Vec<Account>,
}

/// JWT claims for an authenticated session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String, // username
    pub role: String,
    pub exp: i64,
}

/// Outcome of resolving a bearer token / api key against the store.
#[derive(Debug, Clone)]
pub struct Authenticated {
    pub username: String,
    pub role: String,
}

// ---------------------------------------------------------------------------
// Store load/save
// ---------------------------------------------------------------------------

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Default path: `$BLAZER_ACCOUNTS_FILE` or `~/.blazer/accounts.json`.
pub fn default_accounts_path() -> Option<PathBuf> {
    std::env::var_os("BLAZER_ACCOUNTS_FILE")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".blazer").join("accounts.json")))
}

impl AccountStore {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(content) => serde_json::from_str(&content)
                .with_context(|| format!("parsing accounts store {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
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
    rand::thread_rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn issue_jwt(secret: &str, username: &str, role: &str) -> Result<(String, i64)> {
    let exp = chrono::Utc::now().timestamp() + JWT_TTL_SECONDS;
    let claims = Claims {
        sub: username.to_string(),
        role: role.to_string(),
        exp,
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
pub fn generate_api_key(label: &str) -> (String, ApiKeyRecord) {
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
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

    /// Resolve a bearer token: a valid JWT, or a matching API key hash.
    pub fn authenticate(&self, token: &str) -> Option<Authenticated> {
        // 1. JWT
        if !self.jwt_secret.is_empty() {
            if let Some(claims) = validate_jwt(&self.jwt_secret, token) {
                return Some(Authenticated {
                    username: claims.sub,
                    role: claims.role,
                });
            }
        }
        // 2. API key (constant-ish: hash then compare)
        let hash = sha256_hex(token);
        for account in &self.accounts {
            if account.api_keys.iter().any(|k| k.hash == hash) {
                return Some(Authenticated {
                    username: account.username.clone(),
                    role: account.role.clone(),
                });
            }
        }
        None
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
        let (token, _exp) = issue_jwt(&secret, "javiju", "admin").unwrap();
        let claims = validate_jwt(&secret, &token).expect("valid");
        assert_eq!(claims.sub, "javiju");
        assert_eq!(claims.role, "admin");
        // Wrong secret → invalid.
        assert!(validate_jwt(&gen_jwt_secret(), &token).is_none());
        // Expired token → invalid. (jsonwebtoken's default Validation has a 60s
        // leeway, so expire well beyond it.)
        let expired = Claims {
            sub: "x".into(),
            role: "admin".into(),
            exp: chrono::Utc::now().timestamp() - 3600,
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
        store.create_admin("Javiju", "hunter2pass").unwrap();
        assert!(!store.setup_required());
        // Second create → closed.
        assert!(store.create_admin("other", "anotherpass").is_err());
        // Case-insensitive lookup, correct password → JWT.
        assert!(store.login("javiju", "hunter2pass").is_some());
        assert!(store.login("javiju", "bad").is_none());
        assert!(store.login("nope", "hunter2pass").is_none());
    }

    #[test]
    fn create_admin_rejects_short_password() {
        let mut store = AccountStore::default();
        assert!(store.create_admin("a", "short").is_err());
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
        // A different string does not.
        assert!(store.authenticate("blazer_bogus").is_none());
        // Revoke → no longer authenticates.
        let key_id = store.accounts[0].api_keys[0].id.clone();
        assert!(store.remove_api_key("admin", &key_id).unwrap());
        assert!(store.authenticate(&raw).is_none());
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
