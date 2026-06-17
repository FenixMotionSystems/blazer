use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tracing::warn;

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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthStore {
    #[serde(default)]
    pub namespaces: BTreeMap<String, BTreeMap<String, StoredCredential>>,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn normalize_scope(value: &str) -> Option<String> {
    let normalized = value.trim().to_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

fn default_auth_store_path() -> Option<PathBuf> {
    std::env::var_os("CODEX_AUTH_FILE")
        .or_else(|| std::env::var_os("BLAZER_AUTH_FILE"))
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".blazer").join("auth.json")))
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
    let tmp = dir.join(format!(".{}.{}.tmp", file_name, std::process::id()));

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

fn write_auth_store(path: &PathBuf, store: &AuthStore) -> Result<()> {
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

    pub fn save_to_path(&self, path: &PathBuf) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    fn unique_temp_path(name: &str) -> PathBuf {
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
            std::env::set_var("CODEX_AUTH_FILE", &path);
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
            std::env::remove_var("CODEX_AUTH_FILE");
        }
    }

    #[test]
    fn store_and_remove_helpers_update_file() {
        let _guard = env_lock().lock().unwrap();
        let path = unique_temp_path("helpers");
        let _ = std::fs::remove_file(&path);

        // SAFETY: tests serialize access to process env with a global mutex.
        unsafe {
            std::env::set_var("CODEX_AUTH_FILE", &path);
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
            std::env::remove_var("CODEX_AUTH_FILE");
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
            std::env::set_var("CODEX_AUTH_FILE", &path);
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
            std::env::remove_var("CODEX_AUTH_FILE");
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
