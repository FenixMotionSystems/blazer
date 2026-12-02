//! Generic Storage / NAS Connector (`storage_read`, `storage_write`).
//!
//! Designed as an OSS-ready, multi-backend storage manager so users can connect
//! any personal NAS or cloud drive without vendor lock-in:
//! - **`local` / mounted NAS**: Local directory, Samba/CIFS share, NFS, SSHFS,
//!   or Docker volume mounted into `blazer-server` (e.g. `/opt/blazer/data/nas`
//!   or `~/Servidor`). Enforces strict canonical-root sandboxing so paths and
//!   symlinks can never escape the configured root.
//! - **`webdav`**: Direct HTTP/HTTPS WebDAV client (`PROPFIND`, `GET`, `PUT`,
//!   `MKCOL`, `MOVE`, `COPY`, `DELETE`) compatible with Nextcloud, OwnCloud,
//!   Synology, TrueNAS, Copyparty, Dufs, and Hetzner Storage Box. Supports
//!   Basic auth (`password`, `password_env`, or `password_file` like `~/.davpass`)
//!   and Bearer tokens.
//! - **`rclone`**: Delegates to the `rclone` binary when installed, unlocking
//!   Google Drive, OneDrive, Dropbox, S3 / MinIO / Cloudflare R2, SFTP, and 70+
//!   cloud backends using the user's configured `rclone` remotes.
//!
//! Split into two tool entry points matching Blazer's permission model:
//! - [`storage_read`] (`is_read_only = true`): `remotes`, `list`, `search`,
//!   `read`, and `stage` (copies a file into the session/workspace so the agent
//!   can run `ocr`, `render_pdf_pages`, or `image_analysis` on it).
//! - [`storage_write`] (`is_read_only = false`, requires confirmation): `save`,
//!   `mkdir`, `move` (rename), `copy`, and `delete`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

fn storage_tmp_dir() -> PathBuf {
    blazer_common::machine_guard::scratch_dir("tmp")
}

const DEFAULT_MAX_READ_CHARS: usize = 16_000;
const MAX_READ_CHARS_LIMIT: usize = 80_000;
const DEFAULT_MAX_SEARCH_RESULTS: usize = 30;
const MAX_SEARCH_RESULTS_LIMIT: usize = 100;
const MAX_LIST_ENTRIES: usize = 200;

/// Top-level storage configuration (`~/.blazer/storage.json` or `BLAZER_STORAGE_CONFIG`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StorageConnectorConfig {
    /// Name of the default remote when `remote` is omitted in tool calls.
    #[serde(default)]
    pub default_remote: Option<String>,
    /// Named storage remotes (e.g. `"nas"`, `"nextcloud"`, `"gdrive"`, `"onedrive"`).
    #[serde(default)]
    pub remotes: BTreeMap<String, StorageRemoteConfig>,
}

/// Configuration for a single named storage remote.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageRemoteConfig {
    /// Human-readable label shown in UI / `remotes` listing.
    #[serde(default)]
    pub label: Option<String>,
    /// When true, `storage_write` refuses all mutating operations on this remote.
    #[serde(default)]
    pub read_only: bool,
    /// Backend driver configuration.
    #[serde(flatten)]
    pub driver: StorageDriverConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StorageDriverConfig {
    /// Local directory, Samba/NFS/SSHFS mount, or Docker volume.
    Local { path: PathBuf },
    /// HTTP/HTTPS WebDAV server (Nextcloud, OwnCloud, Synology, Copyparty, Dufs, etc.).
    Webdav {
        url: String,
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        password_env: Option<String>,
        #[serde(default)]
        password_file: Option<PathBuf>,
        #[serde(default)]
        bearer_token_env: Option<String>,
    },
    /// `rclone` remote (Google Drive, OneDrive, Dropbox, S3, SFTP, etc.).
    Rclone {
        /// e.g. `"gdrive:"`, `"gdrive:Projects"`, `"onedrive:Docs"`, `"sftp:nas"`
        remote: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageEntry {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub modified: Option<String>,
}

/// Returns true when at least one storage remote is configured (via
/// `~/.blazer/storage.json`, `BLAZER_STORAGE_CONFIG`, `BLAZER_NAS_DIR`,
/// `BLAZER_STORAGE_DIR`, `BLAZER_WEBDAV_URL`, or `BLAZER_RCLONE_REMOTE`).
pub fn has_configured_storage_remotes() -> bool {
    load_storage_config()
        .map(|cfg| !cfg.remotes.is_empty())
        .unwrap_or(false)
}

/// Load the effective storage configuration from disk and environment variables.
pub fn load_storage_config() -> Result<StorageConnectorConfig> {
    let mut config = StorageConnectorConfig::default();

    let config_path = std::env::var("BLAZER_STORAGE_CONFIG")
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| Some(blazer_common::machine_guard::blazer_dir().join("storage.json")));

    if let Some(path) = config_path {
        if path.is_file() {
            let raw = std::fs::read_to_string(&path)
                .with_context(|| format!("Failed to read storage config at {}", path.display()))?;
            config = serde_json::from_str(&raw)
                .with_context(|| format!("Invalid JSON in storage config at {}", path.display()))?;
        }
    }

    // Environment variable overrides / zero-config registration:
    if let Ok(nas_dir) =
        std::env::var("BLAZER_NAS_DIR").or_else(|_| std::env::var("BLAZER_STORAGE_DIR"))
    {
        let trimmed = nas_dir.trim();
        if !trimmed.is_empty() {
            config
                .remotes
                .entry("nas".to_string())
                .or_insert(StorageRemoteConfig {
                    label: Some("NAS / Local Storage".to_string()),
                    read_only: false,
                    driver: StorageDriverConfig::Local {
                        path: expand_tilde(Path::new(trimmed)),
                    },
                });
            if config.default_remote.is_none() {
                config.default_remote = Some("nas".to_string());
            }
        }
    }

    if let Ok(webdav_url) = std::env::var("BLAZER_WEBDAV_URL") {
        let trimmed = webdav_url.trim();
        if !trimmed.is_empty() {
            let username = std::env::var("BLAZER_WEBDAV_USER").ok();
            // `~/.davpass` is curl's own file, not ours: the person's real
            // home on purpose, and only ever read.
            let default_davpass = dirs::home_dir()
                .map(|h| h.join(".davpass"))
                .filter(|p| p.is_file());
            config
                .remotes
                .entry("webdav".to_string())
                .or_insert(StorageRemoteConfig {
                    label: Some("WebDAV Storage".to_string()),
                    read_only: false,
                    driver: StorageDriverConfig::Webdav {
                        url: trimmed.to_string(),
                        username,
                        password: None,
                        password_env: Some("BLAZER_WEBDAV_PASSWORD".to_string()),
                        password_file: default_davpass,
                        bearer_token_env: Some("BLAZER_WEBDAV_TOKEN".to_string()),
                    },
                });
            if config.default_remote.is_none() {
                config.default_remote = Some("webdav".to_string());
            }
        }
    }

    if let Ok(rclone_remote) = std::env::var("BLAZER_RCLONE_REMOTE") {
        let trimmed = rclone_remote.trim();
        if !trimmed.is_empty() {
            config
                .remotes
                .entry("cloud".to_string())
                .or_insert(StorageRemoteConfig {
                    label: Some(format!("rclone ({trimmed})")),
                    read_only: false,
                    driver: StorageDriverConfig::Rclone {
                        remote: trimmed.to_string(),
                    },
                });
            if config.default_remote.is_none() {
                config.default_remote = Some("cloud".to_string());
            }
        }
    }

    // Automatic discovery of ~/Servidor if no remotes are configured and ~/Servidor is non-empty
    if config.remotes.is_empty() {
        // `~/Servidor` is the person's own NAS folder: their home, not Blazer's.
        if let Some(home) = dirs::home_dir() {
            let servidor = home.join("Servidor");
            if is_non_empty_dir(&servidor) {
                config.remotes.insert(
                    "nas".to_string(),
                    StorageRemoteConfig {
                        label: Some("Servidor NAS (~/Servidor)".to_string()),
                        read_only: false,
                        driver: StorageDriverConfig::Local { path: servidor },
                    },
                );
                config.default_remote = Some("nas".to_string());
            }
        }
    }

    Ok(config)
}

fn is_non_empty_dir(path: &Path) -> bool {
    std::fs::read_dir(path)
        .ok()
        .and_then(|mut rd| rd.next())
        .is_some()
}

/// `~` in a configured remote is the person's home, so it is expanded against
/// the real one: it names a folder of theirs, not Blazer's.
fn expand_tilde(path: &Path) -> PathBuf {
    if let Ok(stripped) = path.strip_prefix("~") {
        if let Some(home) = dirs::home_dir() {
            return home.join(stripped);
        }
    }
    path.to_path_buf()
}

fn resolve_remote<'a>(
    config: &'a StorageConnectorConfig,
    requested: Option<&str>,
) -> Result<(&'a str, &'a StorageRemoteConfig)> {
    if config.remotes.is_empty() {
        bail!(
            "No storage remotes are configured. Configure ~/.blazer/storage.json or set BLAZER_NAS_DIR / BLAZER_WEBDAV_URL / BLAZER_RCLONE_REMOTE."
        );
    }

    if let Some(name) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((k, v)) = config.remotes.get_key_value(name) {
            return Ok((k.as_str(), v));
        }
        let available: Vec<&str> = config.remotes.keys().map(String::as_str).collect();
        bail!(
            "Unknown storage remote '{name}'. Available remotes: {}",
            available.join(", ")
        );
    }

    if let Some(def) = config.default_remote.as_deref() {
        if let Some((k, v)) = config.remotes.get_key_value(def) {
            return Ok((k.as_str(), v));
        }
    }

    let (k, v) = config.remotes.iter().next().unwrap();
    Ok((k.as_str(), v))
}

/// Normalize a user-supplied relative path inside a remote (`"/docs/spec.pdf"` -> `"docs/spec.pdf"`).
///
/// Rejects `..` parent traversal, null bytes, and Windows drive prefixes so a
/// path can never escape the root of a local, WebDAV, or rclone remote.
pub fn normalize_remote_rel_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.contains('\0') {
        bail!("Invalid storage path: contains null byte");
    }
    let normalized_slashes = trimmed.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for segment in normalized_slashes.split('/') {
        let seg = segment.trim();
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            bail!("Invalid storage path '{raw}': parent traversal ('..') is not allowed");
        }
        if seg.contains(':') && parts.is_empty() {
            bail!("Invalid storage path '{raw}': drive/scheme prefixes are not allowed");
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

/// Resolve a relative remote path inside a local root directory, verifying that
/// the canonical path (or its nearest existing ancestor) remains strictly inside
/// the canonical root directory (preventing symlink escapes).
pub fn resolve_safe_local_path(root: &Path, raw_rel: &str) -> Result<(PathBuf, String)> {
    let expanded_root = expand_tilde(root);
    let canonical_root = std::fs::canonicalize(&expanded_root).with_context(|| {
        format!(
            "Storage root directory '{}' does not exist or is inaccessible",
            expanded_root.display()
        )
    })?;

    let clean_rel = normalize_remote_rel_path(raw_rel)?;
    let joined = if clean_rel.is_empty() {
        canonical_root.clone()
    } else {
        let mut p = canonical_root.clone();
        for seg in clean_rel.split('/') {
            p.push(seg);
        }
        p
    };

    // Walk up to the nearest existing ancestor and canonicalize it to block symlink escapes.
    let mut probe = joined.as_path();
    while !probe.exists() {
        if let Some(parent) = probe.parent() {
            probe = parent;
        } else {
            break;
        }
    }
    let canonical_probe = std::fs::canonicalize(probe).with_context(|| {
        format!(
            "Failed to resolve path inside storage root: {}",
            joined.display()
        )
    })?;

    if !canonical_probe.starts_with(&canonical_root) {
        bail!(
            "Security error: path '{}' escapes storage root '{}'",
            raw_rel,
            canonical_root.display()
        );
    }

    // If the target itself exists (e.g. a symlink), verify its canonical target too.
    if joined.exists() {
        let canonical_target = std::fs::canonicalize(&joined)?;
        if !canonical_target.starts_with(&canonical_root) {
            bail!(
                "Security error: symlink '{}' points outside storage root '{}'",
                raw_rel,
                canonical_root.display()
            );
        }
    }

    Ok((joined, clean_rel))
}

// =============================================================================
// 1. Read-Only Entry Point (`storage_read`)
// =============================================================================

pub async fn storage_read(
    args: &Value,
    stage_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Result<String> {
    let config = load_storage_config()?;
    storage_read_with_config(&config, args, stage_dir, workspace_root).await
}

pub async fn storage_read_with_config(
    config: &StorageConnectorConfig,
    args: &Value,
    stage_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Result<String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("list")
        .to_ascii_lowercase();

    if matches!(action.as_str(), "remotes" | "mounts" | "status") {
        return Ok(format_remotes_status(config));
    }

    let requested_remote = args
        .get("remote")
        .or_else(|| args.get("mount"))
        .and_then(|v| v.as_str());
    let (remote_name, remote_cfg) = resolve_remote(config, requested_remote)?;
    let raw_path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");

    match action.as_str() {
        "list" | "ls" => {
            let entries = list_entries(remote_cfg, raw_path).await?;
            Ok(format_list_output(remote_name, raw_path, &entries))
        }
        "stat" | "info" => stat_remote_entry(remote_name, remote_cfg, raw_path).await,
        "search" | "find" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let content_query = args
                .get("content_query")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if query.is_empty() && content_query.is_none() {
                bail!(
                    "storage_read(action=\"search\") requires 'query' (filename/glob) and/or 'content_query'"
                );
            }
            let max_results = args
                .get("max_results")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or(DEFAULT_MAX_SEARCH_RESULTS)
                .clamp(1, MAX_SEARCH_RESULTS_LIMIT);

            search_entries(
                remote_name,
                remote_cfg,
                raw_path,
                query,
                content_query,
                max_results,
            )
            .await
        }
        "read" | "cat" => {
            if raw_path.trim().is_empty() {
                bail!("storage_read(action=\"read\") requires a non-empty 'path'");
            }
            let offset = args
                .get("offset")
                .and_then(|v| v.as_u64())
                .map(|n| n.max(1) as usize);
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|n| n.max(1) as usize);
            let max_chars = args
                .get("max_chars")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or(DEFAULT_MAX_READ_CHARS)
                .clamp(500, MAX_READ_CHARS_LIMIT);

            read_text_file(remote_name, remote_cfg, raw_path, offset, limit, max_chars).await
        }
        "stage" | "pull" | "download" => {
            if raw_path.trim().is_empty() {
                bail!("storage_read(action=\"stage\") requires a non-empty 'path'");
            }
            let custom_dest = args
                .get("dest_path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            stage_file_to_local(
                remote_name,
                remote_cfg,
                raw_path,
                custom_dest,
                stage_dir,
                workspace_root,
            )
            .await
        }
        other => bail!(
            "Unsupported storage_read action '{other}'. Expected one of: 'remotes', 'mounts', 'list', 'stat', 'search', 'read', 'stage'."
        ),
    }
}

// =============================================================================
// 2. Write / Management Entry Point (`storage_write`)
// =============================================================================

pub async fn storage_write(args: &Value, workspace_root: Option<&Path>) -> Result<String> {
    let config = load_storage_config()?;
    storage_write_with_config(&config, args, workspace_root).await
}

pub async fn storage_write_with_config(
    config: &StorageConnectorConfig,
    args: &Value,
    workspace_root: Option<&Path>,
) -> Result<String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "storage_write requires an 'action' parameter ('save', 'mkdir', 'move', 'copy', or 'delete')"
            )
        })?
        .to_ascii_lowercase();

    let requested_remote = args
        .get("remote")
        .or_else(|| args.get("mount"))
        .and_then(|v| v.as_str());
    let (remote_name, remote_cfg) = resolve_remote(config, requested_remote)?;

    if remote_cfg.read_only {
        bail!(
            "Storage remote '{remote_name}' is configured as read-only; write action '{action}' is not permitted."
        );
    }

    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("storage_write(action=\"{action}\") requires 'path'"))?;

    let overwrite = args
        .get("overwrite")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    match action.as_str() {
        "save" | "upload" | "write" => {
            let source_path = args
                .get("source_path")
                .or_else(|| args.get("local_path"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let inline_content = args.get("content").and_then(|v| v.as_str());

            let bytes = if let Some(src) = source_path {
                let resolved_src = resolve_workspace_source_path(src, workspace_root)?;
                tokio::fs::read(&resolved_src).await.with_context(|| {
                    format!("Failed to read source_path '{}'", resolved_src.display())
                })?
            } else if let Some(text) = inline_content {
                text.as_bytes().to_vec()
            } else {
                bail!(
                    "storage_write(action=\"save\") requires either 'source_path'/'local_path' (local file) or 'content' (inline text)"
                );
            };

            save_bytes_to_remote(remote_name, remote_cfg, raw_path, &bytes, overwrite).await
        }
        "mkdir" => mkdir_on_remote(remote_name, remote_cfg, raw_path).await,
        "move" | "rename" | "mv" => {
            let dest_path = args
                .get("dest_path")
                .or_else(|| args.get("to_path"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("storage_write(action=\"move\") requires 'dest_path' or 'to_path'")
                })?;
            move_on_remote(remote_name, remote_cfg, raw_path, dest_path, overwrite).await
        }
        "copy" | "cp" => {
            let dest_path = args
                .get("dest_path")
                .or_else(|| args.get("to_path"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("storage_write(action=\"copy\") requires 'dest_path' or 'to_path'")
                })?;
            copy_on_remote(remote_name, remote_cfg, raw_path, dest_path, overwrite).await
        }
        "delete" | "rm" | "remove" => {
            let recursive = args
                .get("recursive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            delete_on_remote(remote_name, remote_cfg, raw_path, recursive).await
        }
        other => bail!(
            "Unsupported storage_write action '{other}'. Expected one of: 'save', 'write', 'upload', 'mkdir', 'move', 'copy', 'delete'."
        ),
    }
}

fn resolve_workspace_source_path(raw: &str, workspace_root: Option<&Path>) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        bail!("Invalid source_path '{raw}'");
    }

    let security = blazer_common::tools::SecurityRules::default();
    if security.is_path_blocked(trimmed) || trimmed.contains(".blazer/auth.json") {
        bail!("Blocked sensitive source_path '{raw}'");
    }

    let expanded = expand_tilde(Path::new(trimmed));
    let candidate = if expanded.is_absolute() {
        expanded
    } else if let Some(root) = workspace_root {
        root.join(expanded)
    } else {
        std::env::current_dir()?.join(expanded)
    };

    let candidate_str = candidate.to_string_lossy();
    if security.is_path_blocked(&candidate_str) || candidate_str.contains(".blazer/auth.json") {
        bail!("Blocked sensitive source_path '{}'", candidate.display());
    }

    let canonical_src = std::fs::canonicalize(&candidate)
        .with_context(|| format!("source_path '{}' does not exist", candidate.display()))?;
    let canonical_str = canonical_src.to_string_lossy();
    if security.is_path_blocked(&canonical_str) || canonical_str.contains(".blazer/auth.json") {
        bail!(
            "Blocked sensitive source_path '{}'",
            canonical_src.display()
        );
    }

    if let Some(root) = workspace_root {
        let canonical_root = std::fs::canonicalize(root)
            .with_context(|| format!("Invalid workspace_root '{}'", root.display()))?;
        if !canonical_src.starts_with(&canonical_root) {
            bail!(
                "Security error: source_path '{}' escapes workspace root '{}'",
                canonical_src.display(),
                canonical_root.display()
            );
        }
    }

    Ok(canonical_src)
}

async fn stat_remote_entry(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_path: &str,
) -> Result<String> {
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    match &remote.driver {
        StorageDriverConfig::Local { path } => {
            let (target, _) = resolve_safe_local_path(path, raw_path)?;
            let meta = tokio::fs::metadata(&target).await.with_context(|| {
                format!("Path '/{clean_rel}' does not exist on '{remote_name}'")
            })?;
            let kind = if meta.is_dir() { "directory" } else { "file" };
            let size = if meta.is_dir() {
                "-".to_string()
            } else {
                format!("{} ({} B)", format_bytes(meta.len()), meta.len())
            };
            let modified = meta
                .modified()
                .ok()
                .map(|t| {
                    DateTime::<Local>::from(t)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_else(|| "unknown".to_string());
            Ok(format!(
                "### Stat `{remote_name}:/{clean_rel}`\n- **Type**: {kind}\n- **Size**: {size}\n- **Modified**: {modified}"
            ))
        }
        _ => {
            let parent = clean_rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            let entries = list_entries(remote, parent).await?;
            if clean_rel.is_empty() {
                return Ok(format!(
                    "### Stat `{remote_name}:/`\n- **Type**: directory\n- **Entries**: {}",
                    entries.len()
                ));
            }
            if let Some(entry) = entries.iter().find(|e| e.rel_path == clean_rel) {
                let kind = if entry.is_dir { "directory" } else { "file" };
                let size = entry
                    .size_bytes
                    .map(|b| format!("{} ({b} B)", format_bytes(b)))
                    .unwrap_or_else(|| "-".to_string());
                let modified = entry.modified.as_deref().unwrap_or("unknown");
                Ok(format!(
                    "### Stat `{remote_name}:/{clean_rel}`\n- **Type**: {kind}\n- **Size**: {size}\n- **Modified**: {modified}"
                ))
            } else {
                bail!("Path '/{clean_rel}' not found on remote '{remote_name}'")
            }
        }
    }
}

// =============================================================================
// Driver Dispatchers
// =============================================================================

fn format_remotes_status(config: &StorageConnectorConfig) -> String {
    if config.remotes.is_empty() {
        return "No storage remotes are currently configured.\n\n\
                To configure storage remotes, create `~/.blazer/storage.json` or set `BLAZER_NAS_DIR`, `BLAZER_WEBDAV_URL`, or `BLAZER_RCLONE_REMOTE`."
            .to_string();
    }

    let mut out = String::from("## Configured Storage Remotes\n\n");
    for (name, remote) in &config.remotes {
        let is_default = config.default_remote.as_deref() == Some(name.as_str())
            || (config.default_remote.is_none()
                && config.remotes.keys().next().map(String::as_str) == Some(name.as_str()));
        let default_badge = if is_default { " *(default)*" } else { "" };
        let mode_badge = if remote.read_only {
            "read-only"
        } else {
            "read-write"
        };
        let label = remote.label.as_deref().unwrap_or(name.as_str());
        let driver_desc = match &remote.driver {
            StorageDriverConfig::Local { path } => {
                let expanded = expand_tilde(path);
                let status = if expanded.is_dir() {
                    "mounted/ready"
                } else {
                    "not found / unmounted"
                };
                format!("`local` (`{}` — {status})", expanded.display())
            }
            StorageDriverConfig::Webdav { url, .. } => format!("`webdav` (`{url}`)"),
            StorageDriverConfig::Rclone { remote: r } => format!("`rclone` (`{r}`)"),
        };
        out.push_str(&format!(
            "- **`{name}`**{default_badge}: {label} · {driver_desc} · `{mode_badge}`\n"
        ));
    }
    out
}

async fn list_entries(remote: &StorageRemoteConfig, raw_path: &str) -> Result<Vec<StorageEntry>> {
    match &remote.driver {
        StorageDriverConfig::Local { path } => list_local_entries(path, raw_path).await,
        StorageDriverConfig::Webdav { .. } => list_webdav_entries(&remote.driver, raw_path).await,
        StorageDriverConfig::Rclone { remote: r } => list_rclone_entries(r, raw_path).await,
    }
}

async fn list_local_entries(root: &Path, raw_path: &str) -> Result<Vec<StorageEntry>> {
    let (target_dir, clean_rel) = resolve_safe_local_path(root, raw_path)?;
    if !target_dir.exists() {
        bail!("Path '/{clean_rel}' does not exist on storage remote");
    }
    if !target_dir.is_dir() {
        bail!("Path '/{clean_rel}' is a file, not a directory");
    }

    let mut rd = tokio::fs::read_dir(&target_dir).await?;
    let mut entries = Vec::new();
    while let Ok(Some(entry)) = rd.next_entry().await {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        let is_dir = meta.is_dir();
        let size_bytes = if is_dir { None } else { Some(meta.len()) };
        let modified = meta.modified().ok().map(|t| {
            DateTime::<Local>::from(t)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        });
        let rel_path = if clean_rel.is_empty() {
            name.clone()
        } else {
            format!("{clean_rel}/{name}")
        };
        entries.push(StorageEntry {
            name,
            rel_path,
            is_dir,
            size_bytes,
            modified,
        });
    }

    sort_storage_entries(&mut entries);
    Ok(entries)
}

fn sort_storage_entries(entries: &mut [StorageEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
}

fn format_list_output(remote_name: &str, raw_path: &str, entries: &[StorageEntry]) -> String {
    let clean_rel = normalize_remote_rel_path(raw_path).unwrap_or_default();
    let display_path = if clean_rel.is_empty() {
        "/".to_string()
    } else {
        format!("/{clean_rel}")
    };

    if entries.is_empty() {
        return format!("Storage `{remote_name}:{display_path}` is empty.");
    }

    let mut out = format!(
        "### Storage `{remote_name}:{display_path}` ({} item(s))\n\n",
        entries.len()
    );
    for entry in entries.iter().take(MAX_LIST_ENTRIES) {
        let kind = if entry.is_dir { "[DIR] " } else { "[FILE]" };
        let slash = if entry.is_dir { "/" } else { "" };
        let size = entry
            .size_bytes
            .map(|b| format!(" · {}", format_bytes(b)))
            .unwrap_or_default();
        let date = entry
            .modified
            .as_deref()
            .map(|d| format!(" · {d}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "- `{kind}` **`{}{slash}`** (`/{}`){size}{date}\n",
            entry.name, entry.rel_path
        ));
    }
    if entries.len() > MAX_LIST_ENTRIES {
        out.push_str(&format!(
            "\n_(...and {} more entries; use `search` to filter)_\n",
            entries.len() - MAX_LIST_ENTRIES
        ));
    }
    out
}

async fn search_entries(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_path: &str,
    query: &str,
    content_query: Option<&str>,
    max_results: usize,
) -> Result<String> {
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    let query_lower = query.to_ascii_lowercase();
    let glob_pat = if query.contains('*') || query.contains('?') {
        glob::Pattern::new(&query_lower).ok()
    } else {
        None
    };

    let matches_name = |name: &str, rel: &str| -> bool {
        if query_lower.is_empty() {
            return true;
        }
        let name_l = name.to_ascii_lowercase();
        let rel_l = rel.to_ascii_lowercase();
        if let Some(pat) = &glob_pat {
            pat.matches(&name_l) || pat.matches(&rel_l)
        } else {
            name_l.contains(&query_lower) || rel_l.contains(&query_lower)
        }
    };

    match &remote.driver {
        StorageDriverConfig::Local { path } => {
            let (start_dir, _) = resolve_safe_local_path(path, &clean_rel)?;
            let canonical_root = std::fs::canonicalize(expand_tilde(path))?;
            let content_q_lower = content_query.map(str::to_ascii_lowercase);

            let mut matched = Vec::new();
            for entry in walkdir::WalkDir::new(&start_dir)
                .follow_links(false)
                .max_depth(12)
                .into_iter()
                .filter_map(|e| e.ok())
            {
                if entry.path() == start_dir {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let Ok(rel_os) = entry.path().strip_prefix(&canonical_root) else {
                    continue;
                };
                let rel_str = rel_os.to_string_lossy().replace('\\', "/");
                if !matches_name(&name, &rel_str) {
                    continue;
                }

                let meta = entry.metadata().ok();
                let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
                let size_bytes = meta.as_ref().and_then(|m| (!m.is_dir()).then(|| m.len()));

                let mut snippet: Option<String> = None;
                if let Some(cq) = &content_q_lower {
                    if is_dir || size_bytes.unwrap_or(0) > 2 * 1024 * 1024 {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(entry.path()) else {
                        continue;
                    };
                    let mut found_line = None;
                    for (idx, line) in text.lines().enumerate() {
                        if line.to_ascii_lowercase().contains(cq) {
                            found_line = Some(format!("L{}: {}", idx + 1, line.trim()));
                            break;
                        }
                    }
                    let Some(line_hit) = found_line else {
                        continue;
                    };
                    snippet = Some(line_hit);
                }

                matched.push((
                    StorageEntry {
                        name,
                        rel_path: rel_str,
                        is_dir,
                        size_bytes,
                        modified: None,
                    },
                    snippet,
                ));
                if matched.len() >= max_results {
                    break;
                }
            }

            if matched.is_empty() {
                return Ok(format!(
                    "No files matched query '{query}'{} in `{remote_name}:/{clean_rel}`.",
                    content_query
                        .map(|c| format!(" (content: '{c}')"))
                        .unwrap_or_default()
                ));
            }

            let mut out = format!(
                "### Search results in `{remote_name}:/{clean_rel}` ({} match(es))\n\n",
                matched.len()
            );
            for (entry, snippet) in matched {
                let kind = if entry.is_dir { "[DIR] " } else { "[FILE]" };
                let size = entry
                    .size_bytes
                    .map(|b| format!(" · {}", format_bytes(b)))
                    .unwrap_or_default();
                out.push_str(&format!("- `{kind}` **`/{}`**{size}\n", entry.rel_path));
                if let Some(s) = snippet {
                    out.push_str(&format!("  - Match: `{s}`\n"));
                }
            }
            Ok(out)
        }
        StorageDriverConfig::Webdav { .. } => {
            let entries = list_webdav_entries(&remote.driver, &clean_rel).await?;
            let matched: Vec<&StorageEntry> = entries
                .iter()
                .filter(|e| matches_name(&e.name, &e.rel_path))
                .take(max_results)
                .collect();
            if matched.is_empty() {
                return Ok(format!(
                    "No entries matched '{query}' in `{remote_name}:/{clean_rel}`."
                ));
            }
            let mut out = format!(
                "### Search results in `{remote_name}:/{clean_rel}` ({} match(es))\n\n",
                matched.len()
            );
            for e in matched {
                let kind = if e.is_dir { "[DIR] " } else { "[FILE]" };
                out.push_str(&format!("- `{kind}` **`/{}`**\n", e.rel_path));
            }
            Ok(out)
        }
        StorageDriverConfig::Rclone { remote: r } => {
            let entries = list_rclone_entries_recursive(r, &clean_rel).await?;
            let matched: Vec<&StorageEntry> = entries
                .iter()
                .filter(|e| matches_name(&e.name, &e.rel_path))
                .take(max_results)
                .collect();
            if matched.is_empty() {
                return Ok(format!(
                    "No entries matched '{query}' in `{remote_name}:/{clean_rel}`."
                ));
            }
            let mut out = format!(
                "### Search results in `{remote_name}:/{clean_rel}` ({} match(es))\n\n",
                matched.len()
            );
            for e in matched {
                let kind = if e.is_dir { "[DIR] " } else { "[FILE]" };
                let size = e
                    .size_bytes
                    .map(|b| format!(" · {}", format_bytes(b)))
                    .unwrap_or_default();
                out.push_str(&format!("- `{kind}` **`/{}`**{size}\n", e.rel_path));
            }
            Ok(out)
        }
    }
}

async fn read_text_file(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
    max_chars: usize,
) -> Result<String> {
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    let bytes = fetch_file_bytes(remote, &clean_rel).await?;
    let text = String::from_utf8(bytes).map_err(|_| {
        anyhow::anyhow!(
            "File '/{clean_rel}' on '{remote_name}' is binary (not valid UTF-8). Use storage_read(action=\"stage\", path=\"/{clean_rel}\") to copy it locally for OCR, PDF rendering, or image analysis."
        )
    })?;

    let all_lines: Vec<&str> = text.lines().collect();
    let total_lines = all_lines.len();
    let start_idx = offset.unwrap_or(1).saturating_sub(1).min(total_lines);
    let end_idx = match limit {
        Some(lim) => (start_idx + lim).min(total_lines),
        None => total_lines,
    };

    let mut body = String::new();
    for (idx, line) in all_lines[start_idx..end_idx].iter().enumerate() {
        let line_no = start_idx + idx + 1;
        body.push_str(&format!("{line_no:>5} | {line}\n"));
        if body.chars().count() >= max_chars {
            body.push_str(&format!(
                "\n... [truncated at {max_chars} chars; pass offset={} to continue reading]\n",
                line_no + 1
            ));
            break;
        }
    }

    Ok(format!(
        "### `{remote_name}:/{clean_rel}` (lines {}–{} of {total_lines})\n\n{}",
        start_idx + 1,
        end_idx,
        body
    ))
}

async fn stage_file_to_local(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_path: &str,
    custom_dest: Option<&str>,
    stage_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Result<String> {
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    let file_name = Path::new(&clean_rel)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Invalid file path '{raw_path}'"))?;

    let dest_path = if let Some(custom) = custom_dest {
        let p = Path::new(custom);
        if p.is_absolute() {
            if let Some(root) = workspace_root {
                let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
                if !p.starts_with(&canon_root) && !p.starts_with(root) {
                    bail!(
                        "dest_path '{}' must be inside the active workspace '{}'",
                        p.display(),
                        root.display()
                    );
                }
            }
            p.to_path_buf()
        } else if let Some(root) = workspace_root {
            let rel = normalize_remote_rel_path(custom)?;
            root.join(rel)
        } else {
            let base = stage_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| storage_tmp_dir().join("storage").join(remote_name));
            let rel = normalize_remote_rel_path(custom)?;
            base.join(rel)
        }
    } else {
        let base = stage_dir
            .map(|d| d.join("storage").join(remote_name))
            .unwrap_or_else(|| storage_tmp_dir().join("storage").join(remote_name));
        base.join(file_name)
    };

    if let Some(parent) = dest_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let bytes = fetch_file_bytes(remote, &clean_rel).await?;
    tokio::fs::write(&dest_path, &bytes)
        .await
        .with_context(|| format!("Failed to write staged file to {}", dest_path.display()))?;

    let mut out = format!(
        "Staged `{remote_name}:/{clean_rel}` ({}) to local path:\n\
         path: {}\n",
        format_bytes(bytes.len() as u64),
        dest_path.display()
    );
    if let Some(root) = workspace_root {
        if let Ok(rel) = dest_path.strip_prefix(root) {
            out.push_str(&format!("workspace_path: {}\n", rel.display()));
        }
    }

    let ext = dest_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => out.push_str("mime_type: image/png\n"),
        "jpg" | "jpeg" => out.push_str("mime_type: image/jpeg\n"),
        "webp" => out.push_str("mime_type: image/webp\n"),
        "gif" => out.push_str("mime_type: image/gif\n"),
        "pdf" => {
            out.push_str(
                "mime_type: application/pdf\n\
                 _Tip: Pass `path` (or `workspace_path`) to `ocr` or `render_pdf_pages` to inspect this PDF._\n",
            );
        }
        _ => {}
    }

    Ok(out)
}

async fn fetch_file_bytes(remote: &StorageRemoteConfig, clean_rel: &str) -> Result<Vec<u8>> {
    match &remote.driver {
        StorageDriverConfig::Local { path } => {
            let (local_path, _) = resolve_safe_local_path(path, clean_rel)?;
            if !local_path.is_file() {
                bail!("File '/{clean_rel}' not found on local storage remote");
            }
            Ok(tokio::fs::read(&local_path).await?)
        }
        StorageDriverConfig::Webdav { .. } => webdav_get_bytes(&remote.driver, clean_rel).await,
        StorageDriverConfig::Rclone { remote: r } => rclone_cat_bytes(r, clean_rel).await,
    }
}

async fn save_bytes_to_remote(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_path: &str,
    bytes: &[u8],
    overwrite: bool,
) -> Result<String> {
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    if clean_rel.is_empty() {
        bail!("Destination 'path' cannot be root '/'");
    }

    match &remote.driver {
        StorageDriverConfig::Local { path } => {
            let (dest, _) = resolve_safe_local_path(path, &clean_rel)?;
            if dest.exists() && !overwrite {
                bail!(
                    "File '/{clean_rel}' already exists on '{remote_name}'. Pass overwrite=true to replace it."
                );
            }
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            // Re-verify after creating parent directories
            let (verified_dest, _) = resolve_safe_local_path(path, &clean_rel)?;
            tokio::fs::write(&verified_dest, bytes).await?;
        }
        StorageDriverConfig::Webdav { .. } => {
            webdav_put_bytes(&remote.driver, &clean_rel, bytes, overwrite).await?;
        }
        StorageDriverConfig::Rclone { remote: r } => {
            rclone_write_bytes(r, &clean_rel, bytes, overwrite).await?;
        }
    }

    Ok(format!(
        "Saved {} ({}) to `{remote_name}:/{clean_rel}`.",
        bytes.len(),
        format_bytes(bytes.len() as u64)
    ))
}

async fn mkdir_on_remote(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_path: &str,
) -> Result<String> {
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    if clean_rel.is_empty() {
        bail!("Directory 'path' cannot be root '/'");
    }

    match &remote.driver {
        StorageDriverConfig::Local { path } => {
            let (dest, _) = resolve_safe_local_path(path, &clean_rel)?;
            tokio::fs::create_dir_all(&dest).await?;
        }
        StorageDriverConfig::Webdav { .. } => {
            webdav_mkcol(&remote.driver, &clean_rel).await?;
        }
        StorageDriverConfig::Rclone { remote: r } => {
            rclone_mkdir(r, &clean_rel).await?;
        }
    }

    Ok(format!("Created directory `{remote_name}:/{clean_rel}`."))
}

async fn move_on_remote(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_src: &str,
    raw_dest: &str,
    overwrite: bool,
) -> Result<String> {
    let src_rel = normalize_remote_rel_path(raw_src)?;
    let dest_rel = normalize_remote_rel_path(raw_dest)?;
    if src_rel.is_empty() || dest_rel.is_empty() {
        bail!("Source and destination paths cannot be root '/'");
    }

    match &remote.driver {
        StorageDriverConfig::Local { path } => {
            let (src, _) = resolve_safe_local_path(path, &src_rel)?;
            let (dest, _) = resolve_safe_local_path(path, &dest_rel)?;
            if !src.exists() {
                bail!("Source '/{src_rel}' does not exist on '{remote_name}'");
            }
            if dest.exists() && !overwrite {
                bail!(
                    "Destination '/{dest_rel}' already exists on '{remote_name}'. Pass overwrite=true to replace it."
                );
            }
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::rename(&src, &dest).await?;
        }
        StorageDriverConfig::Webdav { .. } => {
            webdav_move_or_copy(&remote.driver, "MOVE", &src_rel, &dest_rel, overwrite).await?;
        }
        StorageDriverConfig::Rclone { remote: r } => {
            rclone_moveto(r, &src_rel, &dest_rel).await?;
        }
    }

    Ok(format!(
        "Moved `{remote_name}:/{src_rel}` -> `{remote_name}:/{dest_rel}`."
    ))
}

async fn copy_on_remote(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_src: &str,
    raw_dest: &str,
    overwrite: bool,
) -> Result<String> {
    let src_rel = normalize_remote_rel_path(raw_src)?;
    let dest_rel = normalize_remote_rel_path(raw_dest)?;
    if src_rel.is_empty() || dest_rel.is_empty() {
        bail!("Source and destination paths cannot be root '/'");
    }

    match &remote.driver {
        StorageDriverConfig::Local { path } => {
            let (src, _) = resolve_safe_local_path(path, &src_rel)?;
            let (dest, _) = resolve_safe_local_path(path, &dest_rel)?;
            if !src.is_file() {
                bail!("Source file '/{src_rel}' does not exist on '{remote_name}'");
            }
            if dest.exists() && !overwrite {
                bail!(
                    "Destination '/{dest_rel}' already exists on '{remote_name}'. Pass overwrite=true to replace it."
                );
            }
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::copy(&src, &dest).await?;
        }
        StorageDriverConfig::Webdav { .. } => {
            webdav_move_or_copy(&remote.driver, "COPY", &src_rel, &dest_rel, overwrite).await?;
        }
        StorageDriverConfig::Rclone { remote: r } => {
            rclone_copyto(r, &src_rel, &dest_rel).await?;
        }
    }

    Ok(format!(
        "Copied `{remote_name}:/{src_rel}` -> `{remote_name}:/{dest_rel}`."
    ))
}

async fn delete_on_remote(
    remote_name: &str,
    remote: &StorageRemoteConfig,
    raw_path: &str,
    recursive: bool,
) -> Result<String> {
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    if clean_rel.is_empty() {
        bail!("Refusing to delete root '/' on storage remote '{remote_name}'");
    }

    match &remote.driver {
        StorageDriverConfig::Local { path } => {
            let (target, _) = resolve_safe_local_path(path, &clean_rel)?;
            if !target.exists() {
                bail!("Path '/{clean_rel}' does not exist on '{remote_name}'");
            }
            if target.is_dir() {
                if recursive {
                    tokio::fs::remove_dir_all(&target).await?;
                } else {
                    tokio::fs::remove_dir(&target).await.with_context(|| {
                        format!(
                            "Directory '/{clean_rel}' is not empty (pass recursive=true to delete non-empty directory)"
                        )
                    })?;
                }
            } else {
                tokio::fs::remove_file(&target).await?;
            }
        }
        StorageDriverConfig::Webdav { .. } => {
            webdav_delete(&remote.driver, &clean_rel).await?;
        }
        StorageDriverConfig::Rclone { remote: r } => {
            rclone_delete(r, &clean_rel, recursive).await?;
        }
    }

    Ok(format!("Deleted `{remote_name}:/{clean_rel}`."))
}

// =============================================================================
// WebDAV Client Helpers
// =============================================================================

fn build_webdav_url(base_url: &str, clean_rel: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if clean_rel.is_empty() {
        format!("{base}/")
    } else {
        let encoded_segments: Vec<String> = clean_rel
            .split('/')
            .map(|seg| urlencoding::encode(seg).into_owned())
            .collect();
        format!("{base}/{}", encoded_segments.join("/"))
    }
}

fn apply_webdav_auth(
    mut req: reqwest::RequestBuilder,
    driver: &StorageDriverConfig,
) -> Result<reqwest::RequestBuilder> {
    let StorageDriverConfig::Webdav {
        username,
        password,
        password_env,
        password_file,
        bearer_token_env,
        ..
    } = driver
    else {
        return Ok(req);
    };

    if let Some(tok_env) = bearer_token_env.as_deref().filter(|s| !s.is_empty()) {
        if let Ok(token) = std::env::var(tok_env) {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Ok(req.bearer_auth(trimmed));
            }
        }
    }

    if let Some(user) = username.as_deref().filter(|s| !s.is_empty()) {
        let resolved_pass = if let Some(p) = password.as_ref().filter(|s| !s.is_empty()) {
            Some(p.clone())
        } else if let Some(env_name) = password_env.as_deref().filter(|s| !s.is_empty()) {
            std::env::var(env_name).ok().map(|s| s.trim().to_string())
        } else if let Some(pf) = password_file {
            let expanded = expand_tilde(pf);
            std::fs::read_to_string(expanded)
                .ok()
                .map(|s| s.lines().next().unwrap_or("").trim().to_string())
        } else {
            None
        };
        req = req.basic_auth(user, resolved_pass);
    }

    Ok(req)
}

async fn list_webdav_entries(
    driver: &StorageDriverConfig,
    raw_path: &str,
) -> Result<Vec<StorageEntry>> {
    let StorageDriverConfig::Webdav { url, .. } = driver else {
        bail!("Expected WebDAV driver");
    };
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    let target_url = build_webdav_url(url, &clean_rel);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()?;
    let method = Method::from_bytes(b"PROPFIND")?;
    let mut headers = HeaderMap::new();
    headers.insert("Depth", HeaderValue::from_static("1"));
    headers.insert(
        reqwest::header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );

    let req = apply_webdav_auth(client.request(method, &target_url).headers(headers), driver)?;
    let resp = req.send().await.context("WebDAV PROPFIND request failed")?;
    if !resp.status().is_success() {
        bail!("WebDAV PROPFIND failed with HTTP {}", resp.status());
    }
    let xml = resp.text().await?;
    let mut entries = parse_webdav_propfind_xml(&xml, &clean_rel);
    sort_storage_entries(&mut entries);
    Ok(entries)
}

/// Parse a WebDAV `207 Multi-Status` XML response into [`StorageEntry`] items.
pub fn parse_webdav_propfind_xml(xml: &str, parent_rel: &str) -> Vec<StorageEntry> {
    let mut entries = Vec::new();
    let response_re = regex::Regex::new(
        r"(?is)<(?:[a-z0-9_]+:)?response\b[^>]*>(.*?)</(?:[a-z0-9_]+:)?response>",
    )
    .unwrap();
    let href_re =
        regex::Regex::new(r"(?is)<(?:[a-z0-9_]+:)?href\b[^>]*>(.*?)</(?:[a-z0-9_]+:)?href>")
            .unwrap();
    let collection_re = regex::Regex::new(r"(?is)<(?:[a-z0-9_]+:)?collection\b").unwrap();
    let len_re = regex::Regex::new(
        r"(?is)<(?:[a-z0-9_]+:)?getcontentlength\b[^>]*>\s*([0-9]+)\s*</(?:[a-z0-9_]+:)?getcontentlength>",
    )
    .unwrap();
    let mod_re = regex::Regex::new(
        r"(?is)<(?:[a-z0-9_]+:)?getlastmodified\b[^>]*>(.*?)</(?:[a-z0-9_]+:)?getlastmodified>",
    )
    .unwrap();

    for (idx, cap) in response_re.captures_iter(xml).enumerate() {
        let block = &cap[1];
        // The first <response> in a Depth: 1 PROPFIND is the requested directory itself.
        if idx == 0 {
            continue;
        }
        let Some(href_cap) = href_re.captures(block) else {
            continue;
        };
        let raw_href = href_cap[1].trim();
        let decoded_href = urlencoding::decode(raw_href)
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| raw_href.to_string());
        let trimmed_href = decoded_href.trim_end_matches('/');
        let Some(name) = trimmed_href.rsplit('/').next().filter(|s| !s.is_empty()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let is_dir = collection_re.is_match(block) || decoded_href.ends_with('/');
        let size_bytes = if is_dir {
            None
        } else {
            len_re
                .captures(block)
                .and_then(|c| c[1].parse::<u64>().ok())
        };
        let modified = mod_re.captures(block).map(|c| c[1].trim().to_string());
        let rel_path = if parent_rel.is_empty() {
            name.to_string()
        } else {
            format!("{parent_rel}/{name}")
        };
        entries.push(StorageEntry {
            name: name.to_string(),
            rel_path,
            is_dir,
            size_bytes,
            modified,
        });
    }
    entries
}

async fn webdav_get_bytes(driver: &StorageDriverConfig, clean_rel: &str) -> Result<Vec<u8>> {
    let StorageDriverConfig::Webdav { url, .. } = driver else {
        bail!("Expected WebDAV driver");
    };
    let target_url = build_webdav_url(url, clean_rel);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()?;
    let req = apply_webdav_auth(client.get(&target_url), driver)?;
    let resp = req.send().await?;
    if !resp.status().is_success() {
        bail!(
            "WebDAV GET '/{clean_rel}' failed with HTTP {}",
            resp.status()
        );
    }
    Ok(resp.bytes().await?.to_vec())
}

async fn webdav_put_bytes(
    driver: &StorageDriverConfig,
    clean_rel: &str,
    bytes: &[u8],
    overwrite: bool,
) -> Result<()> {
    let StorageDriverConfig::Webdav { url, .. } = driver else {
        bail!("Expected WebDAV driver");
    };
    let target_url = build_webdav_url(url, clean_rel);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()?;

    if !overwrite {
        let head_req = apply_webdav_auth(client.head(&target_url), driver)?;
        if let Ok(resp) = head_req.send().await {
            if resp.status().is_success() {
                bail!(
                    "WebDAV file '/{clean_rel}' already exists. Pass overwrite=true to replace it."
                );
            }
        }
    }

    let req = apply_webdav_auth(client.put(&target_url).body(bytes.to_vec()), driver)?;
    let resp = req.send().await?;
    if !resp.status().is_success() {
        bail!(
            "WebDAV PUT '/{clean_rel}' failed with HTTP {}",
            resp.status()
        );
    }
    Ok(())
}

async fn webdav_mkcol(driver: &StorageDriverConfig, clean_rel: &str) -> Result<()> {
    let StorageDriverConfig::Webdav { url, .. } = driver else {
        bail!("Expected WebDAV driver");
    };
    let target_url = build_webdav_url(url, clean_rel);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()?;
    let method = Method::from_bytes(b"MKCOL")?;
    let req = apply_webdav_auth(client.request(method, &target_url), driver)?;
    let resp = req.send().await?;
    if !resp.status().is_success() {
        bail!(
            "WebDAV MKCOL '/{clean_rel}' failed with HTTP {}",
            resp.status()
        );
    }
    Ok(())
}

async fn webdav_move_or_copy(
    driver: &StorageDriverConfig,
    verb: &str,
    src_rel: &str,
    dest_rel: &str,
    overwrite: bool,
) -> Result<()> {
    let StorageDriverConfig::Webdav { url, .. } = driver else {
        bail!("Expected WebDAV driver");
    };
    let src_url = build_webdav_url(url, src_rel);
    let dest_url = build_webdav_url(url, dest_rel);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let method = Method::from_bytes(verb.as_bytes())?;
    let mut headers = HeaderMap::new();
    headers.insert("Destination", HeaderValue::from_str(&dest_url)?);
    headers.insert(
        "Overwrite",
        HeaderValue::from_static(if overwrite { "T" } else { "F" }),
    );
    let req = apply_webdav_auth(client.request(method, &src_url).headers(headers), driver)?;
    let resp = req.send().await?;
    if !resp.status().is_success() {
        bail!("WebDAV {verb} failed with HTTP {}", resp.status());
    }
    Ok(())
}

async fn webdav_delete(driver: &StorageDriverConfig, clean_rel: &str) -> Result<()> {
    let StorageDriverConfig::Webdav { url, .. } = driver else {
        bail!("Expected WebDAV driver");
    };
    let target_url = build_webdav_url(url, clean_rel);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()?;
    let req = apply_webdav_auth(client.delete(&target_url), driver)?;
    let resp = req.send().await?;
    if !resp.status().is_success() {
        bail!(
            "WebDAV DELETE '/{clean_rel}' failed with HTTP {}",
            resp.status()
        );
    }
    Ok(())
}

// =============================================================================
// rclone Client Helpers
// =============================================================================

fn build_rclone_target(remote_prefix: &str, clean_rel: &str) -> Result<String> {
    let trimmed = remote_prefix.trim();
    if trimmed.starts_with('-') || !trimmed.contains(':') {
        bail!(
            "Invalid rclone remote '{trimmed}'. Expected '<remote_name>:' or '<remote_name>:<subpath>'."
        );
    }
    let base = trimmed.trim_end_matches('/');
    if clean_rel.is_empty() {
        Ok(base.to_string())
    } else if base.ends_with(':') {
        Ok(format!("{base}{clean_rel}"))
    } else {
        Ok(format!("{base}/{clean_rel}"))
    }
}

async fn list_rclone_entries(remote_prefix: &str, raw_path: &str) -> Result<Vec<StorageEntry>> {
    let clean_rel = normalize_remote_rel_path(raw_path)?;
    let target = build_rclone_target(remote_prefix, &clean_rel)?;
    let out = Command::new("rclone")
        .args(["lsjson", "--", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .context("Failed to execute rclone lsjson")?;
    if !out.status.success() {
        bail!(
            "rclone lsjson failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    parse_rclone_lsjson(&String::from_utf8_lossy(&out.stdout), &clean_rel)
}

async fn list_rclone_entries_recursive(
    remote_prefix: &str,
    clean_rel: &str,
) -> Result<Vec<StorageEntry>> {
    let target = build_rclone_target(remote_prefix, clean_rel)?;
    let out = Command::new("rclone")
        .args(["lsjson", "-R", "--", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .context("Failed to execute rclone lsjson -R")?;
    if !out.status.success() {
        bail!(
            "rclone lsjson -R failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    parse_rclone_lsjson(&String::from_utf8_lossy(&out.stdout), clean_rel)
}

fn parse_rclone_lsjson(raw_json: &str, parent_rel: &str) -> Result<Vec<StorageEntry>> {
    let arr: Vec<Value> = serde_json::from_str(raw_json).context("Invalid rclone lsjson output")?;
    let mut entries = Vec::new();
    for item in arr {
        let Some(name) = item.get("Name").and_then(|v| v.as_str()) else {
            continue;
        };
        let rel_inside = item.get("Path").and_then(|v| v.as_str()).unwrap_or(name);
        let rel_path = if parent_rel.is_empty() {
            rel_inside.to_string()
        } else {
            format!("{parent_rel}/{rel_inside}")
        };
        let is_dir = item.get("IsDir").and_then(|v| v.as_bool()).unwrap_or(false);
        let size_bytes = if is_dir {
            None
        } else {
            item.get("Size").and_then(|v| v.as_u64())
        };
        let modified = item
            .get("ModTime")
            .and_then(|v| v.as_str())
            .map(|s| s.chars().take(16).collect());
        entries.push(StorageEntry {
            name: name.to_string(),
            rel_path,
            is_dir,
            size_bytes,
            modified,
        });
    }
    sort_storage_entries(&mut entries);
    Ok(entries)
}

async fn rclone_cat_bytes(remote_prefix: &str, clean_rel: &str) -> Result<Vec<u8>> {
    let target = build_rclone_target(remote_prefix, clean_rel)?;
    let out = Command::new("rclone")
        .args(["cat", "--", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .context("Failed to execute rclone cat")?;
    if !out.status.success() {
        bail!(
            "rclone cat failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

async fn rclone_write_bytes(
    remote_prefix: &str,
    clean_rel: &str,
    bytes: &[u8],
    overwrite: bool,
) -> Result<()> {
    let target = build_rclone_target(remote_prefix, clean_rel)?;
    let tmp_file =
        storage_tmp_dir().join(format!("rclone-upload-{}", uuid::Uuid::new_v4().simple()));
    if let Some(parent) = tmp_file.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&tmp_file, bytes).await?;
    let mut cmd = Command::new("rclone");
    cmd.arg("copyto");
    if !overwrite {
        cmd.arg("--ignore-existing");
    }
    cmd.arg("--").arg(&tmp_file).arg(&target);
    let out = cmd.output().await;
    let _ = tokio::fs::remove_file(&tmp_file).await;
    let out = out.context("Failed to execute rclone copyto")?;
    if !out.status.success() {
        bail!(
            "rclone copyto failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

async fn rclone_mkdir(remote_prefix: &str, clean_rel: &str) -> Result<()> {
    let target = build_rclone_target(remote_prefix, clean_rel)?;
    let out = Command::new("rclone")
        .args(["mkdir", "--", &target])
        .output()
        .await
        .context("Failed to execute rclone mkdir")?;
    if !out.status.success() {
        bail!(
            "rclone mkdir failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

async fn rclone_moveto(remote_prefix: &str, src_rel: &str, dest_rel: &str) -> Result<()> {
    let src = build_rclone_target(remote_prefix, src_rel)?;
    let dest = build_rclone_target(remote_prefix, dest_rel)?;
    let out = Command::new("rclone")
        .args(["moveto", "--", &src, &dest])
        .output()
        .await
        .context("Failed to execute rclone moveto")?;
    if !out.status.success() {
        bail!(
            "rclone moveto failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

async fn rclone_copyto(remote_prefix: &str, src_rel: &str, dest_rel: &str) -> Result<()> {
    let src = build_rclone_target(remote_prefix, src_rel)?;
    let dest = build_rclone_target(remote_prefix, dest_rel)?;
    let out = Command::new("rclone")
        .args(["copyto", "--", &src, &dest])
        .output()
        .await
        .context("Failed to execute rclone copyto")?;
    if !out.status.success() {
        bail!(
            "rclone copyto failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

async fn rclone_delete(remote_prefix: &str, clean_rel: &str, recursive: bool) -> Result<()> {
    let target = build_rclone_target(remote_prefix, clean_rel)?;
    let subcmd = if recursive { "purge" } else { "deletefile" };
    let out = Command::new("rclone")
        .args([subcmd, "--", &target])
        .output()
        .await
        .with_context(|| format!("Failed to execute rclone {subcmd}"))?;
    if !out.status.success() {
        bail!(
            "rclone {subcmd} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config_with_local_root(root: &Path, read_only: bool) -> StorageConnectorConfig {
        let mut remotes = BTreeMap::new();
        remotes.insert(
            "nas".to_string(),
            StorageRemoteConfig {
                label: Some("Test NAS".to_string()),
                read_only,
                driver: StorageDriverConfig::Local {
                    path: root.to_path_buf(),
                },
            },
        );
        StorageConnectorConfig {
            default_remote: Some("nas".to_string()),
            remotes,
        }
    }

    #[test]
    fn rejects_path_traversal_and_normalizes_paths() {
        assert_eq!(
            normalize_remote_rel_path("/datasheets/esp32//p4.pdf").unwrap(),
            "datasheets/esp32/p4.pdf"
        );
        assert_eq!(normalize_remote_rel_path("/").unwrap(), "");
        assert!(normalize_remote_rel_path("../etc/passwd").is_err());
        assert!(normalize_remote_rel_path("datasheets/../../secret").is_err());
        assert!(normalize_remote_rel_path("C:/Windows/System32").is_err());

        let tmp = tempfile::tempdir().unwrap();
        let (resolved, rel) = resolve_safe_local_path(tmp.path(), "/docs/readme.md").unwrap();
        assert_eq!(rel, "docs/readme.md");
        assert!(resolved.starts_with(std::fs::canonicalize(tmp.path()).unwrap()));
        assert!(resolve_safe_local_path(tmp.path(), "../../etc/passwd").is_err());
    }

    #[tokio::test]
    async fn full_lifecycle_list_search_read_stage_save_move_copy_delete() {
        let nas_dir = tempfile::tempdir().unwrap();
        let stage_dir = tempfile::tempdir().unwrap();
        let cfg = test_config_with_local_root(nas_dir.path(), false);

        // 1. mkdir + save inline content
        storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "mkdir",
                "path": "/hardware/esp32"
            }),
            None,
        )
        .await
        .unwrap();

        storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "save",
                "path": "/hardware/esp32/notes.md",
                "content": "# ESP32-P4 Notes\nDual-core RISC-V at 400 MHz with 32MB PSRAM.\n"
            }),
            None,
        )
        .await
        .unwrap();

        // Saving again with overwrite=false must fail
        let dup_err = storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "save",
                "path": "/hardware/esp32/notes.md",
                "content": "overwritten"
            }),
            None,
        )
        .await;
        assert!(dup_err.is_err());

        // 2. list
        let list_out = storage_read_with_config(
            &cfg,
            &serde_json::json!({
                "action": "list",
                "path": "/hardware/esp32"
            }),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(list_out.contains("notes.md"));

        // 3. search by filename + content_query
        let search_out = storage_read_with_config(
            &cfg,
            &serde_json::json!({
                "action": "search",
                "query": "*.md",
                "content_query": "400 MHz"
            }),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(search_out.contains("hardware/esp32/notes.md"));
        assert!(search_out.contains("400 MHz"));

        // 4. read text directly
        let read_out = storage_read_with_config(
            &cfg,
            &serde_json::json!({
                "action": "read",
                "path": "/hardware/esp32/notes.md"
            }),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(read_out.contains("Dual-core RISC-V at 400 MHz"));

        // 5. stage into local session/workspace
        let stage_out = storage_read_with_config(
            &cfg,
            &serde_json::json!({
                "action": "stage",
                "path": "/hardware/esp32/notes.md"
            }),
            Some(stage_dir.path()),
            Some(stage_dir.path()),
        )
        .await
        .unwrap();
        assert!(stage_out.contains("path: "));
        assert!(stage_out.contains("workspace_path: storage/nas/notes.md"));

        // 6. copy + move + delete
        storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "copy",
                "path": "/hardware/esp32/notes.md",
                "dest_path": "/hardware/esp32/notes-backup.md"
            }),
            None,
        )
        .await
        .unwrap();

        storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "move",
                "path": "/hardware/esp32/notes-backup.md",
                "dest_path": "/hardware/esp32/notes-v2.md"
            }),
            None,
        )
        .await
        .unwrap();

        storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "delete",
                "path": "/hardware/esp32/notes-v2.md"
            }),
            None,
        )
        .await
        .unwrap();

        assert!(!nas_dir.path().join("hardware/esp32/notes-v2.md").exists());
    }

    #[tokio::test]
    async fn enforces_read_only_remote_flag() {
        let nas_dir = tempfile::tempdir().unwrap();
        let cfg = test_config_with_local_root(nas_dir.path(), true);
        let res = storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "mkdir",
                "path": "/new_folder"
            }),
            None,
        )
        .await;
        assert!(res.is_err());
        assert!(res.unwrap_err().to_string().contains("read-only"));
    }

    #[test]
    fn parses_webdav_multistatus_propfind_xml() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <d:multistatus xmlns:d="DAV:">
            <d:response>
                <d:href>/remote.php/dav/files/user/datasheets/</d:href>
                <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
            </d:response>
            <d:response>
                <d:href>/remote.php/dav/files/user/datasheets/ESP32-P4%20Datasheet.pdf</d:href>
                <d:propstat><d:prop>
                    <d:resourcetype/>
                    <d:getcontentlength>4194304</d:getcontentlength>
                    <d:getlastmodified>Sat, 01 Nov 2026 12:00:00 GMT</d:getlastmodified>
                </d:prop></d:propstat>
            </d:response>
            <d:response>
                <d:href>/remote.php/dav/files/user/datasheets/schematics/</d:href>
                <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
            </d:response>
        </d:multistatus>"#;

        let entries = parse_webdav_propfind_xml(xml, "datasheets");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "ESP32-P4 Datasheet.pdf");
        assert_eq!(entries[0].rel_path, "datasheets/ESP32-P4 Datasheet.pdf");
        assert!(!entries[0].is_dir);
        assert_eq!(entries[0].size_bytes, Some(4_194_304));
        assert_eq!(entries[1].name, "schematics");
        assert!(entries[1].is_dir);
    }

    #[tokio::test]
    async fn blocks_sensitive_or_outside_workspace_source_path() {
        let nas_dir = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let cfg = test_config_with_local_root(nas_dir.path(), false);

        let outside_file = outside_dir.path().join("outside.txt");
        std::fs::write(&outside_file, "secret outside workspace").unwrap();

        let env_file = workspace_dir.path().join(".env");
        std::fs::write(&env_file, "API_KEY=secret").unwrap();

        let safe_file = workspace_dir.path().join("report.md");
        std::fs::write(&safe_file, "# Safe Report\n").unwrap();

        // 1. Sensitive .env file inside workspace is blocked
        let err_env = storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "upload",
                "mount": "nas",
                "path": "/report.env",
                "local_path": ".env"
            }),
            Some(workspace_dir.path()),
        )
        .await;
        assert!(err_env.is_err());

        // 2. File outside workspace_root is blocked
        let err_outside = storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "upload",
                "mount": "nas",
                "path": "/outside.txt",
                "local_path": outside_file.to_string_lossy()
            }),
            Some(workspace_dir.path()),
        )
        .await;
        assert!(err_outside.is_err());

        // 3. Safe file inside workspace_root succeeds
        let ok_res = storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "upload",
                "mount": "nas",
                "path": "/report.md",
                "local_path": "report.md"
            }),
            Some(workspace_dir.path()),
        )
        .await
        .unwrap();
        assert!(ok_res.contains("Saved 14 (14 B) to `nas:/report.md`"));
    }

    #[tokio::test]
    async fn webdav_driver_full_roundtrip_over_http() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");

                let resp = if first_line.starts_with("PROPFIND ") {
                    let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/dav/docs/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/docs/pinout.txt</d:href>
    <d:propstat><d:prop>
      <d:resourcetype/>
      <d:getcontentlength>25</d:getcontentlength>
      <d:getlastmodified>Sun, 02 Nov 2026 01:00:00 GMT</d:getlastmodified>
    </d:prop></d:propstat>
  </d:response>
</d:multistatus>"#;
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("GET /dav/docs/pinout.txt") {
                    let body = "GPIO0 -> BOOT\nGPIO1 -> TX";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("HEAD /dav/docs/new.txt") {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else if first_line.starts_with("PUT /dav/docs/new.txt") {
                    "HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else if first_line.starts_with("DELETE /dav/docs/new.txt") {
                    "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let mut remotes = BTreeMap::new();
        remotes.insert(
            "nextcloud".to_string(),
            StorageRemoteConfig {
                label: Some("Test WebDAV".to_string()),
                read_only: false,
                driver: StorageDriverConfig::Webdav {
                    url: format!("http://{addr}/dav"),
                    username: Some("user".to_string()),
                    password: Some("testpass".to_string()),
                    password_env: None,
                    password_file: None,
                    bearer_token_env: None,
                },
            },
        );
        let cfg = StorageConnectorConfig {
            default_remote: Some("nextcloud".to_string()),
            remotes,
        };

        // 1. list via WebDAV PROPFIND
        let list_out = storage_read_with_config(
            &cfg,
            &serde_json::json!({
                "action": "list",
                "mount": "nextcloud",
                "path": "/docs"
            }),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(list_out.contains("pinout.txt"));

        // 2. read via WebDAV GET
        let read_out = storage_read_with_config(
            &cfg,
            &serde_json::json!({
                "action": "read",
                "mount": "nextcloud",
                "path": "/docs/pinout.txt"
            }),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(read_out.contains("GPIO0 -> BOOT"));

        // 3. write via WebDAV HEAD + PUT
        let save_out = storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "write",
                "mount": "nextcloud",
                "path": "/docs/new.txt",
                "content": "hello webdav"
            }),
            None,
        )
        .await
        .unwrap();
        assert!(save_out.contains("nextcloud:/docs/new.txt"));

        // 4. delete via WebDAV DELETE
        let del_out = storage_write_with_config(
            &cfg,
            &serde_json::json!({
                "action": "delete",
                "mount": "nextcloud",
                "path": "/docs/new.txt"
            }),
            None,
        )
        .await
        .unwrap();
        assert!(del_out.contains("Deleted"));

        server.abort();
    }
}

/// What this connector teaches the model when it is on.
pub const GUIDE: &str = include_str!("guide.md");
