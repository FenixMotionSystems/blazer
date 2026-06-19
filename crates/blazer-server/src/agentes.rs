use std::path::Path;
use blazer_core::{AgentDefinition, parse_agent_md};
use tracing::{info, warn};

pub fn load_project_agent(workspace_root: &Path) -> Option<AgentDefinition> {
    let agent_md_path = workspace_root.join(".blazer").join("agent.md");
    if !agent_md_path.is_file() {
        return None;
    }

    match std::fs::read_to_string(&agent_md_path) {
        Ok(content) => {
            match parse_agent_md(&content) {
                Ok(def) => {
                    info!("Loaded project agent definitions from {}", agent_md_path.display());
                    Some(def)
                }
                Err(e) => {
                    warn!("Failed to parse project agent at {}: {}", agent_md_path.display(), e);
                    None
                }
            }
        }
        Err(e) => {
            warn!("Failed to read project agent file at {}: {}", agent_md_path.display(), e);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use blazer_core::{to_agent_md, PermissionMode, GenerationConfig};

    #[test]
    fn load_project_agent_reads_agent_md() {
        let dir = tempdir().unwrap();
        let blazer_dir = dir.path().join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();

        let def = AgentDefinition {
            name: "test-agent".to_string(),
            description: "A test agent".to_string(),
            system_prompt: "Test prompt".to_string(),
            permission_mode: PermissionMode::AcceptEdits,
            max_iterations: Some(10),
            generation: GenerationConfig::default(),
            recommended_model: Some("test-model".to_string()),
            tools_blocked: vec!["web_fetch".to_string()],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        };

        let md_content = to_agent_md(&def);
        std::fs::write(blazer_dir.join("agent.md"), md_content).unwrap();

        let loaded = load_project_agent(dir.path()).unwrap();
        assert_eq!(loaded.name, "test-agent");
        assert_eq!(loaded.description, "A test agent");
        assert_eq!(loaded.system_prompt, "Test prompt");
        assert_eq!(loaded.permission_mode, PermissionMode::AcceptEdits);
        assert_eq!(loaded.max_iterations, Some(10));
        assert_eq!(loaded.recommended_model.as_deref(), Some("test-model"));
        assert_eq!(loaded.tools_blocked, vec!["web_fetch".to_string()]);
    }

    #[test]
    fn load_project_agent_absent_is_none() {
        let dir = tempdir().unwrap();
        let loaded = load_project_agent(dir.path());
        assert!(loaded.is_none());
    }
}
