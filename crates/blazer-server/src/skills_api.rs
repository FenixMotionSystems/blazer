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

// ---------------------------------------------------------------------------
// The skills master switch (`[agent] skills_enabled`)
// ---------------------------------------------------------------------------
//
// OFF is not a filter. `AgentBuilder` only calls `build_skills_prompt` when
// the flag is on (crates/blazer-core/src/agent/builder.rs), so with it off the
// skills index never enters the system prompt and the agent does not know
// skills exist at all. That is the intended semantics — the UI copy says so.
//
// The value lives in a writable JSON store rather than in server.toml: the
// server never writes its own TOML, and the established way to make a
// TOML-declared setting editable from a surface is the overlay pattern
// `research::load_settings_store` uses (server.toml supplies the default, the
// store wins when present, an `Arc<RwLock<_>>` on AppState is what the agent
// build actually reads). Mirroring it keeps one mechanism instead of two.

/// Persisted runtime override for `[agent] skills_enabled`. `None` means "no
/// override" — server.toml (or its `true` default) still decides.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SkillsSettingsStoreFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills_enabled: Option<bool>,
}

pub fn load_settings_store() -> SkillsSettingsStoreFile {
    let Some(path) = blazer_common::llm::writable_skills_settings_path() else {
        return SkillsSettingsStoreFile::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return SkillsSettingsStoreFile::default();
    };
    // A corrupt store must not strip the agent of its skills: fall back to
    // "no override", which resolves to whatever server.toml says.
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_settings_store(store: &SkillsSettingsStoreFile) -> std::io::Result<()> {
    let Some(path) = blazer_common::llm::writable_skills_settings_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(store).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

/// Startup resolution: the stored override wins, otherwise the TOML default.
/// Pure, so the precedence is testable without touching the filesystem.
pub fn resolve_skills_enabled(store: &SkillsSettingsStoreFile, from_config: bool) -> bool {
    store.skills_enabled.unwrap_or(from_config)
}

/// GET /api/skills/settings — the live switch, as the agent build reads it.
pub async fn settings_get_handler(State(state): State<Arc<crate::AppState>>) -> impl IntoResponse {
    let skills_enabled = *state.skills_enabled.read().await;
    Json(json!({ "skillsEnabled": skills_enabled }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsSettingsUpdateRequest {
    pub skills_enabled: bool,
}

/// POST /api/skills/settings — set the switch. Writes the store first so a
/// crash between the two leaves the persisted value matching what the next
/// start will read, then flips the live value the next turn's agent build
/// consults.
pub async fn settings_update_handler(
    State(state): State<Arc<crate::AppState>>,
    Json(request): Json<SkillsSettingsUpdateRequest>,
) -> impl IntoResponse {
    let store = SkillsSettingsStoreFile {
        skills_enabled: Some(request.skills_enabled),
    };
    if let Err(error) = save_settings_store(&store) {
        tracing::warn!(error = %error, "skills settings store write failed");
        return Json(json!({
            "skillsEnabled": *state.skills_enabled.read().await,
            "error": error.to_string(),
        }));
    }
    *state.skills_enabled.write().await = request.skills_enabled;
    Json(json!({ "skillsEnabled": request.skills_enabled }))
}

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
        assert_eq!(
            entries[0].description,
            "Render a .step to PNG to verify it."
        );
        assert_eq!(entries[0].category, "general");
        assert_eq!(entries[0].scope, "global");
    }

    #[test]
    fn the_stored_override_wins_over_the_toml_default() {
        let off = SkillsSettingsStoreFile {
            skills_enabled: Some(false),
        };
        assert!(!resolve_skills_enabled(&off, true));
        let on = SkillsSettingsStoreFile {
            skills_enabled: Some(true),
        };
        assert!(resolve_skills_enabled(&on, false));
    }

    #[test]
    fn no_override_falls_through_to_the_toml_default() {
        let none = SkillsSettingsStoreFile::default();
        assert!(resolve_skills_enabled(&none, true));
        assert!(!resolve_skills_enabled(&none, false));
    }

    #[test]
    fn the_store_round_trips_and_an_empty_file_means_no_override() {
        let store = SkillsSettingsStoreFile {
            skills_enabled: Some(false),
        };
        let text = serde_json::to_string(&store).unwrap();
        assert_eq!(
            serde_json::from_str::<SkillsSettingsStoreFile>(&text).unwrap(),
            store
        );
        // `{}` is what an older store (or a hand-cleared one) looks like.
        assert_eq!(
            serde_json::from_str::<SkillsSettingsStoreFile>("{}").unwrap(),
            SkillsSettingsStoreFile::default()
        );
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
