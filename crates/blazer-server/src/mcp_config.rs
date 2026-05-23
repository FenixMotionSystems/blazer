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
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .ok_or_else(|| anyhow::anyhow!("No se pudo resolver HOME para ~/.blazer/mcp.json"))?;

        let mut path = home;
        path.push(".blazer");
        path.push("mcp.json");
        Ok(path)
    }

    fn normalize(&mut self) {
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
