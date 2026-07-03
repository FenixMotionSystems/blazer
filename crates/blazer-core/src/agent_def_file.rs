use crate::agent_profile::{AgentDefinition, GenerationConfig, PermissionMode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AgentFrontmatter {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub recommended_model: Option<String>,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub conversation_starters: Vec<String>,
    #[serde(default)]
    pub knowledge: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub max_iterations: Option<usize>,
    #[serde(default)]
    pub generation: Option<GenerationConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ToolsConfig {
    #[serde(default)]
    pub blocked: Vec<String>,
}

pub fn parse_agent_md(text: &str) -> anyhow::Result<AgentDefinition> {
    let normalized = text.replace("\r\n", "\n");
    if !normalized.starts_with("---\n") {
        anyhow::bail!("Missing frontmatter start marker '---'");
    }
    let rest = &normalized[4..];
    let end_idx = rest
        .find("\n---\n")
        .or_else(|| {
            if rest.contains("\n---") {
                rest.find("\n---")
            } else {
                None
            }
        })
        .ok_or_else(|| anyhow::anyhow!("Missing frontmatter end marker '---'"))?;
    let frontmatter_str = &rest[..end_idx];

    // Calculate the start of the body. If it matched "\n---\n", body starts end_idx + 5.
    // If it matched "\n---", check if there's a newline after it.
    let marker_len = if rest[end_idx..].starts_with("\n---\n") {
        5
    } else {
        4
    };
    let body = &rest[end_idx + marker_len..];

    let fm: AgentFrontmatter = serde_yaml::from_str(frontmatter_str)
        .map_err(|e| anyhow::anyhow!("Failed to parse YAML frontmatter: {}", e))?;

    Ok(AgentDefinition {
        name: fm.name,
        description: fm.description,
        system_prompt: body.trim().to_string(),
        permission_mode: fm.permission_mode.unwrap_or(PermissionMode::Default),
        max_iterations: fm.max_iterations,
        generation: fm.generation.unwrap_or_default(),
        recommended_model: fm.recommended_model,
        tools_blocked: fm.tools.blocked,
        conversation_starters: fm.conversation_starters,
        knowledge: fm.knowledge,
        mcp: fm.mcp,
    })
}

pub fn to_agent_md(def: &AgentDefinition) -> String {
    let fm = AgentFrontmatter {
        name: def.name.clone(),
        description: def.description.clone(),
        recommended_model: def.recommended_model.clone(),
        tools: ToolsConfig {
            blocked: def.tools_blocked.clone(),
        },
        conversation_starters: def.conversation_starters.clone(),
        knowledge: def.knowledge.clone(),
        mcp: def.mcp.clone(),
        permission_mode: Some(def.permission_mode.clone()),
        max_iterations: def.max_iterations,
        generation: Some(def.generation.clone()),
    };

    let mut frontmatter_str = serde_yaml::to_string(&fm).unwrap_or_default();
    if !frontmatter_str.ends_with('\n') {
        frontmatter_str.push('\n');
    }
    format!(
        "---\n{}---\n\n{}\n",
        frontmatter_str,
        def.system_prompt.trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_roundtrip() {
        let md = r#"---
name: coder-specialist
description: A specialist coding agent
recommended_model: deepseek-coder
tools:
  blocked:
    - web_fetch
conversation_starters:
  - How do I write a fast parser?
knowledge:
  - pattern1
mcp:
  - server1
permission_mode: plan
max_iterations: 30
generation:
  temperature: 0.7
  enable_thinking: true
---

You are a coding specialist. Always write clean and documented Rust code.
"#;
        let def = parse_agent_md(md).unwrap();
        assert_eq!(def.name, "coder-specialist");
        assert_eq!(def.description, "A specialist coding agent");
        assert_eq!(def.recommended_model.as_deref(), Some("deepseek-coder"));
        assert_eq!(def.tools_blocked, vec!["web_fetch".to_string()]);
        assert_eq!(
            def.conversation_starters,
            vec!["How do I write a fast parser?".to_string()]
        );
        assert_eq!(def.permission_mode, PermissionMode::Plan);
        assert_eq!(def.max_iterations, Some(30));
        assert_eq!(def.generation.temperature, Some(0.7));
        assert_eq!(def.generation.enable_thinking, Some(true));
        assert_eq!(
            def.system_prompt,
            "You are a coding specialist. Always write clean and documented Rust code."
        );

        let serialized = to_agent_md(&def);
        let round_tripped = parse_agent_md(&serialized).unwrap();
        assert_eq!(round_tripped.name, def.name);
        assert_eq!(round_tripped.description, def.description);
        assert_eq!(round_tripped.recommended_model, def.recommended_model);
        assert_eq!(round_tripped.tools_blocked, def.tools_blocked);
        assert_eq!(
            round_tripped.conversation_starters,
            def.conversation_starters
        );
        assert_eq!(round_tripped.system_prompt, def.system_prompt);
    }
}
