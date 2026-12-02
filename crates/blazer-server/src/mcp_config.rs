use blazer_mcp::McpServerConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct McpConfig {
    #[serde(rename = "mcpServers")]
    pub mcp_servers: HashMap<String, McpServerConfig>,
}

impl McpConfig {
    pub fn default_path() -> anyhow::Result<PathBuf> {
        Ok(blazer_core::blazer_dir().join("mcp.json"))
    }

    /// The map key is the server's identity, so it wins over whatever `name`
    /// the JSON carries: a config saying `{"docs": {"name": "code"}}` must
    /// administer `docs`, not silently address another server. An unset type
    /// means stdio, which is what every hand-written config omits.
    pub(crate) fn normalize(&mut self) {
        for (name, cfg) in self.mcp_servers.iter_mut() {
            cfg.name = name.to_string();
            if cfg.server_type.is_empty() {
                cfg.server_type = "stdio".to_string();
            }
        }
    }

    pub fn load_default() -> anyhow::Result<Option<Self>> {
        let path = Self::default_path()?;
        if path.exists() {
            let content = std::fs::read_to_string(&path)?;
            let mut config: McpConfig = serde_json::from_str(&content)?;
            config.normalize();
            Ok(Some(config))
        } else {
            Ok(None)
        }
    }

    pub fn load_or_default() -> anyhow::Result<Self> {
        Ok(Self::load_default()?.unwrap_or(Self {
            mcp_servers: HashMap::new(),
        }))
    }

    pub fn save_default(&mut self) -> anyhow::Result<PathBuf> {
        self.normalize();
        let path = Self::default_path()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, content)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> McpConfig {
        let mut config: McpConfig = serde_json::from_str(json).expect("valid config");
        config.normalize();
        config
    }

    /// Everything that edits, removes or connects to a server looks it up by
    /// the map key. A `name` field that disagrees would have the UI showing
    /// one server while the runtime talked to another.
    #[test]
    fn the_map_key_is_the_name_whatever_the_body_says() {
        let config = parse(
            r#"{"mcpServers": {
                "docs": {"name": "something-else", "type": "stdio", "command": "docs-server"}
            }}"#,
        );
        assert_eq!(config.mcp_servers["docs"].name, "docs");
    }

    #[test]
    fn a_missing_name_is_filled_from_the_key() {
        let config =
            parse(r#"{"mcpServers": {"kicad": {"type": "stdio", "command": "kicad-mcp"}}}"#);
        assert_eq!(config.mcp_servers["kicad"].name, "kicad");
    }

    /// Hand-written configs leave the type out; stdio is what they mean.
    #[test]
    fn an_absent_type_means_stdio() {
        let config = parse(r#"{"mcpServers": {"local": {"command": "run-me"}}}"#);
        assert_eq!(config.mcp_servers["local"].server_type, "stdio");
    }

    #[test]
    fn a_declared_type_is_left_alone() {
        let config =
            parse(r#"{"mcpServers": {"remote": {"type": "http", "url": "https://mcp.test"}}}"#);
        assert_eq!(config.mcp_servers["remote"].server_type, "http");
    }

    /// The shape every MCP server's README tells you to paste: named by key,
    /// `type` rather than `server_type`, nothing else. It used to fail to
    /// parse, so pasting a working config from anywhere else produced a
    /// load error and no servers.
    #[test]
    fn the_config_shape_the_rest_of_the_ecosystem_writes_loads() {
        let config = parse(
            r#"{"mcpServers": {
                "filesystem": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
                },
                "remote-docs": {"type": "sse", "url": "https://docs.test/sse"}
            }}"#,
        );

        let fs = &config.mcp_servers["filesystem"];
        assert_eq!(fs.name, "filesystem");
        assert_eq!(fs.server_type, "stdio");
        assert_eq!(fs.command.as_deref(), Some("npx"));
        assert_eq!(fs.args.len(), 3);

        let remote = &config.mcp_servers["remote-docs"];
        assert_eq!(remote.name, "remote-docs");
        assert_eq!(remote.server_type, "sse");
        assert_eq!(remote.url.as_deref(), Some("https://docs.test/sse"));
    }

    /// And what Blazer itself has been writing still loads, so an existing
    /// `~/.blazer/mcp.json` is not invalidated by accepting the other shape.
    #[test]
    fn the_shape_blazer_writes_still_loads() {
        let config = parse(
            r#"{"mcpServers": {"kicad": {
                "name": "kicad", "server_type": "stdio",
                "command": "kicad-mcp", "args": [], "env": {}, "url": null
            }}}"#,
        );
        assert_eq!(config.mcp_servers["kicad"].server_type, "stdio");
        assert_eq!(
            config.mcp_servers["kicad"].command.as_deref(),
            Some("kicad-mcp")
        );
    }

    /// Normalising is idempotent — it runs on load AND on save, so a config
    /// that round-trips through both must not drift.
    #[test]
    fn normalising_twice_changes_nothing() {
        let mut once = parse(r#"{"mcpServers": {"docs": {"command": "docs-server"}}}"#);
        let first = serde_json::to_string(&once).unwrap();
        once.normalize();
        assert_eq!(serde_json::to_string(&once).unwrap(), first);
    }

    /// The MCP servers this host keeps are Blazer's own file, so they follow
    /// `blazer_dir()` and in a build under test they are the barrier's, never
    /// the person's `~/.blazer/mcp.json`.
    ///
    /// One reading, checked against the system temp directory and the person's
    /// home — not against a second reading of `blazer_dir()`. `BLAZER_HOME` is
    /// a process-global and this crate has no lock to keep it still while a
    /// test pins it; two readings compared with each other is how the client's
    /// guard came to contradict itself on 02-12 (`informe-vibe-lote-50.md`,
    /// §1). A path that is the barrier's by these two answers is the barrier's
    /// by any reading.
    #[test]
    fn a_test_build_keeps_the_mcp_servers_out_of_the_real_blazer_dir() {
        assert!(
            blazer_common::machine_guard::active(),
            "this crate's tests are a test build"
        );
        let path = McpConfig::default_path().expect("a path");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("mcp.json"),
            "the MCP servers are one file of that name: {path:?}"
        );
        // The barrier's own place is under the system temp directory, so
        // `~/.blazer` is never where this answers.
        assert!(
            path.starts_with(std::env::temp_dir()),
            "{path:?} is not the barrier's place"
        );
        if let Some(real) = dirs::home_dir().map(|home| home.join(".blazer")) {
            assert!(
                !path.starts_with(&real),
                "{path:?} is the person's own mcp.json"
            );
        }
    }
}
