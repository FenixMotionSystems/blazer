// GET /api/skills — read-only listing of installed skills, wiring up the
// Settings > Skills section (the last of the three settings sections that
// used to show placeholder text; Memoria and MCP already had real endpoints,
// see memory_api.rs and mcp_handlers.rs).
//
// Skills live under `<scope base>/skills/<category>/<name>/SKILL.md`
// (crates/blazer-core/src/tools/skills.rs). The global scope is
// machine-canonical (`blazer_core::blazer_dir()`, honoring `BLAZER_HOME`) —
// this is where the server installs the baked `agent-builder` seed on
// startup (see main.rs). The workspace scope mirrors what memory_api.rs does
// for its own "workspace" scope: derived from `state.config.storage.worktrees_dir`
// via `files::workspace_memory_dir`, since per skills.rs's own doc comment,
// workspace skills live under `<workspace memory scope>/skills`.

use std::path::Path;
use std::sync::Arc;

use axum::{extract::State, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;

use blazer_core::tools::skills::list_skills_in;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub category: String,
    pub scope: String,
    /// Where the skill lives (on-disk `SKILL.md` path, or `"<built-in>"`).
    pub location: String,
}

/// Pure enumeration: list every skill under `base`'s `skills/` tree, tagged
/// with `scope`. Takes plain paths (no `AppState`, no global installs beyond
/// reading `base`), so it's directly unit-testable with a tempdir.
pub(crate) fn skills_for_scope(base: &Path, scope: &str) -> Vec<SkillEntry> {
    list_skills_in(base)
        .into_iter()
        .map(|s| SkillEntry {
            name: s.name,
            description: s.description,
            category: s.category,
            scope: scope.to_string(),
            location: s.location,
        })
        .collect()
}

/// GET /api/skills — installed skills across scopes (global at minimum; plus
/// workspace, when the server's worktrees dir has a workspace memory scope
/// with a `skills/` subtree).
pub async fn index_handler(State(state): State<Arc<crate::AppState>>) -> impl IntoResponse {
    let mut skills = skills_for_scope(&blazer_core::blazer_dir(), "global");

    let base_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let workspace_base = crate::files::workspace_memory_dir(&base_dir);
    skills.extend(skills_for_scope(&workspace_base, "workspace"));

    Json(json!({ "skills": skills }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_core::tools::skills::write_skill_at;
    use tempfile::tempdir;

    #[test]
    fn skills_for_scope_lists_a_skill_with_category_and_scope() {
        let dir = tempdir().unwrap();
        write_skill_at(
            dir.path(),
            "general",
            "render-step",
            "Render a .step to PNG to verify it.",
            "## Steps\n1. freecadcmd ...",
        )
        .unwrap();

        let entries = skills_for_scope(dir.path(), "global");

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "render-step");
        assert_eq!(entries[0].description, "Render a .step to PNG to verify it.");
        assert_eq!(entries[0].category, "general");
        assert_eq!(entries[0].scope, "global");
    }

    #[test]
    fn skills_for_scope_empty_when_no_skills_dir_present() {
        let dir = tempdir().unwrap();
        assert!(skills_for_scope(dir.path(), "global").is_empty());
    }

    #[test]
    fn skills_for_scope_tags_multiple_categories_with_the_given_scope() {
        let dir = tempdir().unwrap();
        write_skill_at(dir.path(), "cad", "a", "Skill A.", "body").unwrap();
        write_skill_at(dir.path(), "ops", "b", "Skill B.", "body").unwrap();

        let mut entries = skills_for_scope(dir.path(), "workspace");
        entries.sort_by(|a, b| a.name.cmp(&b.name));

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].category, "cad");
        assert_eq!(entries[0].scope, "workspace");
        assert_eq!(entries[1].category, "ops");
        assert_eq!(entries[1].scope, "workspace");
    }
}
