use std::time::Duration;

use serde::Deserialize;

use crate::lang::pick;
use crate::tx;

/// A sync folder (slug) on the server.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SyncFolder {
    pub slug: String,
    pub sessions: u64,
}

/// Metadata for a single session inside a sync folder.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SyncSessionInfo {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default, rename = "sizeBytes")]
    pub size_bytes: u64,
}

/// Parse the JSON body returned by `GET /api/sync` into a list of folders.
pub fn parse_folders(body: &str) -> Result<Vec<SyncFolder>, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("invalid JSON: {e}"))?;
    let slugs = value
        .get("slugs")
        .and_then(|s| s.as_array())
        .ok_or_else(|| "missing 'slugs' array".to_string())?;
    let mut folders = Vec::new();
    for entry in slugs {
        let slug = entry
            .get("slug")
            .and_then(|s| s.as_str())
            .ok_or_else(|| "slug entry missing 'slug' field".to_string())?
            .to_string();
        let sessions = entry.get("sessions").and_then(|s| s.as_u64()).unwrap_or(0);
        folders.push(SyncFolder { slug, sessions });
    }
    Ok(folders)
}

/// Parse the JSON body returned by `GET /api/sync/:slug/sessions` into session info.
pub fn parse_sessions(body: &str) -> Result<Vec<SyncSessionInfo>, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("invalid JSON: {e}"))?;
    let arr = value
        .get("sessions")
        .and_then(|s| s.as_array())
        .ok_or_else(|| "missing 'sessions' array".to_string())?;
    let mut sessions = Vec::new();
    for entry in arr {
        let id = entry
            .get("id")
            .and_then(|s| s.as_str())
            .ok_or_else(|| "session entry missing 'id' field".to_string())?
            .to_string();
        let title = entry
            .get("title")
            .and_then(|s| s.as_str())
            .map(str::to_string);
        let updated_at = entry
            .get("updatedAt")
            .and_then(|s| s.as_str())
            .map(str::to_string);
        let size_bytes = entry.get("sizeBytes").and_then(|s| s.as_u64()).unwrap_or(0);
        sessions.push(SyncSessionInfo {
            id,
            title,
            updated_at,
            size_bytes,
        });
    }
    Ok(sessions)
}

fn build_client(token: &str) -> Result<reqwest::Client, String> {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Ok(value) = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}")) {
        headers.insert(reqwest::header::AUTHORIZATION, value);
    }
    headers.extend(crate::access::header_map());
    reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))
}

/// List all sync folders (slugs) on the server.
pub async fn list_folders(base_url: &str, token: &str) -> Result<Vec<SyncFolder>, String> {
    let base = crate::auth::normalize_http_base_url(base_url);
    let url = format!("{}/api/sync", base);
    let client = build_client(token)?;
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(20))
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
            .unwrap_or(pick("unknown error", "error desconocido"));
        return Err(err.to_string());
    }
    let raw = serde_json::to_string(&body).map_err(|e| e.to_string())?;
    parse_folders(&raw)
}

/// List sessions stored under a sync folder (slug) on the server.
pub async fn list_sessions(
    base_url: &str,
    token: &str,
    folder: &str,
) -> Result<Vec<SyncSessionInfo>, String> {
    let base = crate::auth::normalize_http_base_url(base_url);
    let url = format!("{}/api/sync/{}/sessions", base, folder);
    let client = build_client(token)?;
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(20))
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
            .unwrap_or(pick("unknown error", "error desconocido"));
        return Err(err.to_string());
    }
    let raw = serde_json::to_string(&body).map_err(|e| e.to_string())?;
    parse_sessions(&raw)
}

/// Upload a `.tar.zst` bundle to a sync folder. Returns per-session outcomes.
pub async fn push(
    base_url: &str,
    token: &str,
    folder: &str,
    bundle: Vec<u8>,
) -> Result<Vec<serde_json::Value>, String> {
    let base = crate::auth::normalize_http_base_url(base_url);
    let url = format!("{}/api/sync/{}/push", base, folder);
    let client = build_client(token)?;
    let resp = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/zstd")
        .timeout(Duration::from_secs(120))
        .body(bundle)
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
            .unwrap_or(pick("unknown error", "error desconocido"));
        return Err(err.to_string());
    }
    Ok(body
        .get("pushed")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default())
}

/// Download a `.tar.zst` bundle of sessions from a sync folder.
pub async fn pull(
    base_url: &str,
    token: &str,
    folder: &str,
    ids: Option<&[String]>,
) -> Result<Vec<u8>, String> {
    let base = crate::auth::normalize_http_base_url(base_url);
    let mut url = format!("{}/api/sync/{}/pull", base, folder);
    if let Some(ids) = ids.filter(|v| !v.is_empty()) {
        url.push_str("?ids=");
        url.push_str(&ids.join(","));
    }
    let client = build_client(token)?;
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|e| tx!("could not connect to {url}: {e}", "no se pudo conectar a {url}: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let err = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(err);
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| tx!("error reading the bundle: {e}", "error leyendo el bundle: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_folders_parses_server_json() {
        let json =
            r#"{"slugs":[{"slug":"my-project","sessions":3},{"slug":"alpha","sessions":0}]}"#;
        let folders = parse_folders(json).unwrap();
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0].slug, "my-project");
        assert_eq!(folders[0].sessions, 3);
        assert_eq!(folders[1].slug, "alpha");
        assert_eq!(folders[1].sessions, 0);
    }

    #[test]
    fn parse_folders_handles_empty() {
        let json = r#"{"slugs":[]}"#;
        let folders = parse_folders(json).unwrap();
        assert!(folders.is_empty());
    }

    #[test]
    fn parse_folders_rejects_bad_json() {
        assert!(parse_folders("not json").is_err());
        assert!(parse_folders(r#"{"wrong":"key"}"#).is_err());
    }

    #[test]
    fn parse_sessions_parses_server_json() {
        let json = r#"{"slug":"x","sessions":[{"id":"abc","title":"Hello","updatedAt":"2025-01-01","sizeBytes":1024},{"id":"def","title":null,"updatedAt":null,"sizeBytes":0}]}"#;
        let sessions = parse_sessions(json).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].id, "abc");
        assert_eq!(sessions[0].title.as_deref(), Some("Hello"));
        assert_eq!(sessions[0].size_bytes, 1024);
        assert_eq!(sessions[1].id, "def");
        assert!(sessions[1].title.is_none());
    }

    #[test]
    fn parse_sessions_rejects_bad_json() {
        assert!(parse_sessions("not json").is_err());
    }
}
