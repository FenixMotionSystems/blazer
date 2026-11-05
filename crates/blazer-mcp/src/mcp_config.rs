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
            anyhow::anyhow!("Failed to read MCP config at {}: {}", path.display(), e)
        })?;
        Self::parse(&content, &path)
    }

    /// Reads the shape every MCP README tells you to paste: named by the map
    /// key, usually with no type. Left as they came, the name stayed empty and
    /// an empty type was refused as an unknown transport.
    fn parse(content: &str, path: &Path) -> anyhow::Result<Self> {
        let mut config: Self = serde_json::from_str(content).map_err(|e| {
            anyhow::anyhow!("Failed to parse MCP config at {}: {}", path.display(), e)
        })?;
        for (name, server) in config.mcp_servers.iter_mut() {
            server.name = name.clone();
            if server.server_type.is_empty() {
                server.server_type = "stdio".to_string();
            }
        }
        Ok(config)
    }

    /// Resolve the default config path.
    pub fn default_path() -> std::path::PathBuf {
        dirs::home_dir()
            .unwrap_or_default()
            .join(".blazer")
            .join("mcp.json")
    }

    /// Files that contribute MCP servers, weakest first.
    ///
    /// `.mcp.json` at the repo root is the cross-tool standard (Claude Code,
    /// Codex, Kimi), so a repo that already carries one works here with no extra
    /// setup. `.blazer/mcp.json` sits with the rest of a project's Blazer config
    /// and wins over it, for servers that are ours alone.
    pub fn cascade_paths(project_root: Option<&Path>) -> Vec<std::path::PathBuf> {
        let mut paths = vec![Self::default_path()];
        if let Some(root) = project_root {
            paths.push(root.join(".mcp.json"));
            paths.push(root.join(".blazer").join("mcp.json"));
        }
        paths
    }

    /// Load and merge the cascade for `project_root`.
    ///
    /// Merging is **per server name**, not whole-file replacement, so a repo can
    /// override or add one server without restating the global set. Missing files
    /// are skipped; a malformed one is skipped with a warning rather than taking
    /// every other server down with it.
    pub fn load_cascade(project_root: Option<&Path>) -> Self {
        let mut mcp_servers: HashMap<String, McpServerConfig> = HashMap::new();
        for path in Self::cascade_paths(project_root) {
            if !path.exists() {
                continue;
            }
            match Self::load_from(&path) {
                Ok(config) => mcp_servers.extend(config.mcp_servers),
                Err(e) => tracing::warn!("ignoring MCP config: {e}"),
            }
        }
        Self { mcp_servers }
    }

    /// Load from an explicit path (useful for testing).
    pub fn load_from(path: &Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path).map_err(|e| {
            anyhow::anyhow!("Failed to read MCP config at {}: {}", path.display(), e)
        })?;
        Self::parse(&content, path)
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

    fn write_servers(path: &std::path::Path, names: &[&str]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let entries: Vec<String> = names
            .iter()
            .map(|n| {
                format!(
                    r#""{n}":{{"name":"{n}","server_type":"stdio","command":"{n}","args":[],"env":{{}},"url":null}}"#
                )
            })
            .collect();
        std::fs::write(
            path,
            format!(r#"{{"mcpServers":{{{}}}}}"#, entries.join(",")),
        )
        .unwrap();
    }

    #[test]
    fn repo_configs_add_to_the_global_set_and_win_on_collision() {
        let root = std::env::temp_dir().join("blazer_mcp_cascade_test");
        let _ = std::fs::remove_dir_all(&root);

        // The cross-tool `.mcp.json` contributes, and `.blazer/mcp.json` overrides
        // the same name — without either wiping servers the other declared.
        write_servers(&root.join(".mcp.json"), &["shared", "from_repo"]);
        write_servers(&root.join(".blazer").join("mcp.json"), &["shared"]);

        let paths = McpConfig::cascade_paths(Some(&root));
        assert_eq!(paths.len(), 3, "global + .mcp.json + .blazer/mcp.json");
        assert!(paths[0].ends_with("mcp.json"));

        let merged = McpConfig::load_cascade(Some(&root));
        assert!(merged.mcp_servers.contains_key("from_repo"));
        assert_eq!(
            merged
                .mcp_servers
                .get("shared")
                .map(|s| s.command.as_deref()),
            Some(Some("shared")),
            ".blazer/mcp.json must win the collision"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_malformed_file_does_not_take_down_the_rest() {
        let root = std::env::temp_dir().join("blazer_mcp_cascade_bad_test");
        let _ = std::fs::remove_dir_all(&root);

        write_servers(&root.join(".mcp.json"), &["good"]);
        std::fs::create_dir_all(root.join(".blazer")).unwrap();
        std::fs::write(root.join(".blazer").join("mcp.json"), "not json").unwrap();

        let merged = McpConfig::load_cascade(Some(&root));
        assert!(merged.mcp_servers.contains_key("good"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_config_pasted_from_a_readme_loads_as_stdio_named_by_its_key() {
        let config = McpConfig::parse(
            r#"{"mcpServers":{"kicad":{"command":"kicad-mcp","toolTimeoutSecs":1800}}}"#,
            Path::new("mcp.json"),
        )
        .unwrap();
        let server = &config.mcp_servers["kicad"];
        assert_eq!(server.name, "kicad");
        assert_eq!(server.server_type, "stdio");
        assert_eq!(server.tool_timeout_secs, Some(1800));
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
