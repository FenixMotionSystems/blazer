// McpConfig: loads ~/.blazer/mcp.json

use crate::McpServerConfig;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct McpConfig {
    // On-disk key is the standard MCP `mcpServers` (camelCase) — the same key
    // blazer-server's McpConfig::save_default writes. Without this rename the
    // TUI's init_mcp loaded zero servers from every real config (silent bug).
    #[serde(rename = "mcpServers", default)]
    pub mcp_servers: HashMap<String, McpServerConfig>,
}

impl McpConfig {
    /// Load the MCP config from the default path (~/.blazer/mcp.json).
    pub fn load_default() -> anyhow::Result<Self> {
        let path = Self::default_path();
        let content = std::fs::read_to_string(&path).map_err(|e| {
            anyhow::anyhow!(
                "Failed to read MCP config at {}: {}",
                path.display(),
                e
            )
        })?;
        let config = serde_json::from_str(&content).map_err(|e| {
            anyhow::anyhow!("Failed to parse MCP config at {}: {}", path.display(), e)
        })?;
        Ok(config)
    }

    /// Resolve the default config path.
    pub fn default_path() -> std::path::PathBuf {
        dirs::home_dir()
            .unwrap_or_default()
            .join(".blazer")
            .join("mcp.json")
    }

    /// Load from an explicit path (useful for testing).
    pub fn load_from(path: &Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path).map_err(|e| {
            anyhow::anyhow!(
                "Failed to read MCP config at {}: {}",
                path.display(),
                e
            )
        })?;
        let config = serde_json::from_str(&content).map_err(|e| {
            anyhow::anyhow!("Failed to parse MCP config at {}: {}", path.display(), e)
        })?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_load_from_valid_json() {
        let dir = std::env::temp_dir().join("cc_mcp_config_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("mcp.json");

        // Canonical on-disk shape: `mcpServers` wrapper (camelCase) with
        // snake_case inner fields, exactly what blazer-server save_default writes.
        let content = r#"{"mcpServers":{"myserver":{"name":"myserver","server_type":"stdio","command":"echo","args":[],"env":{},"url":null}}}"#;
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        drop(f);

        let config = McpConfig::load_from(&path).unwrap();
        assert_eq!(config.mcp_servers.len(), 1);
        assert!(config.mcp_servers.contains_key("myserver"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_from_invalid_json() {
        let dir = std::env::temp_dir().join("cc_mcp_config_test2");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("mcp.json");

        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(b"not json").unwrap();
        drop(f);

        let result = McpConfig::load_from(&path);
        assert!(result.is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
