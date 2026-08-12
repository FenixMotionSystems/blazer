use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::files::{global_memory_dir, platform_memory_dir, workspace_memory_dir};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryIndexEntry {
    pub scope: String,
    pub name: String,
    pub title: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MemoryContent {
    pub content: String,
}

/// Resolves a scope string to its corresponding directory path.
/// Returns an error if the scope is unknown.
fn scope_dir(state: &crate::AppState, scope: &str) -> Result<PathBuf, StatusCode> {
    let base_dir = PathBuf::from(&state.config.storage.worktrees_dir);
    scope_dir_in(&base_dir, state.config.agent.default_surface.as_str(), scope)
}

/// The path half of `scope_dir`, free of `AppState` so it can be tested for what
/// it actually decides: which directory a scope names, and which strings are
/// refused before they reach a path join.
fn scope_dir_in(
    base_dir: &std::path::Path,
    platform: &str,
    scope: &str,
) -> Result<PathBuf, StatusCode> {
    match scope {
        "workspace" => Ok(workspace_memory_dir(base_dir)),
        "platform" => Ok(platform_memory_dir(base_dir, platform)),
        "global" => Ok(global_memory_dir(base_dir)),
        // `project:<slug>` — where the agent's own memory tool writes.
        //
        // Not `projects/<slug>/memory/`, which is what this API used to look at
        // and what `project_memory_dir` still returns. The tool's project scope
        // resolves to the project ROOT (memory.rs: "Project → <project_root>/",
        // the directory the AGENTS.md/CLAUDE.md loader scans), so everything an
        // agent ever saved to a project landed one level above where this
        // endpoint was looking. The panel was not showing stale data — it was
        // reading an empty directory, every time, by construction.
        other => match other.strip_prefix("project:") {
            Some(slug) if crate::sync::is_safe_slug(slug) => {
                Ok(base_dir.join("projects").join(slug))
            }
            _ => Err(StatusCode::NOT_FOUND),
        },
    }
}

/// Files that live in a memory directory without being memories.
///
/// `MEMORY.md` is the generated index of the others; `SKILLS.md` is the skills
/// catalogue, which happens to sit in the same directory; `AGENTS.md` and
/// `CLAUDE.md` are instruction files the loader reads from a project root.
/// Listing any of them as a memory is how the Memoria panel came to show two
/// SKILLS.md entries and nothing else.
fn is_memory_file(name: &str) -> bool {
    !matches!(name, "MEMORY.md" | "SKILLS.md" | "AGENTS.md" | "CLAUDE.md")
}

/// Every scope worth listing, including one per project that has memory.
fn all_scopes(state: &crate::AppState) -> Vec<String> {
    let mut scopes: Vec<String> = ["workspace", "platform", "global"]
        .iter()
        .map(|s| s.to_string())
        .collect();

    let projects = PathBuf::from(&state.config.storage.worktrees_dir).join("projects");
    if let Ok(read_dir) = std::fs::read_dir(projects) {
        let mut slugs: Vec<String> = read_dir
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|slug| crate::sync::is_safe_slug(slug))
            .collect();
        slugs.sort();
        scopes.extend(slugs.into_iter().map(|slug| format!("project:{slug}")));
    }
    scopes
}

/// Validates that a name is safe (no traversal, no absolute paths, must end with .md).
fn safe_name(name: &str) -> Result<&str, StatusCode> {
    if name.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(StatusCode::BAD_REQUEST);
    }
    if name.starts_with('.') {
        return Err(StatusCode::BAD_REQUEST);
    }
    if !name.ends_with(".md") {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(name)
}

/// Extracts the first heading (H1/H2/H3) from markdown content.
pub(crate) fn extract_title(content: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let trimmed = line.trim();
        trimmed
            .strip_prefix("# ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("### "))
            .map(|title| title.trim().to_string())
            .filter(|title| !title.is_empty())
    })
}

/// GET /api/memory — Index of all memory files across scopes.
pub async fn index_handler(State(state): State<Arc<crate::AppState>>) -> impl IntoResponse {
    let mut entries = Vec::new();

    for scope in all_scopes(&state) {
        let scope = scope.as_str();
        if let Ok(dir) = scope_dir(&state, scope) {
            if let Ok(read_dir) = std::fs::read_dir(&dir) {
                for entry in read_dir.flatten() {
                    let path = entry.path();
                    if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_string();
                        if !is_memory_file(&name) {
                            continue;
                        }

                        let title = std::fs::read_to_string(&path)
                            .ok()
                            .and_then(|content| extract_title(&content));

                        entries.push(MemoryIndexEntry {
                            scope: scope.to_string(),
                            name,
                            title,
                        });
                    }
                }
            }
        }
    }

    Json(json!({ "entries": entries }))
}

/// GET /api/memory/:scope/:name — Read a memory file.
pub async fn get_handler(
    State(state): State<Arc<crate::AppState>>,
    Path((scope, name)): Path<(String, String)>,
) -> impl IntoResponse {
    let name = match safe_name(&name) {
        Ok(n) => n,
        Err(status) => return Err(status),
    };

    let dir = scope_dir(&state, &scope)?;
    let path = dir.join(name);

    if !path.exists() {
        return Err(StatusCode::NOT_FOUND);
    }

    match std::fs::read_to_string(&path) {
        Ok(content) => Ok(Json(json!({ "content": content }))),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// PUT /api/memory/:scope/:name — Create or update a memory file.
pub async fn put_handler(
    State(state): State<Arc<crate::AppState>>,
    Path((scope, name)): Path<(String, String)>,
    Json(payload): Json<MemoryContent>,
) -> impl IntoResponse {
    let name = match safe_name(&name) {
        Ok(n) => n,
        Err(status) => return Err(status),
    };

    let dir = scope_dir(&state, &scope)?;

    // Create directory if it doesn't exist
    if !dir.exists() {
        if std::fs::create_dir_all(&dir).is_err() {
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        }
    }

    let path = dir.join(name);

    // Atomic write: write to a temp file then rename
    let temp_path = path.with_extension(".md.tmp");
    match std::fs::write(&temp_path, &payload.content) {
        Ok(_) => {
            if std::fs::rename(&temp_path, &path).is_ok() {
                Ok(StatusCode::OK)
            } else {
                Err(StatusCode::INTERNAL_SERVER_ERROR)
            }
        }
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// DELETE /api/memory/:scope/:name — Delete a memory file.
pub async fn delete_handler(
    State(state): State<Arc<crate::AppState>>,
    Path((scope, name)): Path<(String, String)>,
) -> impl IntoResponse {
    let name = match safe_name(&name) {
        Ok(n) => n,
        Err(status) => return Err(status),
    };

    let dir = scope_dir(&state, &scope)?;
    let path = dir.join(name);

    if !path.exists() {
        return Err(StatusCode::NOT_FOUND);
    }

    match std::fs::remove_file(&path) {
        Ok(_) => Ok(StatusCode::OK),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_name_rejects_traversal() {
        assert!(safe_name("foo/../bar.md").is_err());
        assert!(safe_name("/etc/passwd.md").is_err());
        assert!(safe_name("..secret.md").is_err());
        assert!(safe_name("file.txt").is_err());
        assert!(safe_name("").is_err());
        assert!(safe_name("valid.md").is_ok());
    }

    #[test]
    fn extract_title_finds_h1() {
        let content = "# Test Title\nContent here";
        assert_eq!(extract_title(content), Some("Test Title".to_string()));
    }

    #[test]
    fn extract_title_finds_h2() {
        let content = "## Sub Heading\nContent";
        assert_eq!(extract_title(content), Some("Sub Heading".to_string()));
    }

    #[test]
    fn extract_title_finds_h3() {
        let content = "### Detailed Heading\nContent";
        assert_eq!(extract_title(content), Some("Detailed Heading".to_string()));
    }

    #[test]
    fn extract_title_returns_none_without_heading() {
        let content = "Just some content\nWithout a heading";
        assert_eq!(extract_title(content), None);
    }

    #[test]
    fn safe_name_requires_md_extension() {
        assert!(safe_name("test.txt").is_err());
        assert!(safe_name("test.json").is_err());
        assert!(safe_name("test.md").is_ok());
    }

    // --- What counts as a memory, and where a project's memory lives ---

    #[test]
    fn the_index_and_the_skills_catalogue_are_not_memories() {
        // The Memoria panel showed two SKILLS.md entries and nothing else: the
        // skills index sits in the same directory and was being listed as if a
        // user had saved it. MEMORY.md is the generated index of the others.
        assert!(!is_memory_file("SKILLS.md"));
        assert!(!is_memory_file("MEMORY.md"));
        // Instruction files a project root carries are not memories either.
        assert!(!is_memory_file("AGENTS.md"));
        assert!(!is_memory_file("CLAUDE.md"));
        // And an actual saved memory still is one.
        assert!(is_memory_file("powerlab-classd-handoff.md"));
    }

    #[test]
    fn a_project_scope_resolves_to_the_root_the_agent_writes_to() {
        // memory.rs maps the tool's project scope to <project_root>/, NOT to
        // <project_root>/memory. Pointing this endpoint at the latter is why a
        // project's memory was invisible: the directory it read was empty by
        // construction, so the panel was correct and useless at the same time.
        let base = std::path::Path::new("/tmp/blazer-memtest");
        assert_eq!(
            scope_dir_in(base, "web", "project:power-amp-1-5kw").unwrap(),
            std::path::Path::new("/tmp/blazer-memtest/projects/power-amp-1-5kw")
        );
    }

    #[test]
    fn a_project_scope_cannot_escape_the_projects_root() {
        let base = std::path::Path::new("/tmp/blazer-memtest");
        assert!(scope_dir_in(base, "web", "project:../../etc").is_err());
        assert!(scope_dir_in(base, "web", "project:").is_err());
        assert!(scope_dir_in(base, "web", "project").is_err());
    }

    #[test]
    fn an_unknown_scope_is_still_refused() {
        let base = std::path::Path::new("/tmp/blazer-memtest");
        assert!(scope_dir_in(base, "web", "invented").is_err());
    }
}
