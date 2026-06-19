use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::{
    extract::{Path as AxumPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use blazer_core::{parse_agent_md, to_agent_md, AgentDefinition};
use serde_json::json;
use tracing::{info, warn};

use crate::sync::is_safe_slug;

/// Root directory for projects: `<worktrees_dir>/projects`.
fn projects_root(state: &crate::AppState) -> PathBuf {
    PathBuf::from(&state.config.storage.worktrees_dir).join("projects")
}

/// Directory for a single project. Caller MUST have validated `slug`.
pub fn project_dir(state: &crate::AppState, slug: &str) -> PathBuf {
    projects_root(state).join(slug)
}

/// Load the project agent definition from `<project>/.blazer/agent.md`.
pub fn load_project_agent(workspace_root: &Path) -> Option<AgentDefinition> {
    let agent_md_path = workspace_root.join(".blazer").join("agent.md");
    if !agent_md_path.is_file() {
        return None;
    }

    match std::fs::read_to_string(&agent_md_path) {
        Ok(content) => match parse_agent_md(&content) {
            Ok(def) => {
                info!(
                    "Loaded project agent definitions from {}",
                    agent_md_path.display()
                );
                Some(def)
            }
            Err(e) => {
                warn!(
                    "Failed to parse project agent at {}: {}",
                    agent_md_path.display(),
                    e
                );
                None
            }
        },
        Err(e) => {
            warn!(
                "Failed to read project agent file at {}: {}",
                agent_md_path.display(),
                e
            );
            None
        }
    }
}

/// Save (or overwrite) the agent definition into `<project>/.blazer/agent.md`.
fn save_project_agent(workspace_root: &Path, def: &AgentDefinition) -> anyhow::Result<()> {
    let blazer_dir = workspace_root.join(".blazer");
    std::fs::create_dir_all(&blazer_dir)?;
    let md_content = to_agent_md(def);
    std::fs::write(blazer_dir.join("agent.md"), md_content)?;
    info!(
        "Saved project agent '{}' to {}",
        def.name,
        blazer_dir.join("agent.md").display()
    );
    Ok(())
}

/// Delete the agent definition file from a project.
fn delete_project_agent(workspace_root: &Path) -> anyhow::Result<bool> {
    let agent_md_path = workspace_root.join(".blazer").join("agent.md");
    if agent_md_path.is_file() {
        std::fs::remove_file(&agent_md_path)?;
        info!("Deleted project agent at {}", agent_md_path.display());
        Ok(true)
    } else {
        Ok(false)
    }
}

// ---------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------

/// `GET /api/projects/:slug/agent` — return the agent definition as JSON.
pub async fn get_agent_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<AgentDefinition>, Response> {
    if !is_safe_slug(&slug) {
        return Err((StatusCode::BAD_REQUEST, Json(json!({"error": "invalid slug"}))).into_response());
    }
    let dir = project_dir(&state, &slug);
    match load_project_agent(&dir) {
        Some(def) => Ok(Json(def)),
        None => Err((StatusCode::NOT_FOUND, Json(json!({"error": "no agent found"}))).into_response()),
    }
}

/// `PUT /api/projects/:slug/agent` — create or update the agent definition.
pub async fn put_agent_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
    Json(def): Json<AgentDefinition>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&slug) {
        return Err((StatusCode::BAD_REQUEST, Json(json!({"error": "invalid slug"}))).into_response());
    }
    let dir = project_dir(&state, &slug);
    match save_project_agent(&dir, &def) {
        Ok(()) => Ok(Json(json!({"ok": true, "name": def.name}))),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response()),
    }
}

/// `DELETE /api/projects/:slug/agent` — remove the agent definition.
pub async fn delete_agent_handler(
    State(state): State<Arc<crate::AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> Result<Json<serde_json::Value>, Response> {
    if !is_safe_slug(&slug) {
        return Err((StatusCode::BAD_REQUEST, Json(json!({"error": "invalid slug"}))).into_response());
    }
    let dir = project_dir(&state, &slug);
    match delete_project_agent(&dir) {
        Ok(deleted) => Ok(Json(json!({"ok": true, "deleted": deleted}))),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_core::{to_agent_md, GenerationConfig, PermissionMode};
    use tempfile::tempdir;

    fn sample_def() -> AgentDefinition {
        AgentDefinition {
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
        }
    }

    #[test]
    fn load_project_agent_reads_agent_md() {
        let dir = tempdir().unwrap();
        let blazer_dir = dir.path().join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();

        let def = sample_def();
        let md_content = to_agent_md(&def);
        std::fs::write(blazer_dir.join("agent.md"), md_content).unwrap();

        let loaded = load_project_agent(dir.path()).unwrap();
        assert_eq!(loaded.name, "test-agent");
        assert_eq!(loaded.description, "A test agent");
        assert_eq!(loaded.system_prompt, "Test prompt");
        assert_eq!(loaded.permission_mode, PermissionMode::AcceptEdits);
        assert_eq!(loaded.max_iterations, Some(10));
        assert_eq!(
            loaded.recommended_model.as_deref(),
            Some("test-model")
        );
        assert_eq!(loaded.tools_blocked, vec!["web_fetch".to_string()]);
    }

    #[test]
    fn load_project_agent_absent_is_none() {
        let dir = tempdir().unwrap();
        let loaded = load_project_agent(dir.path());
        assert!(loaded.is_none());
    }

    #[test]
    fn save_then_load_agent_roundtrip() {
        let dir = tempdir().unwrap();
        let def = sample_def();

        save_project_agent(dir.path(), &def).unwrap();

        let loaded = load_project_agent(dir.path()).unwrap();
        assert_eq!(loaded.name, def.name);
        assert_eq!(loaded.description, def.description);
        assert_eq!(loaded.system_prompt, def.system_prompt);
        assert_eq!(loaded.permission_mode, def.permission_mode);
        assert_eq!(loaded.max_iterations, def.max_iterations);
        assert_eq!(loaded.recommended_model, def.recommended_model);
        assert_eq!(loaded.tools_blocked, def.tools_blocked);
        assert_eq!(loaded.conversation_starters, def.conversation_starters);
        assert_eq!(loaded.knowledge, def.knowledge);
    }

    #[test]
    fn save_then_delete_agent() {
        let dir = tempdir().unwrap();
        let def = sample_def();

        save_project_agent(dir.path(), &def).unwrap();
        assert!(load_project_agent(dir.path()).is_some());

        let deleted = delete_project_agent(dir.path()).unwrap();
        assert!(deleted);
        assert!(load_project_agent(dir.path()).is_none());
    }

    #[test]
    fn delete_nonexistent_returns_false() {
        let dir = tempdir().unwrap();
        let deleted = delete_project_agent(dir.path()).unwrap();
        assert!(!deleted);
    }

    #[test]
    fn save_overwrites_existing_agent() {
        let dir = tempdir().unwrap();
        let mut def = sample_def();
        save_project_agent(dir.path(), &def).unwrap();

        def.name = "updated-agent".to_string();
        def.system_prompt = "Updated prompt".to_string();
        save_project_agent(dir.path(), &def).unwrap();

        let loaded = load_project_agent(dir.path()).unwrap();
        assert_eq!(loaded.name, "updated-agent");
        assert_eq!(loaded.system_prompt, "Updated prompt");
    }
}
